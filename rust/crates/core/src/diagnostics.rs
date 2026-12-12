//! Opt-in test builds only. Only counters and declared enum values leave this module.
use crate::{CoreEvent, HubEvent, HubHandle, SessionState, SourceMode, SourceState};
use serde::Serialize;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::sync::{broadcast, oneshot};
use tokio::task::JoinHandle;

const MAX_SAMPLES: usize = 6 * 60 * 4;

#[derive(Default, Serialize)]
struct Source {
    #[serde(skip)]
    id: u64,
    number: usize,
    mode: Option<SourceMode>,
    connected_events: u64,
    reconnecting_events: u64,
    published: u64,
    accepted_parts: u64,
    rejected_sends: u64,
    last_error: Option<crate::CoreErrorCode>,
}

#[derive(Default, Serialize)]
struct Counts {
    session: SessionState,
    sources: Vec<Source>,
    missed: u64,
}

impl Counts {
    fn source(&mut self, id: u64) -> Option<&mut Source> {
        if let Some(i) = self.sources.iter().position(|s| s.id == id) {
            return self.sources.get_mut(i);
        }
        if self.sources.len() == 64 {
            self.missed += 1;
            return None;
        }
        self.sources.push(Source {
            id,
            number: self.sources.len() + 1,
            ..Source::default()
        });
        self.sources.last_mut()
    }

    fn core(&mut self, event: CoreEvent) {
        match event {
            CoreEvent::SessionChanged { status } => self.session = status.state,
            CoreEvent::SourceState { info } => {
                let Some(row) = self.source(info.id.0) else {
                    return;
                };
                row.mode = Some(info.mode);
                match info.state {
                    SourceState::Connected => row.connected_events += 1,
                    SourceState::Reconnecting { code } => {
                        row.reconnecting_events += 1;
                        row.last_error = Some(code);
                    }
                    SourceState::Error { code } => row.last_error = Some(code),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn hub(&mut self, event: HubEvent) {
        match event {
            HubEvent::Published { message } => {
                if let Some(row) = message.source_tid.and_then(|id| self.source(id)) {
                    row.published += 1;
                }
            }
            HubEvent::ReplyRouted { source_id, .. } => {
                if let Some(row) = self.source(source_id) {
                    row.accepted_parts += 1;
                }
            }
            HubEvent::SendRefused { source_id, code } => {
                if let Some(row) = self.source(source_id) {
                    row.rejected_sends += 1;
                    row.last_error = Some(code);
                }
            }
        }
    }
}

fn output(profile: &Path) -> io::Result<std::fs::File> {
    let dir = profile.join("diagnostics");
    std::fs::create_dir_all(&dir)?;
    for slot in 1..=16 {
        match std::fs::File::create_new(dir.join(format!("run-{slot:02}.jsonl"))) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            result => return result,
        }
    }
    Err(io::Error::other("diagnostic slots full"))
}

type Recorder = (oneshot::Sender<()>, JoinHandle<()>);

pub(super) fn start(
    profile: &Path,
    events: &broadcast::Sender<CoreEvent>,
    hub: &HubHandle,
) -> Option<Recorder> {
    if std::env::var("GDV_DIAGNOSTICS").as_deref() != Ok("1") {
        return None;
    }
    let file = output(profile)
        .map_err(|e| log::warn!("code=diagnostics_open reason={:?}", e.kind()))
        .ok()?;
    let (stop, done) = oneshot::channel();
    let core = events.subscribe();
    let messages = hub.subscribe();
    let task = tokio::spawn(async move {
        if let Err(e) = record(tokio::fs::File::from_std(file), core, messages, done).await {
            log::warn!("code=diagnostics_write reason={:?}", e.kind());
        }
    });
    Some((stop, task))
}

// Drain only the messages pending at shutdown. New traffic cannot hold up exit.
fn drain<T: Clone>(
    rx: &mut broadcast::Receiver<T>,
    counts: &mut Counts,
    apply: fn(&mut Counts, T),
) {
    let mut remaining = rx.len();
    while remaining > 0 {
        match rx.try_recv() {
            Ok(event) => {
                apply(counts, event);
                remaining -= 1;
            }
            Err(broadcast::error::TryRecvError::Lagged(n)) => {
                counts.missed += n;
                remaining = remaining.saturating_sub(n as usize);
            }
            Err(_) => break,
        }
    }
}

async fn record(
    mut file: tokio::fs::File,
    mut core: broadcast::Receiver<CoreEvent>,
    mut hub: broadcast::Receiver<HubEvent>,
    mut done: oneshot::Receiver<()>,
) -> io::Result<()> {
    use broadcast::error::RecvError;
    let start = Instant::now();
    let mut timer = tokio::time::interval(Duration::from_secs(15));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut counts = Counts::default();
    let revision = option_env!("GDV_BUILD_REVISION")
        .filter(|s| (7..=40).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit()));
    let mut samples = 0;
    loop {
        let result = tokio::select! {
            _ = &mut done => Err(RecvError::Closed),
            _ = timer.tick() => Ok(false),
            event = core.recv() => event.map(|e| { counts.core(e); true }),
            event = hub.recv() => event.map(|e| { counts.hub(e); true }),
        };
        let finish = match result {
            Ok(true) => continue,
            Ok(false) => false,
            Err(RecvError::Lagged(n)) => {
                counts.missed += n;
                continue;
            }
            Err(RecvError::Closed) => {
                drain(&mut core, &mut counts, Counts::core);
                drain(&mut hub, &mut counts, Counts::hub);
                true
            }
        };
        samples += 1;
        let sample = serde_json::json!({
            "version": 1, "build": env!("CARGO_PKG_VERSION"), "revision": revision,
            "elapsed_ms": start.elapsed().as_millis(), "finished": finish,
            "limit": samples == MAX_SAMPLES, "counts": counts
        });
        let mut line = serde_json::to_vec(&sample)?;
        line.push(b'\n');
        file.write_all(&line).await?;
        file.flush().await?;
        if finish || samples == MAX_SAMPLES {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CoreErrorCode, HubMessage, SessionStatus};
    use serde_json::json;

    #[tokio::test]
    async fn shutdown_flushes_pending_counts_without_identifiers_or_text() {
        let dir = crate::temp_profile("diagnostic-shutdown");
        let file = tokio::fs::File::from_std(output(&dir).unwrap());
        let (events, core) = broadcast::channel(16);
        let (messages, hub) = broadcast::channel(16);
        let (stop, done) = oneshot::channel();
        let source_id = 912345678;
        events
            .send(CoreEvent::SessionChanged {
                status: SessionStatus {
                    state: SessionState::Running,
                    ..Default::default()
                },
            })
            .unwrap();
        let message = HubMessage {
            source_tid: Some(source_id),
            source_adapter_id: "private_adapter".into(),
            payload: json!({
                "chatname": "private_name", "chatmessage": "private_text",
                "url": "https://test.invalid/secret"
            }),
        };
        messages.send(HubEvent::Published { message }).unwrap();
        messages
            .send(HubEvent::ReplyRouted {
                source_id,
                adapter_id: "private_adapter".into(),
                text: "private_reply".into(),
                bot: false,
            })
            .unwrap();
        messages
            .send(HubEvent::SendRefused {
                source_id,
                code: CoreErrorCode::SourceMissing,
            })
            .unwrap();
        stop.send(()).unwrap();
        record(file, core, hub, done).await.unwrap();
        let data = std::fs::read_to_string(dir.join("diagnostics/run-01.jsonl")).unwrap();
        for value in ["private_", "secret", "912345678", "test.invalid"] {
            assert!(!data.contains(value));
        }
        let last: serde_json::Value = serde_json::from_str(data.lines().last().unwrap()).unwrap();
        assert_eq!(last["finished"], true);
        assert_eq!(last["counts"]["session"], "running");
        let row = &last["counts"]["sources"][0];
        assert_eq!(row["number"], 1);
        assert_eq!(row["published"], 1);
        assert_eq!(row["accepted_parts"], 1);
        assert_eq!(row["rejected_sends"], 1);
        assert_eq!(row["last_error"], "source_missing");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
