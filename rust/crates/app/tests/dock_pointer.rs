//! The dock buttons answer a real pointer click, not only the accessible action.

mod common;

use common::{eventually, window};
use gdv_app::Place;
use gdv_core::runtime::start_with_adapters;
use gdv_core::{temp_profile, CoreConfig};
use i_slint_backend_testing::{AccessibleRole, ElementQuery};
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition};

fn click(window: &gdv_app::AppWindow, label: &str) {
    let button = ElementQuery::from_root(window)
        .match_descendants()
        .match_accessible_role(AccessibleRole::Button)
        .match_accessible_label(label)
        .find_first()
        .unwrap_or_else(|| panic!("button {label:?} is missing"));
    let at = button.absolute_position();
    let size = button.size();
    let position = LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0);
    let w = window.window();
    w.dispatch_event(WindowEvent::PointerMoved { position });
    w.dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    w.dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
}

#[test]
fn settings_button_opens_settings_on_click() {
    i_slint_backend_testing::init_integration_test_with_system_time();
    slint::spawn_local(async {
        let profile = temp_profile("app-dock-pointer");
        let core = start_with_adapters(
            CoreConfig {
                profile: Some(profile.clone()),
                relay_port: Some(0),
                overlay_port: Some(0),
                overlay_root: Some(profile.clone()),
                ..CoreConfig::default()
            },
            vec![],
        )
        .unwrap();
        let window = window(&core, "en");
        for place in [Place::Setup, Place::Stream] {
            window.invoke_place_selected(place);
            eventually("the page", || window.get_place() == place).await;
            click(&window, "Settings");
            eventually("Settings after a click from {place:?}", || {
                window.get_place() == Place::Settings
            })
            .await;
        }
        window.hide().unwrap();
        core.shutdown().await.unwrap();
        std::fs::remove_dir_all(profile).unwrap();
        slint::quit_event_loop().unwrap();
    })
    .unwrap();
    slint::run_event_loop_until_quit().unwrap();
}
