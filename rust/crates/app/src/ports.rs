//! Settings for the local relay and overlay service.

use crate::locale::Locale;
use crate::{AppWindow, PortView, PortsStrings, PortsUi};
use gdv_core::{overlay, relay, CoreErrorCode, CoreEvent, CoreHandle};
use serde_json::json;
use slint::{ComponentHandle, SharedString};
use std::sync::Arc;
use tokio::sync::broadcast::error::RecvError;

const RELAY_PORT: &str = "localWebSocket.port";
const OVERLAY_PORT: &str = "localMediaLibrary.port";

pub fn bind(window: &AppWindow, core: CoreHandle, locale: Arc<Locale>) {
    let strings = window.global::<PortsStrings>();
    let t = |key| SharedString::from(locale.t(key));
    strings.set_title(t("ports.title"));
    strings.set_help(t("ports.help"));
    strings.set_relay(t("ports.relay"));
    strings.set_overlay(t("ports.overlay"));
    strings.set_active_port(t("ports.active"));
    strings.set_apply(t("ports.apply"));
    strings.set_restart(t("ports.restart"));
    strings.set_links(t("ports.links"));
    strings.set_rotate(t("ports.rotate"));
    strings.set_rotate_title(t("ports.rotate_title"));
    strings.set_rotate_help(t("relay.the_local_overlay_server_only_answers"));

    let ui = window.global::<PortsUi>();
    let title = locale.t("ports.title").to_lowercase();
    let help = locale.t("ports.help").to_lowercase();
    ui.on_matches_topic(move |query| {
        let query = query.trim().to_lowercase();
        title.contains(&query) || help.contains(&query)
    });

    let dispatch = {
        let weak = window.as_weak();
        let core = core.clone();
        let locale = Arc::clone(&locale);
        move |action| run(weak.clone(), core.clone(), Arc::clone(&locale), action)
    };
    let apply = dispatch.clone();
    ui.on_apply(move |overlay, value| apply(Action::Apply { overlay, value }));
    ui.on_rotate(move || dispatch(Action::Rotate));

    let weak = window.as_weak();
    let mut events = core.subscribe();
    let _ = slint::spawn_local(async move {
        refresh(&weak, &core, &locale).await;
        loop {
            match events.recv().await {
                Ok(CoreEvent::SettingsChanged { key })
                    if key == "localWebSocket" || key == "localMediaLibrary" => {}
                Ok(CoreEvent::RelayStatus { .. } | CoreEvent::OverlayStatus { .. })
                | Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => break,
                _ => continue,
            }
            if !refresh(&weak, &core, &locale).await {
                break;
            }
        }
    });
}

enum Action {
    Apply { overlay: bool, value: SharedString },
    Rotate,
}

fn run(weak: slint::Weak<AppWindow>, core: CoreHandle, locale: Arc<Locale>, action: Action) {
    let Some(window) = weak.upgrade() else { return };
    let ui = window.global::<PortsUi>();
    if ui.get_busy() || !ui.get_loaded() {
        return;
    }
    if matches!(action, Action::Rotate) && !ui.get_confirm_rotate() {
        return;
    }
    ui.set_busy(true);
    ui.set_notice(SharedString::default());
    let _ = slint::spawn_local(async move {
        let key = match action {
            Action::Apply { overlay, value } => apply(&core, overlay, &value).await,
            Action::Rotate => match core.overlay_rotate_token().await {
                Ok(_) => "ports.links_rotated",
                Err(_) => "ports.rotation_failed",
            },
        };
        refresh(&weak, &core, &locale).await;
        if let Some(window) = weak.upgrade() {
            let ui = window.global::<PortsUi>();
            ui.set_notice(locale.t(key).into());
            ui.set_busy(false);
        }
    });
}

async fn apply(core: &CoreHandle, change_overlay: bool, value: &str) -> &'static str {
    let Some(port) = value
        .trim()
        .parse::<u16>()
        .ok()
        .filter(|port| *port >= 1024)
    else {
        return "ports.invalid";
    };
    let key = if change_overlay {
        OVERLAY_PORT
    } else {
        RELAY_PORT
    };
    let other_saved = if change_overlay {
        core.settings_get("localWebSocket")
            .await
            .map(|settings| relay::resolve_port(&json!({ "localWebSocket": settings }), None))
    } else {
        core.settings_get(OVERLAY_PORT)
            .await
            .map(|value| overlay::normalize_port(&value))
    };
    if other_saved.is_ok_and(|other| other == port) {
        return "ports.unavailable";
    }
    let current = if change_overlay {
        core.overlay_status()
            .await
            .ok()
            .filter(|status| status.running)
            .map(|status| status.port)
    } else {
        core.relay_status()
            .await
            .ok()
            .filter(|status| status.running)
            .map(|status| status.port)
    };
    match core.settings_set(key, json!(port)).await {
        Ok(()) if current.is_some() => "ports.saved",
        Ok(()) => "ports.restart",
        Err(error) if error.code == CoreErrorCode::PortInUse => "ports.unavailable",
        Err(error) if error.code == CoreErrorCode::InvalidSetting => "ports.invalid",
        Err(_) => "ports.save_failed",
    }
}

async fn refresh(weak: &slint::Weak<AppWindow>, core: &CoreHandle, locale: &Locale) -> bool {
    let Some(window) = weak.upgrade() else {
        return false;
    };
    let relay_settings = core.settings_get("localWebSocket").await;
    let overlay_settings = core.settings_get(OVERLAY_PORT).await;
    let ui = window.global::<PortsUi>();
    let (Ok(relay_settings), Ok(overlay_settings)) = (relay_settings, overlay_settings) else {
        ui.set_notice(locale.t("ports.load_failed").into());
        return true;
    };
    let saved_relay = relay::resolve_port(&json!({ "localWebSocket": relay_settings }), None);
    let saved_overlay = overlay::normalize_port(&overlay_settings);
    let relay = core
        .relay_status()
        .await
        .ok()
        .filter(|status| status.running);
    let overlay = core
        .overlay_status()
        .await
        .ok()
        .filter(|status| status.running);
    ui.set_relay(port_view(
        saved_relay,
        relay.map(|status| status.port),
        locale,
    ));
    ui.set_overlay(port_view(
        saved_overlay,
        overlay.map(|status| status.port),
        locale,
    ));
    ui.set_loaded(true);
    true
}

fn port_view(saved: u16, current: Option<u16>, locale: &Locale) -> PortView {
    PortView {
        saved: saved.to_string().into(),
        active: current
            .map(|port| port.to_string().into())
            .unwrap_or_default(),
        status: locale
            .t(if current.is_some() {
                "ports.running"
            } else {
                "id.diag.unavailable"
            })
            .into(),
        running: current.is_some(),
        restart: current.is_some_and(|port| port != saved),
    }
}
