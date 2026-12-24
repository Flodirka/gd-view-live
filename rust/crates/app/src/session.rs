//! The session button: it follows the core session and the saved sources,
//! and starts or stops the one core session (`docs/CONTRACT.md` B9).

use gdv_core::{CoreEvent, CoreHandle, SessionState, SourceInfo};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use tokio::sync::broadcast::error::RecvError;

/// What the button shows. As 0.2.7: a running session shows Stop; an idle
/// session can start only with an enabled saved source.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionButton {
    pub running: bool,
    pub ready: bool,
}

impl SessionButton {
    pub fn new(state: SessionState, sources: &[SourceInfo]) -> Self {
        let running = state == SessionState::Running;
        Self {
            running,
            ready: running || sources.iter().any(|source| source.enabled),
        }
    }
}

/// Start an idle session or stop a running one. A failed start is logged; the
/// window notices for it belong to the Stream and Setup screens.
pub fn toggle(core: &CoreHandle, runtime: &tokio::runtime::Runtime) {
    let result = runtime.block_on(async {
        match core.session_state().await?.state {
            SessionState::Running => core.session_stop().await,
            SessionState::Idle => core.session_start().await,
        }
    });
    match result {
        Ok(status) => {
            for failure in status.failures {
                log::warn!(
                    "code={} source={}",
                    failure.code.as_str(),
                    failure.source_id.0
                );
            }
        }
        Err(error) => log::error!("code={} part=session_toggle", error.code.as_str()),
    }
}

/// The button clicks: one thread with one runtime runs each toggle. A click
/// while a toggle runs is ignored, so a double click cannot start and then stop.
pub struct Toggle {
    busy: Arc<AtomicBool>,
    clicks: mpsc::Sender<()>,
}

impl Toggle {
    pub fn spawn(core: CoreHandle) -> std::io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread().build()?;
        Self::spawn_with(move || toggle(&core, &runtime))
    }

    fn spawn_with(mut run: impl FnMut() + Send + 'static) -> std::io::Result<Self> {
        let busy = Arc::new(AtomicBool::new(false));
        let (clicks, received) = mpsc::channel();
        let done = Arc::clone(&busy);
        std::thread::Builder::new()
            .name("gdv-session-toggle".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                for () in received {
                    run();
                    done.store(false, Ordering::Release);
                }
            })?;
        Ok(Self { busy, clicks })
    }

    /// Toggle the session, or ignore the click while a toggle runs. Return
    /// whether the click was taken.
    pub fn click(&self) -> bool {
        if self.busy.swap(true, Ordering::AcqRel) {
            return false;
        }
        let taken = self.clicks.send(()).is_ok();
        if !taken {
            self.busy.store(false, Ordering::Release);
        }
        taken
    }
}

/// Call `show` with the button state now and after every change, on a thread
/// of its own, until the core shuts down. It reads the state again after a gap
/// in the core events.
pub fn follow(core: CoreHandle, show: impl Fn(SessionButton) + Send + 'static) {
    // Subscribe before the first read, so no change falls between them.
    let mut events = core.subscribe();
    let spawned = std::thread::Builder::new()
        .name("gdv-session-button".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread().build() {
                Ok(runtime) => runtime,
                Err(error) => {
                    log::error!("code=session_button_start reason={:?}", error.kind());
                    return;
                }
            };
            let read = |state: &mut SessionState, sources: &mut Vec<SourceInfo>| {
                runtime.block_on(async {
                    if let Ok(status) = core.session_state().await {
                        *state = status.state;
                    }
                    if let Ok(list) = core.sources().await {
                        *sources = list;
                    }
                });
            };
            let mut state = SessionState::Idle;
            let mut sources = Vec::new();
            read(&mut state, &mut sources);
            let mut shown = SessionButton::new(state, &sources);
            show(shown);
            loop {
                match events.blocking_recv() {
                    Ok(CoreEvent::SessionChanged { status }) => state = status.state,
                    Ok(CoreEvent::SourcesChanged) => {
                        if let Ok(list) = runtime.block_on(core.sources()) {
                            sources = list;
                        }
                    }
                    Err(RecvError::Lagged(_)) => read(&mut state, &mut sources),
                    Ok(CoreEvent::Shutdown) | Err(RecvError::Closed) => break,
                    Ok(_) => continue,
                }
                let next = SessionButton::new(state, &sources);
                if next != shown {
                    shown = next;
                    show(shown);
                }
            }
        });
    if let Err(error) = spawned {
        log::error!("code=session_button_start reason={:?}", error.kind());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gdv_core::runtime::start_with_adapters;
    use gdv_core::testkit::TestAdapter;
    use gdv_core::{settings, CoreConfig, SourceMode};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    fn wait_for(seen: &Mutex<Vec<SessionButton>>, want: SessionButton) {
        let end = Instant::now() + Duration::from_secs(5);
        while seen.lock().unwrap().last() != Some(&want) {
            assert!(Instant::now() < end, "button never showed {want:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_click_while_a_toggle_runs_is_ignored() {
        let (release, wait) = mpsc::channel::<()>();
        let (ran, runs) = mpsc::channel::<()>();
        let toggle = Toggle::spawn_with(move || {
            ran.send(()).unwrap();
            wait.recv().unwrap();
        })
        .unwrap();
        let limit = Duration::from_secs(5);

        assert!(toggle.click());
        runs.recv_timeout(limit).unwrap();
        assert!(
            !toggle.click(),
            "a second click during the toggle was taken"
        );
        release.send(()).unwrap();

        let end = Instant::now() + limit;
        while !toggle.click() {
            assert!(Instant::now() < end, "the toggle never ended");
            std::thread::sleep(Duration::from_millis(10));
        }
        runs.recv_timeout(limit).unwrap();
        release.send(()).unwrap();
        // The ignored click never runs later.
        assert!(runs.recv_timeout(Duration::from_millis(200)).is_err());
    }

    #[test]
    fn the_button_starts_and_stops_the_core_session() {
        let dir = settings::temp_profile("app-session-button");
        let core = start_with_adapters(
            CoreConfig {
                profile: Some(dir.clone()),
                relay_port: Some(0),
                overlay_port: Some(0),
                ..CoreConfig::default()
            },
            vec![Arc::new(TestAdapter::default())],
        )
        .unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        follow(core.clone(), {
            let seen = Arc::clone(&seen);
            move |button| seen.lock().unwrap().push(button)
        });
        let idle = SessionButton {
            running: false,
            ready: false,
        };
        wait_for(&seen, idle);

        // An idle session with nothing to start stays idle.
        toggle(&core, &runtime);
        assert_eq!(
            runtime.block_on(core.session_state()).unwrap().state,
            SessionState::Idle
        );

        let id = runtime
            .block_on(core.source_add("test", SourceMode::Website, "test_channel", true, true))
            .unwrap();
        let ready = SessionButton {
            running: false,
            ready: true,
        };
        wait_for(&seen, ready);

        toggle(&core, &runtime);
        wait_for(
            &seen,
            SessionButton {
                running: true,
                ready: true,
            },
        );
        let status = runtime.block_on(core.session_state()).unwrap();
        assert_eq!(status.state, SessionState::Running);
        assert_eq!(status.source_ids, vec![id]);

        toggle(&core, &runtime);
        wait_for(&seen, ready);
        runtime.block_on(core.shutdown()).unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }
}
