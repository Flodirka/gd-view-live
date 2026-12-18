//! Saved chat overlays and live receiver status.

use crate::locale::Locale;
use crate::{AppWindow, OverlayStrings, OverlayUi, Place, SetupUi, SetupWidgetView};
use gdv_core::overlay::is_widget_id;
use gdv_core::{CoreError, CoreErrorCode, CoreEvent, CoreHandle, RelayStatus};
use serde_json::{json, Value};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::rc::Rc;
use std::sync::Arc;
use tokio::sync::broadcast::error::RecvError;
use url::Url;

const WIDGETS: &str = "overlay_widgets";

mod bindings;
pub mod editor;
#[cfg(windows)]
pub mod preview;

pub fn bind(
    window: &AppWindow,
    core: CoreHandle,
    locale: Arc<Locale>,
    profile: std::path::PathBuf,
) {
    bindings::bind(window, core.clone(), Arc::clone(&locale), profile);
    let strings = window.global::<OverlayStrings>();
    let t = |key| SharedString::from(locale.t(key));
    strings.set_my_widgets(t("widgets.my_widgets"));
    strings.set_chat(t("id.widget.chat_overlay"));
    strings.set_name(t("widgets.name"));
    strings.set_save_name(t("widgets.save_name"));
    strings.set_copy_url(t("overlays.copy_obs_url"));
    strings.set_browser_source_help(t("settings.viewer_facing_output_obs_browser_source"));
    strings.set_relay_error(t("relay.the_chat_relay_is_not_connected"));
    strings.set_server_error(t("overlays.server_unavailable"));
    strings.set_retry(t("relay.retry"));
    strings.set_cancel(t("widgets.cancel"));

    let ui = window.global::<OverlayUi>();
    let weak = window.as_weak();
    let chat = t("id.widget.chat_overlay");
    ui.on_open(move |id| {
        let Some(window) = weak.upgrade() else { return };
        let ui = window.global::<OverlayUi>();
        if ui.get_busy() {
            return;
        }
        if id.is_empty() {
            ui.set_notice(SharedString::default());
            ui.set_selected(SharedString::default());
            ui.set_adding(true);
            ui.set_draft_name(chat.clone());
        } else {
            select_widget(&window, id);
        }
    });
    let weak = window.as_weak();
    ui.on_close(move || {
        if let Some(window) = weak.upgrade() {
            let ui = window.global::<OverlayUi>();
            ui.set_adding(false);
            open_first(&window);
        }
    });
    let dispatch = {
        let weak = window.as_weak();
        let core = core.clone();
        let locale = Arc::clone(&locale);
        move |action| run(weak.clone(), core.clone(), Arc::clone(&locale), action)
    };
    let save = dispatch.clone();
    ui.on_save(move |id, name| save(Action::Save(id, name)));
    let copy = dispatch.clone();
    ui.on_copy_url(move |id| copy(Action::Copy(id)));
    ui.on_retry(move || dispatch(Action::Retry));

    let weak = window.as_weak();
    let mut events = core.subscribe();
    let _ = slint::spawn_local(async move {
        refresh(&weak, &core, &locale).await;
        loop {
            match events.recv().await {
                Ok(CoreEvent::SettingsChanged { key })
                    if key == WIDGETS || key.starts_with("overlay_widgets.") => {}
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

/// With nothing open, the editor opens the first widget.
pub(crate) fn open_first(window: &AppWindow) {
    let ui = window.global::<OverlayUi>();
    if ui.get_adding() || !ui.get_selected().is_empty() {
        return;
    }
    if let Some(widget) = window.global::<SetupUi>().get_widgets().iter().next() {
        select_widget(window, widget.id);
    }
}

fn select_widget(window: &AppWindow, id: SharedString) {
    let widgets = window.global::<SetupUi>().get_widgets();
    let Some(widget) = widgets.iter().find(|widget| widget.id == id) else {
        return;
    };
    let ui = window.global::<OverlayUi>();
    ui.set_notice(SharedString::default());
    ui.set_adding(false);
    ui.set_selected(id);
    ui.set_draft_name(widget.title);
}

enum Action {
    Save(SharedString, SharedString),
    Copy(SharedString),
    Retry,
}

enum Outcome {
    Saved(String),
    Address(Url),
    Retried,
}

fn run(weak: slint::Weak<AppWindow>, core: CoreHandle, locale: Arc<Locale>, action: Action) {
    let Some(window) = weak.upgrade() else { return };
    let ui = window.global::<OverlayUi>();
    if ui.get_busy() {
        return;
    }
    ui.set_busy(true);
    ui.set_notice(SharedString::default());
    let _ = slint::spawn_local(async move {
        let (result, error_key) = match action {
            Action::Save(_, ref name) if name.trim().is_empty() => (
                Err(CoreError::new(CoreErrorCode::InvalidSetting)),
                "activity.enter_a_widget_name",
            ),
            Action::Save(id, name) => (
                save_widget(&core, &id, name.trim())
                    .await
                    .map(Outcome::Saved),
                "overlays.save_failed",
            ),
            Action::Copy(id) => (
                widget_url(&core, &id).await.map(Outcome::Address),
                "relay.this_widget_has_no_obs_address",
            ),
            Action::Retry => (
                core.overlay_start().await.and_then(|status| {
                    if status.running {
                        Ok(Outcome::Retried)
                    } else {
                        Err(CoreError::new(CoreErrorCode::NotRunning))
                    }
                }),
                "overlays.server_unavailable",
            ),
        };
        if matches!(&result, Ok(Outcome::Saved(_) | Outcome::Retried)) {
            refresh(&weak, &core, &locale).await;
        }
        if let Some(window) = weak.upgrade() {
            let ui = window.global::<OverlayUi>();
            ui.set_busy(false);
            match result {
                Ok(Outcome::Saved(id)) => {
                    select_widget(&window, id.into());
                    ui.set_notice(locale.t("overlays.name_saved").into());
                }
                Ok(Outcome::Address(url)) if window.get_place() == Place::Overlays => {
                    let copied = arboard::Clipboard::new()
                        .and_then(|mut clipboard| clipboard.set_text(url.as_str()))
                        .is_ok();
                    let key = if copied {
                        "relay.overlay_url_copied"
                    } else {
                        "overlays.copy_failed"
                    };
                    ui.set_notice(locale.t(key).into());
                }
                Ok(Outcome::Address(_) | Outcome::Retried) => {}
                Err(_) => ui.set_notice(locale.t(error_key).into()),
            }
        }
    });
}

async fn create_widget(core: &CoreHandle, values: Value) -> Result<String, CoreError> {
    // Never assign a removed browser source's address to another widget.
    let id = format!("chat-{:032x}", rand::random::<u128>());
    core.settings_set(&format!("{WIDGETS}.{id}"), values)
        .await?;
    Ok(id)
}

async fn save_widget(core: &CoreHandle, id: &str, name: &str) -> Result<String, CoreError> {
    if id.is_empty() {
        create_widget(core, json!({ "name": name, "layout": "chat" })).await
    } else {
        let settings = core.settings_get(WIDGETS).await?;
        if !is_widget_id(id) || !is_chat(settings.get(id).unwrap_or(&Value::Null)) {
            return Err(CoreError::new(CoreErrorCode::InvalidSetting));
        }
        core.settings_set(&format!("{WIDGETS}.{id}.name"), json!(name))
            .await?;
        Ok(id.to_owned())
    }
}

async fn widget_url(core: &CoreHandle, id: &str) -> Result<Url, CoreError> {
    let missing = || CoreError::new(CoreErrorCode::NotRunning);
    if !is_widget_id(id) || !is_chat(&core.settings_get(&format!("{WIDGETS}.{id}")).await?) {
        return Err(CoreError::new(CoreErrorCode::InvalidSetting));
    }
    let relay = core.relay_status().await?;
    let overlay = core.overlay_status().await?;
    if !relay.running || !overlay.running || !overlay.has_token {
        return Err(missing());
    }
    let auth = core.settings_get("localMediaLibrary.token").await?;
    let room = core.settings_get("streamID").await?;
    let auth = auth
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(missing)?;
    let room = room
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(missing)?;
    let mut url =
        Url::parse(&format!("http://127.0.0.1:{}", overlay.port)).map_err(|_| missing())?;
    url.path_segments_mut()
        .map_err(|_| missing())?
        .push(auth)
        .push("overlay.html");
    url.query_pairs_mut()
        .append_pair("session", room)
        .append_pair("localserverport", &relay.port.to_string())
        .append_pair("widget", id);
    Ok(url)
}

fn is_chat(settings: &Value) -> bool {
    settings.is_object()
        && settings
            .get("layout")
            .is_none_or(|value| value.as_str() == Some("chat"))
}

fn widget_views(
    settings: &Value,
    relay: Option<&RelayStatus>,
    locale: &Locale,
) -> Vec<SetupWidgetView> {
    let Some(widgets) = settings.as_object() else {
        return Vec::new();
    };
    widgets
        .iter()
        .filter(|(id, settings)| is_widget_id(id) && is_chat(settings))
        .map(|(id, settings)| {
            let connected = relay.is_some_and(|relay| relay.running && relay.widgets.contains(id));
            let title = settings
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.trim().is_empty())
                .map_or_else(|| locale.t("id.widget.chat_overlay"), str::to_owned);
            let status = locale.t(if connected {
                "id.diag.connected"
            } else {
                "id.diag.configured"
            });
            SetupWidgetView {
                id: id.as_str().into(),
                title: title.into(),
                status: status.into(),
                connected,
            }
        })
        .collect()
}

async fn refresh(weak: &slint::Weak<AppWindow>, core: &CoreHandle, locale: &Locale) -> bool {
    let settings = core.settings_get(WIDGETS).await;
    let relay = core.relay_status().await;
    let overlay = core.overlay_status().await;
    let Some(window) = weak.upgrade() else {
        return false;
    };
    let ui = window.global::<OverlayUi>();
    ui.set_relay_ready(relay.as_ref().is_ok_and(|status| status.running));
    ui.set_overlay_ready(overlay.is_ok_and(|status| status.running && status.has_token));
    let setup = window.global::<SetupUi>();
    if let Ok(settings) = settings {
        let widgets = widget_views(&settings, relay.as_ref().ok(), locale);
        setup.set_widgets(ModelRc::from(Rc::new(VecModel::from(widgets))));
        setup.set_widgets_loaded(true);
        setup.set_widgets_error(SharedString::default());
        open_first(&window);
    } else {
        setup.set_widgets_error(locale.t("overlays.load_failed").into());
    }
    true
}

#[cfg(test)]
mod tests;
