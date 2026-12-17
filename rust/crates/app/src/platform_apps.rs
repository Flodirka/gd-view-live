//! Platform Apps uses the adapter catalog and reads only saved-state flags.

use crate::locale::Locale;
use crate::shell::{Screen, ScreenContext, ScreenView};
use crate::{AppWindow, IconName, PlatformAppView, SettingsStrings};
use gdv_core::adapter::ApiClientField;
use gdv_core::{AdapterInfo, CoreError, CoreErrorCode, CoreHandle, SigninClientStatus};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::rc::Rc;
use std::sync::Arc;

struct PlatformApp {
    adapter: AdapterInfo,
    status: Result<SigninClientStatus, CoreError>,
}

async fn load(core: &CoreHandle) -> Result<Vec<PlatformApp>, CoreError> {
    let mut apps = Vec::new();
    for adapter in core.adapters_list().await? {
        if adapter.api_client_fields.is_empty() {
            continue;
        }
        let status = core.signin_client_status(&adapter.id).await;
        apps.push(PlatformApp { adapter, status });
    }
    Ok(apps)
}

enum Action {
    Load,
    Save(String, String, String),
    Remove(String),
}

impl Action {
    async fn execute(self, core: &CoreHandle) -> Result<&'static str, CoreError> {
        match self {
            Self::Load => Ok(""),
            Self::Save(adapter, id, value) => {
                let replacement = (!value.trim().is_empty()).then_some(value.as_str());
                core.signin_client_set(&adapter, &id, replacement).await?;
                Ok("apps.platform_app_saved")
            }
            Self::Remove(adapter) => {
                core.signin_client_remove(&adapter).await?;
                Ok("apps.platform_app_removed")
            }
        }
    }
}

pub struct SettingsScreen(pub slint::Weak<AppWindow>);

impl Screen for SettingsScreen {
    fn attach(self: Box<Self>, context: ScreenContext) {
        let view = ScreenView {
            icon: IconName::Settings,
            title: context.locale.t("id.topic.platform_apps"),
            text: context.locale.t("apps.platform_apps_help"),
        };
        context.publish(view.clone());
        if let Some(window) = self.0.upgrade() {
            bind(&window, context, view);
        }
    }
}

fn bind(window: &AppWindow, context: ScreenContext, view: ScreenView) {
    set_strings(window, &context.locale);

    let topic = view.title.to_lowercase();
    let help = view.text.to_lowercase();
    let source_topic = context.locale.t("shell.platforms").to_lowercase();
    let source_help = context.locale.t("sources.platforms_help").to_lowercase();
    window.on_matches_settings_topic(move |query, sources| {
        let term = query.trim().to_lowercase();
        if sources {
            source_topic.contains(&term) || source_help.contains(&term)
        } else {
            topic.contains(&term) || help.contains(&term)
        }
    });

    let run = {
        let weak = window.as_weak();
        move |action| {
            if let Some(window) = weak.upgrade() {
                run(
                    &window,
                    context.core.clone(),
                    Arc::clone(&context.locale),
                    action,
                );
            }
        }
    };
    let reload = run.clone();
    window.on_platform_apps_reload(move || reload(Action::Load));
    let save = run.clone();
    window.on_platform_app_save(move |adapter, id, value| {
        save(Action::Save(
            adapter.to_string(),
            id.to_string(),
            value.to_string(),
        ));
    });
    window.on_platform_app_remove(move |adapter| run(Action::Remove(adapter.to_string())));
}

fn run(window: &AppWindow, core: CoreHandle, locale: Arc<Locale>, action: Action) {
    if window.get_platform_apps_busy() {
        return;
    }
    window.set_platform_apps_busy(true);
    window.set_platform_app_notice("".into());
    window.set_platform_app_error(false);
    let weak = window.as_weak();
    let worker_locale = Arc::clone(&locale);
    let worker = std::thread::Builder::new()
        .name("platform-apps".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .expect("runtime");
            runtime.block_on(async {
                let changed = action.execute(&core).await;
                let apps = if changed.is_ok() {
                    Some(load(&core).await)
                } else {
                    None
                };
                let _ = weak.upgrade_in_event_loop(move |window| {
                    update(&window, &worker_locale, changed, apps);
                    window.set_platform_apps_busy(false);
                });
            });
        });
    if worker.is_err() {
        window.set_platform_app_notice(locale.t("apps.platform_apps_unavailable").into());
        window.set_platform_app_error(true);
        window.set_platform_apps_busy(false);
    }
}

fn update(
    window: &AppWindow,
    locale: &Locale,
    changed: Result<&str, CoreError>,
    apps: Option<Result<Vec<PlatformApp>, CoreError>>,
) {
    let (message, failed) = match changed {
        Ok(message) => {
            window.set_platform_app_editor("".into());
            match apps {
                Some(Ok(apps)) => {
                    let apps: Vec<_> = apps.into_iter().map(|app| view(app, locale)).collect();
                    window.set_platform_apps(ModelRc::from(Rc::new(VecModel::from(apps))));
                    window.set_platform_apps_loaded(true);
                    (message, false)
                }
                Some(Err(_)) => {
                    window.set_platform_apps(ModelRc::default());
                    window.set_platform_apps_loaded(false);
                    ("apps.platform_apps_unavailable", true)
                }
                None => (message, false),
            }
        }
        Err(error) => (
            match error.code {
                CoreErrorCode::ClientIdMissing => "apps.enter_the_client_id",
                CoreErrorCode::ClientSecretMissing => "apps.enter_the_client_secret",
                CoreErrorCode::CredentialIo => "apps.platform_apps_storage_error",
                _ => "apps.platform_app_change_failed",
            },
            true,
        ),
    };
    window.set_platform_app_notice(if message.is_empty() {
        "".into()
    } else {
        locale.t(message).into()
    });
    window.set_platform_app_error(failed);
}

fn view(app: PlatformApp, locale: &Locale) -> PlatformAppView {
    // Registration instructions are presentation data. The form comes from
    // the adapter fields and saved-state flags.
    let title_key = format!("apps.{}.title", app.adapter.id);
    let help_key = format!("apps.{}.help", app.adapter.id);
    let title = locale.lookup(&title_key).unwrap_or(&app.adapter.id);
    let help = locale.lookup(&help_key).unwrap_or_default();
    let status = app.status.as_ref().ok();
    // A provider with a dynamic port has no fixed address to register.
    let redirect = app
        .adapter
        .redirect_address
        .as_deref()
        .filter(|address| !address.contains("{port}"))
        .map(|address| status.map_or(address, |s| s.redirect_address.as_str()))
        .unwrap_or_default();
    let unreadable = app
        .status
        .as_ref()
        .is_err_and(|error| error.code == CoreErrorCode::CredentialIo);
    let status_error = app.status.as_ref().err().map(|_| {
        if unreadable {
            "apps.platform_apps_storage_error"
        } else {
            "apps.platform_app_status_unavailable"
        }
    });
    PlatformAppView {
        id: app.adapter.id.as_str().into(),
        title: title.into(),
        help: help.into(),
        redirect: redirect.into(),
        needs_id: app
            .adapter
            .api_client_fields
            .contains(&ApiClientField::ClientId),
        needs_secret: app
            .adapter
            .api_client_fields
            .contains(&ApiClientField::ClientSecret),
        id_set: status.is_some_and(|s| s.client_id_set),
        secret_set: status.is_some_and(|s| s.client_secret_set),
        unreadable,
        status_error: status_error
            .map(|key| locale.t(key).into())
            .unwrap_or_default(),
    }
}

fn set_strings(window: &AppWindow, locale: &Locale) {
    let strings = window.global::<SettingsStrings>();
    let t = |key| SharedString::from(locale.t(key));
    strings.set_title(t("settings.settings"));
    strings.set_back(t("settings.back_to_workspace"));
    strings.set_search(t("settings.find_a_setting"));
    strings.set_search_label(t("settings.find_a_setting_2"));
    strings.set_no_settings(t("settings.no_settings_found"));
    strings.set_platform_apps(t("id.topic.platform_apps"));
    strings.set_signin_help(t("apps.platform_apps_signin_help"));
    strings.set_loading(t("apps.loading_saved_apps"));
    strings.set_no_apps(t("apps.no_platform_apps"));
    strings.set_saved(t("apps.saved"));
    strings.set_not_set(t("apps.not_set"));
    strings.set_client_id(t("apps.client_id"));
    strings.set_client_secret(t("apps.client_secret"));
    strings.set_reenter_id(t("apps.reenter_client_id"));
    strings.set_keep_secret(t("apps.keep_client_secret"));
    strings.set_show(t("apps.show_value"));
    strings.set_hide(t("apps.hide_value"));
    strings.set_save(t("shell.save"));
    strings.set_add(t("apps.add_platform_app"));
    strings.set_edit(t("apps.edit_platform_app"));
    strings.set_remove(t("shell.remove"));
    strings.set_remove_title(t("apps.remove_platform_app"));
    strings.set_remove_help(t("apps.remove_platform_app_help"));
    strings.set_redirect(t("apps.redirect_address"));
    strings.set_cancel(t("shell.cancel"));
    strings.set_retry(t("shell.retry"));
}

#[cfg(test)]
mod tests;
