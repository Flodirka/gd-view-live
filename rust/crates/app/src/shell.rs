//! The window's places and the screens that fill them.
//!
//! A screen registers into one place and gets a [`ScreenContext`]: the
//! `CoreHandle`, the locale and the one path to publish its view. The shell
//! keeps the last view of each place and tells the window when one changes;
//! it holds no screen logic itself.

use crate::locale::Locale;
use crate::{IconName, Place};
use gdv_core::{CoreEvent, CoreHandle, SourceId, SourceState};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast::error::RecvError;

/// Every place, in dock order. Settings opens from its button, not from a tab.
pub const PLACES: [Place; 5] = [
    Place::Stream,
    Place::Setup,
    Place::Overlays,
    Place::Automation,
    Place::Settings,
];

/// The stored name of a place (`app_window.place`).
pub fn place_name(place: Place) -> &'static str {
    match place {
        Place::Stream => "stream",
        Place::Setup => "setup",
        Place::Overlays => "overlays",
        Place::Automation => "automation",
        Place::Settings => "settings",
    }
}

pub fn place_from_name(name: &str) -> Option<Place> {
    PLACES.into_iter().find(|place| place_name(*place) == name)
}

/// What a place shows: an icon, a title and a text in the interface language.
#[derive(Debug, Clone, PartialEq)]
pub struct ScreenView {
    pub icon: IconName,
    pub title: String,
    pub text: String,
}

/// Called with the place and its new view each time a screen publishes.
type ViewListener = Arc<dyn Fn(Place, &ScreenView) + Send + Sync>;

/// The last view of each place.
#[derive(Clone)]
struct Board {
    views: Arc<Mutex<Vec<(Place, ScreenView)>>>,
    listener: ViewListener,
}

impl Board {
    fn publish(&self, place: Place, view: ScreenView) {
        {
            let mut views = self.views.lock().expect("view lock poisoned");
            match views.iter_mut().find(|(taken, _)| *taken == place) {
                Some((_, current)) => *current = view.clone(),
                None => views.push((place, view.clone())),
            }
        }
        (self.listener)(place, &view);
    }
}

/// What a screen gets at registration. A screen reads and calls the core only
/// through `core`, and shows itself only through [`ScreenContext::publish`].
#[derive(Clone)]
pub struct ScreenContext {
    pub core: CoreHandle,
    pub locale: Arc<Locale>,
    place: Place,
    board: Board,
}

impl ScreenContext {
    pub fn place(&self) -> Place {
        self.place
    }

    /// Show a view in the screen's place. Any thread may call it.
    pub fn publish(&self, view: ScreenView) {
        self.board.publish(self.place, view);
    }
}

pub trait Screen {
    /// Called once, when the screen takes its place. The screen keeps the
    /// context and publishes its first view before it returns.
    fn attach(self: Box<Self>, context: ScreenContext);
}

#[derive(Debug, PartialEq)]
pub enum ShellError {
    /// Another screen already fills the place.
    PlaceTaken(Place),
}

pub struct Shell {
    core: CoreHandle,
    locale: Arc<Locale>,
    taken: Vec<Place>,
    board: Board,
}

impl Shell {
    /// `on_view` hears every view a screen publishes, from any thread.
    pub fn new(
        core: CoreHandle,
        locale: Arc<Locale>,
        on_view: impl Fn(Place, &ScreenView) + Send + Sync + 'static,
    ) -> Self {
        Self {
            core,
            locale,
            taken: Vec::new(),
            board: Board {
                views: Arc::default(),
                listener: Arc::new(on_view),
            },
        }
    }

    pub fn register(&mut self, place: Place, screen: Box<dyn Screen>) -> Result<(), ShellError> {
        if self.taken.contains(&place) {
            return Err(ShellError::PlaceTaken(place));
        }
        self.taken.push(place);
        screen.attach(ScreenContext {
            core: self.core.clone(),
            locale: Arc::clone(&self.locale),
            place,
            board: self.board.clone(),
        });
        Ok(())
    }

    /// The last view of a place, or `None` when no screen fills it.
    pub fn view(&self, place: Place) -> Option<ScreenView> {
        let views = self.board.views.lock().expect("view lock poisoned");
        views
            .iter()
            .find(|(taken, _)| *taken == place)
            .map(|(_, view)| view.clone())
    }
}

/// Fills a place until its screen moves to the new window. It shows its empty
/// state while no source is connected and no message arrived; otherwise the
/// count of connected sources and messages and the text of the last message.
/// It follows the resync rule of `docs/CONTRACT.md` B9: it reads the source
/// list at start and again after each gap in the core events.
pub struct TestScreen {
    icon: IconName,
}

impl TestScreen {
    pub fn new(icon: IconName) -> Self {
        Self { icon }
    }

    /// The icon of a place's tab or button.
    pub fn for_place(place: Place) -> Self {
        Self::new(match place {
            Place::Stream => IconName::Radio,
            Place::Setup => IconName::Plug,
            Place::Overlays => IconName::Monitor,
            Place::Automation => IconName::Bot,
            Place::Settings => IconName::Settings,
        })
    }
}

/// What the test screen shows.
#[derive(Default)]
struct TestScreenState {
    connected: HashMap<SourceId, bool>,
    count: u64,
    text: String,
}

impl TestScreenState {
    fn resync(&mut self, core: &CoreHandle, runtime: &tokio::runtime::Runtime) {
        match runtime.block_on(core.sources()) {
            Ok(sources) => {
                self.connected = sources
                    .into_iter()
                    .map(|info| (info.id, info.state == SourceState::Connected))
                    .collect();
            }
            Err(error) => log::error!("code={}", error.code.as_str()),
        }
    }

    /// The view of the state: the empty state while no source is connected
    /// and no message arrived.
    fn view(&self, icon: IconName, locale: &Locale) -> ScreenView {
        let connected = self.connected.values().filter(|on| **on).count();
        if connected == 0 && self.count == 0 {
            return ScreenView {
                icon,
                title: locale.t("shell.screen_pending"),
                text: locale.t("shell.screen_pending_text"),
            };
        }
        ScreenView {
            icon,
            title: locale
                .t("shell.test_screen_state")
                .replace("{sources}", &connected.to_string())
                .replace("{count}", &self.count.to_string()),
            text: self.text.clone(),
        }
    }
}

impl Screen for TestScreen {
    fn attach(self: Box<Self>, context: ScreenContext) {
        let icon = self.icon;
        // Subscribe before the first view and the first read, so no event
        // falls between them.
        let mut events = context.core.subscribe();
        context.publish(TestScreenState::default().view(icon, &context.locale));
        let spawned = std::thread::Builder::new()
            .name("gdv-test-screen".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread().build() {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        log::error!("code=screen_start reason={:?}", error.kind());
                        return;
                    }
                };
                let mut state = TestScreenState::default();
                state.resync(&context.core, &runtime);
                context.publish(state.view(icon, &context.locale));
                loop {
                    match events.blocking_recv() {
                        Ok(CoreEvent::Message { payload, .. }) => {
                            state.count += 1;
                            state.text = payload
                                .get("chatmessage")
                                .and_then(|text| text.as_str())
                                .unwrap_or_default()
                                .to_string();
                        }
                        Ok(CoreEvent::SourceState { info }) => {
                            state
                                .connected
                                .insert(info.id, info.state == SourceState::Connected);
                        }
                        Ok(CoreEvent::SourcesChanged) | Err(RecvError::Lagged(_)) => {
                            state.resync(&context.core, &runtime);
                        }
                        Ok(CoreEvent::Shutdown) | Err(RecvError::Closed) => break,
                        Ok(_) => continue,
                    }
                    context.publish(state.view(icon, &context.locale));
                }
            });
        if let Err(error) = spawned {
            log::error!("code=screen_start reason={:?}", error.kind());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gdv_core::runtime::start_with_adapters;
    use gdv_core::testkit::TestAdapter;
    use gdv_core::{settings, CoreConfig, SourceInput, SourceMode};
    use serde_json::json;
    use std::time::{Duration, Instant};

    fn idle_core() -> CoreHandle {
        let (events, _) = tokio::sync::broadcast::channel(8);
        CoreHandle::new(events).0
    }

    #[test]
    fn the_test_screen_fills_every_place_once() {
        struct InitialScreen;

        impl Screen for InitialScreen {
            fn attach(self: Box<Self>, context: ScreenContext) {
                context.publish(TestScreenState::default().view(IconName::Radio, &context.locale));
            }
        }

        let locale = Arc::new(Locale::new("en"));
        let heard = Arc::new(Mutex::new(Vec::new()));
        let mut shell = Shell::new(idle_core(), Arc::clone(&locale), {
            let heard = Arc::clone(&heard);
            move |place, _: &ScreenView| heard.lock().unwrap().push(place)
        });
        for place in PLACES {
            assert!(shell.view(place).is_none());
            shell
                .register(place, Box::new(InitialScreen))
                .expect("free place");
            let view = shell.view(place).expect("filled place");
            assert_eq!(view.title, locale.t("shell.screen_pending"));
            assert_ne!(view.title, "shell.screen_pending", "key missing in en.json");
            assert_ne!(
                view.text, "shell.screen_pending_text",
                "key missing in en.json"
            );
        }
        assert_eq!(*heard.lock().unwrap(), PLACES.to_vec());
        assert_eq!(
            shell.register(Place::Setup, Box::new(InitialScreen)),
            Err(ShellError::PlaceTaken(Place::Setup))
        );
    }

    /// A test-adapter source pushes a message through the hub; the test
    /// screen hears it on the core events and shows it.
    #[test]
    fn a_test_adapter_message_reaches_the_test_screen() {
        let dir = settings::temp_profile("app-test-screen");
        let _ = std::fs::remove_dir_all(&dir);
        let adapter = Arc::new(TestAdapter::default());
        let core = start_with_adapters(
            CoreConfig {
                profile: Some(dir.clone()),
                relay_port: Some(0),
                overlay_port: Some(0),
                overlay_root: Some(dir.clone()),
                test_control_port: None,
            },
            vec![adapter.clone()],
        )
        .expect("core starts");
        let locale = Arc::new(Locale::new("en"));
        let mut shell = Shell::new(core.clone(), Arc::clone(&locale), |_, _: &ScreenView| {});
        shell
            .register(
                Place::Stream,
                Box::new(TestScreen::for_place(Place::Stream)),
            )
            .expect("free place");

        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        runtime
            .block_on(core.source_start(
                "test",
                SourceMode::Website,
                SourceInput::Username("test_channel".into()),
            ))
            .expect("source starts");
        let deadline = Instant::now() + Duration::from_secs(5);
        let shown = |view: &ScreenView| view.text == "hello from the test adapter";
        let mut captured = false;
        loop {
            if shell.view(Place::Stream).is_some_and(|view| shown(&view)) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the message never reached the screen"
            );
            // The sink exists once the engine has started.
            if !captured {
                captured = adapter
                    .capture(json!({
                        "type": "test",
                        "chatname": "viewer_one",
                        "chatmessage": "hello from the test adapter",
                    }))
                    .is_ok();
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let view = shell.view(Place::Stream).unwrap();
        assert!(view.title.ends_with("Messages: 1"), "{}", view.title);
        assert_eq!(view.icon, IconName::Radio);
        // The other places keep no screen.
        assert!(shell.view(Place::Setup).is_none());

        let _ = runtime.block_on(core.shutdown());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn source(id: u64, state: SourceState) -> gdv_core::SourceInfo {
        gdv_core::SourceInfo {
            label: String::new(),
            id: SourceId(id),
            adapter_id: "test".into(),
            mode: SourceMode::Website,
            engine: None,
            input: SourceInput::Username("a".into()),
            state,
            enabled: true,
            send: true,
            can_send: false,
        }
    }

    /// The screen falls past the event channel while it waits for its first
    /// `source_list`; the `source_state connected` in the gap is lost. After
    /// `Lagged` it reads `source_list` again and shows the source connected.
    #[test]
    fn the_test_screen_reads_the_sources_again_after_a_gap() {
        let (events, _) = tokio::sync::broadcast::channel(4);
        let (core, mut commands) = CoreHandle::new(events);
        let locale = Arc::new(Locale::new("en"));
        let mut shell = Shell::new(core.clone(), Arc::clone(&locale), |_, _: &ScreenView| {});
        shell
            .register(
                Place::Stream,
                Box::new(TestScreen::for_place(Place::Stream)),
            )
            .expect("free place");
        let answer =
            |commands: &mut tokio::sync::mpsc::UnboundedReceiver<_>, sources| match commands
                .blocking_recv()
            {
                Some(gdv_core::CoreCommand::Sources { reply }) => {
                    let _ = reply.send(Ok(sources));
                }
                _ => panic!("the screen reads source_list"),
            };
        // The screen waits for its first answer; the gap opens meanwhile.
        core.emit(CoreEvent::SourceState {
            info: source(1, SourceState::Connected),
        });
        for _ in 0..8 {
            core.emit(CoreEvent::SettingsChanged { key: "test".into() });
        }
        answer(&mut commands, vec![source(1, SourceState::Connecting)]);
        // A screen that ignores the gap never asks again: answer on a thread
        // of its own, so the deadline below fails the test.
        std::thread::spawn(move || {
            answer(&mut commands, vec![source(1, SourceState::Connected)]);
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        let expected = "Sources connected: 1. Messages: 0";
        while shell.view(Place::Stream).map(|view| view.title).as_deref() != Some(expected) {
            assert!(Instant::now() < deadline, "the screen never resynced");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// The last source stops before any message: the screen shows its empty
    /// state again and keeps no stale count.
    #[test]
    fn the_test_screen_returns_to_its_empty_state() {
        let (events, _) = tokio::sync::broadcast::channel(16);
        let (core, mut commands) = CoreHandle::new(events);
        let locale = Arc::new(Locale::new("en"));
        let mut shell = Shell::new(core.clone(), Arc::clone(&locale), |_, _: &ScreenView| {});
        shell
            .register(
                Place::Stream,
                Box::new(TestScreen::for_place(Place::Stream)),
            )
            .expect("free place");
        match commands.blocking_recv() {
            Some(gdv_core::CoreCommand::Sources { reply }) => {
                let _ = reply.send(Ok(Vec::new()));
            }
            _ => panic!("the screen reads source_list"),
        }
        let wait_for = |expected: &str| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while shell.view(Place::Stream).map(|view| view.title).as_deref() != Some(expected) {
                assert!(
                    Instant::now() < deadline,
                    "the screen never showed {expected:?}"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        core.emit(CoreEvent::SourceState {
            info: source(1, SourceState::Connected),
        });
        wait_for("Sources connected: 1. Messages: 0");
        core.emit(CoreEvent::SourceState {
            info: source(1, SourceState::Connecting),
        });
        wait_for(&locale.t("shell.screen_pending"));
    }

    /// A source is already connected when the screen starts: the first read
    /// of the source list shows it without waiting for a core event.
    #[test]
    fn the_test_screen_shows_a_source_connected_before_it_started() {
        let (events, _) = tokio::sync::broadcast::channel(16);
        let (core, mut commands) = CoreHandle::new(events);
        let locale = Arc::new(Locale::new("en"));
        let mut shell = Shell::new(core.clone(), Arc::clone(&locale), |_, _: &ScreenView| {});
        shell
            .register(
                Place::Stream,
                Box::new(TestScreen::for_place(Place::Stream)),
            )
            .expect("free place");
        match commands.blocking_recv() {
            Some(gdv_core::CoreCommand::Sources { reply }) => {
                let _ = reply.send(Ok(vec![source(1, SourceState::Connected)]));
            }
            _ => panic!("the screen reads source_list"),
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while shell.view(Place::Stream).map(|view| view.title).as_deref()
            != Some("Sources connected: 1. Messages: 0")
        {
            assert!(
                Instant::now() < deadline,
                "the screen never showed the source"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn place_names_round_trip() {
        for place in PLACES {
            assert_eq!(place_from_name(place_name(place)), Some(place));
        }
        assert_eq!(place_from_name("chat"), None);
    }
}
