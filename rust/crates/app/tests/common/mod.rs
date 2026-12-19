//! Shared setup for the window tests.
#![allow(dead_code)]

use gdv_app::locale::Locale;
use gdv_app::platform_apps::SettingsScreen;
use gdv_app::shell::Shell;
use gdv_app::sources::SetupScreen;
use gdv_app::{AppWindow, Place};
use gdv_core::CoreHandle;
use slint::{ComponentHandle, Timer};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The main window bound to `core`, shown at 1280 × 800 on Setup.
pub fn window(core: &CoreHandle, language: &str) -> AppWindow {
    let window = AppWindow::new().unwrap();
    let locale = Arc::new(Locale::new(language));
    gdv_app::set_strings(&window, &locale);
    gdv_app::stream_ui::bind(&window, core.clone(), Arc::clone(&locale));
    gdv_app::obs::bind(&window, core.clone(), Arc::clone(&locale));
    gdv_app::overlays::bind(
        &window,
        core.clone(),
        Arc::clone(&locale),
        Default::default(),
    );
    gdv_app::ports::bind(&window, core.clone(), Arc::clone(&locale));
    let mut shell = Shell::new(core.clone(), locale, |_, _| {});
    shell
        .register(Place::Setup, Box::new(SetupScreen(window.as_weak())))
        .unwrap();
    shell
        .register(Place::Settings, Box::new(SettingsScreen(window.as_weak())))
        .unwrap();
    window.set_workspace_place(Place::Setup);
    window.set_place(Place::Setup);
    let weak = window.as_weak();
    window.on_place_selected(move |place| {
        let window = weak.unwrap();
        if place != Place::Settings {
            window.set_workspace_place(place);
        }
        window.set_place(place);
        if place == Place::Settings {
            window.invoke_platform_apps_reload();
        }
    });
    window
        .window()
        .set_size(slint::LogicalSize::new(1280.0, 800.0));
    window.show().unwrap();
    window
}

/// Waits on the event loop until `ready`, for at most 5 s.
pub async fn eventually(description: &str, ready: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {description}"
        );
        let (resume, next) = tokio::sync::oneshot::channel();
        Timer::single_shot(Duration::from_millis(10), move || {
            let _ = resume.send(());
        });
        next.await.unwrap();
    }
}
