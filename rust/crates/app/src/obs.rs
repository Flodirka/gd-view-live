//! OBS state and configuration shared by Setup and Settings.

use crate::locale::Locale;
use crate::{AppWindow, ObsStrings, ObsUi, SetupUi};
use gdv_core::{CoreErrorCode, CoreEvent, CoreHandle, ObsConfig, ObsState, ObsStatus};
use slint::{ComponentHandle, SharedString};
use std::sync::Arc;
use tokio::sync::broadcast::error::RecvError;

pub fn bind(window: &AppWindow, core: CoreHandle, locale: Arc<Locale>) {
    let t = |key| SharedString::from(locale.t(key));
    let strings = window.global::<ObsStrings>();
    strings.set_dismiss(t("shell.close"));
    strings.set_use_local(t("obs.use_local"));
    strings.set_help(t("shell.in_obs_open_tools_websocket_server"));
    strings.set_host(t("obs.host"));
    strings.set_port(t("obs.port"));
    let caption = t("obs.obs_websocket_password");
    let keep = t("obs.leave_empty_to_keep_the_saved");
    strings.set_password(caption);
    strings.set_keep_password(keep);
    strings.set_auto_start(t("panels.auto_start_with_obs"));
    strings.set_auto_stop(t("panels.auto_stop_with_obs"));
    strings.set_automation_help(t("obs.connection_automation_help"));
    strings.set_connect(t("obs.connect"));
    strings.set_disconnect(t("obs.disconnect"));

    let ui = window.global::<ObsUi>();
    let dismiss_core = core.clone();
    let weak = window.as_weak();
    let dismiss_locale = Arc::clone(&locale);
    ui.on_dismiss(move || {
        let core = dismiss_core.clone();
        let weak = weak.clone();
        let locale = Arc::clone(&dismiss_locale);
        let _ = slint::spawn_local(async move {
            if core.obs_dismiss_notice().await.is_ok() {
                refresh(&weak, &core, &locale).await;
            }
        });
    });
    let heading = locale.t("shell.obs_connection").to_lowercase();
    ui.on_matches_topic(move |query| heading.contains(&query.trim().to_lowercase()));
    window
        .global::<SetupUi>()
        .set_obs_status(t("sources.loading_obs"));

    let weak = window.as_weak();
    let save_core = core.clone();
    let save_locale = Arc::clone(&locale);
    ui.on_save(move |host, port, auth, auto_start, auto_stop| {
        let host = host.trim().to_owned();
        let Ok(port) = port.trim().parse::<u16>() else {
            if let Some(window) = weak.upgrade() {
                window
                    .global::<ObsUi>()
                    .set_error(save_locale.t("obs.enter_a_host_and_valid_port").into());
            }
            return;
        };
        configure(
            weak.clone(),
            save_core.clone(),
            Arc::clone(&save_locale),
            Some(ObsConfig {
                host,
                port,
                auto_start,
                auto_stop,
            }),
            auth,
        );
    });

    let weak = window.as_weak();
    let remove_core = core.clone();
    let remove_locale = Arc::clone(&locale);
    ui.on_disconnect(move || {
        configure(
            weak.clone(),
            remove_core.clone(),
            Arc::clone(&remove_locale),
            None,
            SharedString::default(),
        );
    });

    let weak = window.as_weak();
    let mut events = core.subscribe();
    let _ = slint::spawn_local(async move {
        refresh(&weak, &core, &locale).await;
        loop {
            match events.recv().await {
                Ok(CoreEvent::ObsChanged { .. }) | Err(RecvError::Lagged(_)) => {
                    if !refresh(&weak, &core, &locale).await {
                        break;
                    }
                }
                Err(RecvError::Closed) => break,
                _ => {}
            }
        }
    });
}

fn configure(
    weak: slint::Weak<AppWindow>,
    core: CoreHandle,
    locale: Arc<Locale>,
    config: Option<ObsConfig>,
    auth: SharedString,
) {
    let Some(window) = weak.upgrade() else { return };
    let ui = window.global::<ObsUi>();
    if ui.get_busy() {
        return;
    }
    ui.set_busy(true);
    ui.set_error(SharedString::default());
    let _ = slint::spawn_local(async move {
        let result = core.obs_configure(config, Some(auth.as_str())).await;
        if result.is_ok() {
            refresh(&weak, &core, &locale).await;
        }
        if let Some(window) = weak.upgrade() {
            let ui = window.global::<ObsUi>();
            ui.set_busy(false);
            if let Err(error) = result {
                let key = match error.code {
                    CoreErrorCode::InvalidAddress => "obs.enter_a_host_and_valid_port",
                    _ => "obs.configuration_failed",
                };
                ui.set_error(locale.t(key).into());
            }
        }
    });
}

async fn refresh(weak: &slint::Weak<AppWindow>, core: &CoreHandle, locale: &Locale) -> bool {
    let status = core.obs_status().await;
    let Some(window) = weak.upgrade() else {
        return false;
    };
    let setup = window.global::<SetupUi>();
    let ui = window.global::<ObsUi>();
    let Ok(status) = status else {
        setup.set_obs_status(locale.t("obs.status_unavailable").into());
        return true;
    };
    let (key, connected) = status_view(&status);
    setup.set_obs_status(locale.t(key).into());
    setup.set_obs_connected(connected);
    ui.set_local_fallback(connected && status.reason == Some(CoreErrorCode::ObsLoopbackUsed));
    ui.set_notice(match status.notice {
        Some(CoreErrorCode::AutoStartNoSource) => locale.t("obs.no_enabled_source").into(),
        Some(CoreErrorCode::AutoStartSourceFailed) => locale.t("obs.source_failed").into(),
        _ => SharedString::default(),
    });
    let configured = status.config.is_some();
    let config = status.config.unwrap_or_default();
    ui.set_host(config.host.into());
    ui.set_port(config.port.to_string().into());
    ui.set_auto_start(config.auto_start);
    ui.set_auto_stop(config.auto_stop);
    ui.set_loaded(true);
    setup.set_obs_configured(configured);
    true
}

pub(crate) fn status_view(status: &ObsStatus) -> (&'static str, bool) {
    match (status.state, status.reason) {
        (ObsState::Armed, _) if status.output_active => ("shell.streaming", true),
        (ObsState::Armed, _) => ("id.diag.connected", true),
        (ObsState::Waiting, Some(CoreErrorCode::ObsAuthFailed)) => {
            ("id.status.wrong_password", false)
        }
        (ObsState::Waiting, Some(CoreErrorCode::ObsUnreachable)) => {
            ("id.status.obs_not_reachable_retrying", false)
        }
        (ObsState::Waiting, _) => ("id.status.connecting", false),
        (ObsState::Off, _) if status.config.is_some() => ("id.diag.configured", false),
        (ObsState::Off, _) => ("shell.not_connected", false),
    }
}

#[cfg(test)]
mod tests;
