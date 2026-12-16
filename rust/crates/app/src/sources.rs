//! Settings and Setup share the same source state from CoreHandle.

use crate::locale::Locale;
use crate::shell::{Screen, ScreenContext, ScreenView};
use crate::{
    AppWindow, IconName, PlatformMark, SourceAdapterView, SourceModeView, SourceRowView,
    SourceStrings, SourceUi,
};
use gdv_core::adapter::AccountRole;
use gdv_core::{
    AdapterInfo, CoreError, CoreErrorCode, CoreEvent, CoreHandle, InputKind, SessionState,
    SourceId, SourceInfo, SourceMode, SourceState, Support,
};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::rc::Rc;
use std::sync::Arc;
use tokio::sync::broadcast::error::RecvError;

pub struct SetupScreen(pub slint::Weak<AppWindow>);

impl Screen for SetupScreen {
    fn attach(self: Box<Self>, context: ScreenContext) {
        context.publish(ScreenView {
            icon: IconName::Plug,
            title: context.locale.t("shell.tab.setup"),
            text: String::new(),
        });
        if let Some(window) = self.0.upgrade() {
            bind(&window, context.core, context.locale);
        }
    }
}

fn bind(window: &AppWindow, core: CoreHandle, locale: Arc<Locale>) {
    set_strings(window, &locale);
    let ui = window.global::<SourceUi>();
    ui.on_filter_adapters(|adapters, query| {
        let query = query.trim().to_lowercase();
        model(
            adapters
                .iter()
                .enumerate()
                .filter(|(_, adapter)| adapter.title.to_lowercase().contains(&query))
                .map(|(index, _)| index as i32)
                .collect(),
        )
    });

    let run = {
        let weak = window.as_weak();
        let core = core.clone();
        let locale = Arc::clone(&locale);
        move |action| {
            if let Some(window) = weak.upgrade() {
                run(&window, core.clone(), Arc::clone(&locale), action);
            }
        }
    };
    let save = run.clone();
    ui.on_save(
        move |id, adapter, mode, input, enabled, send, choice, selected, channel_from_signin| {
            save(Action::Save {
                id,
                adapter,
                mode,
                input,
                enabled,
                send,
                choice,
                selected,
                channel_from_signin,
            });
        },
    );
    let remove = run.clone();
    ui.on_remove(move |id| remove(Action::Remove(id)));
    let retry = run.clone();
    ui.on_retry(move |id| retry(Action::Retry(id)));
    let sign_in = run.clone();
    ui.on_sign_in(move |adapter, mode| sign_in(Action::SignIn(adapter, mode)));
    let sign_out = run.clone();
    ui.on_sign_out(move |adapter, mode| sign_out(Action::SignOut(adapter, mode)));
    ui.on_cancel_sign_in(move |adapter, mode| run(Action::Cancel(adapter, mode)));

    let weak = window.as_weak();
    let reload = tokio::sync::Notify::new();
    let reload = Rc::new(reload);
    let reload_control = Rc::clone(&reload);
    ui.on_reload(move || reload_control.notify_one());
    let mut events = core.subscribe();
    let _ = slint::spawn_local(async move {
        refresh(&weak, &core, &locale).await;
        loop {
            let signin = tokio::select! {
                _ = reload.notified() => None,
                event = events.recv() => match event {
                    Ok(CoreEvent::SigninChanged { role: AccountRole::Main, code: Some(CoreErrorCode::SigninPartial), .. }) => {
                        Some(CoreErrorCode::SigninPartial)
                    }
                    Ok(CoreEvent::SourcesChanged | CoreEvent::SourceState { .. } | CoreEvent::SessionChanged { .. } | CoreEvent::SigninChanged { .. })
                    | Err(RecvError::Lagged(_)) => None,
                    Err(RecvError::Closed) => break,
                    _ => continue,
                }
            };
            if let Some(code) = signin {
                if let Some(window) = weak.upgrade() {
                    window
                        .global::<SourceUi>()
                        .set_notice(locale.t(error_key(code)).into());
                }
            }
            refresh(&weak, &core, &locale).await;
        }
    });
}

enum Action {
    Save {
        id: SharedString,
        adapter: SharedString,
        mode: SharedString,
        input: SharedString,
        enabled: bool,
        send: bool,
        choice: SharedString,
        selected: bool,
        channel_from_signin: bool,
    },
    Remove(SharedString),
    Retry(SharedString),
    SignIn(SharedString, SharedString),
    SignOut(SharedString, SharedString),
    Cancel(SharedString, SharedString),
}

impl Action {
    async fn execute(self, core: &CoreHandle) -> Result<Option<CoreError>, CoreError> {
        match self {
            Self::Save {
                id,
                adapter,
                mode,
                input,
                enabled,
                send,
                choice,
                selected,
                channel_from_signin,
            } => {
                let mode = parse_mode(&mode)?;
                if !id.is_empty() {
                    let id = parse_id(&id)?;
                    let input = if channel_from_signin {
                        core.sources()
                            .await?
                            .into_iter()
                            .find(|source| source.id == id && source.mode == mode)
                            .map(|source| source.input.value().to_owned())
                            .unwrap_or_default()
                    } else {
                        input.to_string()
                    };
                    core.source_edit(id, mode, &input, enabled, send).await?;
                } else {
                    let input = if channel_from_signin { "" } else { &input };
                    // Let the adapter validate the add before changing its shared choice.
                    let id = core
                        .source_add(&adapter, mode, input, enabled && choice.is_empty(), send)
                        .await?;
                    if !choice.is_empty() {
                        if let Err(error) = core.settings_set(&choice, selected.into()).await {
                            // A clean rollback leaves the Add form safe to retry.
                            return if core.source_remove(id).await.is_ok() {
                                Err(error)
                            } else {
                                Ok(Some(error))
                            };
                        }
                        if enabled {
                            return Ok(core.source_edit(id, mode, input, true, send).await.err());
                        }
                    }
                }
            }
            Self::Remove(id) => core.source_remove(parse_id(&id)?).await?,
            Self::Retry(id) => {
                let id = parse_id(&id)?;
                let source = core.sources().await?.into_iter().find(|source| {
                    source.id == id
                        && source.enabled
                        && matches!(source.state, SourceState::Error { .. })
                });
                let Some(source) = source else {
                    return Ok(None);
                };
                let session = core.session_state().await?;
                if session.state == SessionState::Running
                    && session
                        .failures
                        .iter()
                        .any(|failure| failure.source_id == id)
                {
                    // Reapply the saved source so the core checks the session
                    // when it decides whether to restart it.
                    core.source_edit(
                        id,
                        source.mode,
                        source.input.value(),
                        source.enabled,
                        source.send,
                    )
                    .await?;
                }
            }
            Self::SignIn(adapter, mode) => {
                core.signin_start(&adapter, parse_mode(&mode)?, AccountRole::Main)
                    .await?;
            }
            Self::SignOut(adapter, mode) => {
                core.signout(&adapter, parse_mode(&mode)?, AccountRole::Main)
                    .await?;
            }
            Self::Cancel(adapter, mode) => {
                core.signin_cancel(&adapter, parse_mode(&mode)?, AccountRole::Main)
                    .await?;
            }
        }
        Ok(None)
    }
}

fn parse_id(id: &str) -> Result<SourceId, CoreError> {
    id.parse()
        .map(SourceId)
        .map_err(|_| CoreError::new(CoreErrorCode::SourceMissing))
}

fn parse_mode(mode: &str) -> Result<SourceMode, CoreError> {
    SourceMode::ALL
        .iter()
        .copied()
        .find(|value| value.as_str() == mode)
        .ok_or_else(|| CoreError::new(CoreErrorCode::EngineNotDeclared))
}

fn run(window: &AppWindow, core: CoreHandle, locale: Arc<Locale>, action: Action) {
    let ui = window.global::<SourceUi>();
    let sign_in = matches!(action, Action::SignIn(..));
    let cancel = matches!(action, Action::Cancel(..));
    let close = matches!(action, Action::Save { .. } | Action::Remove(..));
    if ui.get_busy() || (ui.get_signing_in() && !cancel) {
        return;
    }
    if sign_in {
        ui.set_signing_in(true);
    } else {
        ui.set_busy(true);
    }
    ui.set_notice("".into());
    ui.set_show_app_link(false);
    let weak = window.as_weak();
    let _ = slint::spawn_local(async move {
        let result = action.execute(&core).await;
        if let Some(window) = weak.upgrade() {
            let ui = window.global::<SourceUi>();
            if sign_in {
                ui.set_signing_in(false);
            } else {
                ui.set_busy(false);
            }
            match result {
                Ok(partial_error) => {
                    if !cancel {
                        ui.invoke_reload();
                    }
                    if close {
                        ui.set_editor(0);
                    }
                    if partial_error.is_some() {
                        ui.set_notice(locale.t("sources.add_incomplete").into());
                    }
                }
                Err(error) => {
                    ui.set_notice(locale.t(error_key(error.code)).into());
                    ui.set_show_app_link(needs_app(error.code));
                }
            }
        }
    });
}

async fn refresh(weak: &slint::Weak<AppWindow>, core: &CoreHandle, locale: &Locale) {
    let snapshot = load(core, locale).await;
    let Some(window) = weak.upgrade() else { return };
    let ui = window.global::<SourceUi>();
    match snapshot {
        Ok(view) => {
            let connected = view
                .rows
                .iter()
                .filter(|row| row.connected)
                .cloned()
                .collect();
            ui.set_any_app_required(view.rows.iter().any(|row| row.needs_app));
            ui.set_accounts_error(
                view.accounts_error
                    .map(|_| locale.t("sources.account_status_unavailable").into())
                    .unwrap_or_default(),
            );
            ui.set_adapters(model(view.adapters));
            ui.set_rows(model(view.rows));
            ui.set_connected(model(connected));
            if !ui.get_loaded() {
                ui.set_notice("".into());
            }
            ui.set_loaded(true);
        }
        Err(_) => {
            ui.set_notice(locale.t("sources.load_failed").into());
        }
    }
}

struct SourcesView {
    adapters: Vec<SourceAdapterView>,
    rows: Vec<SourceRowView>,
    accounts_error: Option<CoreErrorCode>,
}

async fn load(core: &CoreHandle, locale: &Locale) -> Result<SourcesView, CoreError> {
    let mut catalog = core.adapters_list().await?;
    catalog.sort_by_key(|adapter| adapter.support == Support::Limited);
    let accounts = core.accounts().await;
    let accounts_error = accounts.as_ref().err().map(|error| error.code);
    let accounts = accounts.unwrap_or_default();
    let mut adapters = Vec::new();
    for adapter in &catalog {
        let mut view = adapter_view(adapter, locale);
        let mut modes: Vec<_> = view.modes.iter().collect();
        for mode in &mut modes {
            if let Some(account) = accounts.iter().find(|account| {
                account.adapter_id == adapter.id
                    && account.mode.as_str() == mode.id.as_str()
                    && account.role == AccountRole::Main
            }) {
                mode.signed_in = true;
                mode.account = if account.name.is_empty() && account.id.is_empty() {
                    locale.t("sources.signed_in").into()
                } else if account.name.is_empty() {
                    account.id.as_str().into()
                } else {
                    account.name.as_str().into()
                };
            }
        }
        view.modes = model(modes);
        if !view.choice_key.is_empty() {
            view.choice_selected = core
                .settings_get(&view.choice_key)
                .await
                .is_ok_and(|value| value.as_bool() == Some(true));
        }
        adapters.push(view);
    }

    let sources = core.sources().await?;
    let session = core.session_state().await?;
    let rows = sources
        .iter()
        .map(|source| {
            let retry = session.state == SessionState::Running
                && session
                    .failures
                    .iter()
                    .any(|failure| failure.source_id == source.id);
            source_view(source, &catalog, locale, retry)
        })
        .collect();
    Ok(SourcesView {
        adapters,
        rows,
        accounts_error,
    })
}

fn adapter_view(adapter: &AdapterInfo, locale: &Locale) -> SourceAdapterView {
    let t = |key| SharedString::from(locale.t(key));
    let modes = adapter
        .modes
        .iter()
        .map(|mode| {
            let supports = |predicate: fn(&gdv_core::Capabilities) -> bool| {
                mode.engines
                    .iter()
                    .any(|entry| predicate(&entry.capabilities))
            };
            let send = supports(|caps| caps.send.is_some());
            let mut capabilities = Vec::new();
            if supports(|caps| caps.capture.chat) {
                capabilities.push(locale.t("sources.read_chat"));
            }
            if send {
                capabilities.push(locale.t("sources.send_chat"));
            }
            if supports(|caps| !caps.capture.events.is_empty()) {
                capabilities.push(locale.t("sources.stream_events"));
            }
            SourceModeView {
                id: mode.mode.as_str().into(),
                title: t(mode_key(mode.mode)),
                sign_in: mode.signin_roles.contains(&AccountRole::Main),
                signed_in: false,
                account: "".into(),
                channel_from_signin: mode.channel_from_signin,
                send,
                capabilities: capabilities.join(" · ").into(),
            }
        })
        .collect();
    let choice = adapter
        .setup_choices
        .iter()
        .find_map(|key| {
            locale
                .lookup(&format!("sources.choice.{key}"))
                .map(|label| (key.as_str(), label))
        })
        .unwrap_or_default();
    let title = platform_title(&adapter.id, locale);
    let dialog_title = |key| locale.t(key).replace("{platform}", &title).into();
    SourceAdapterView {
        id: adapter.id.as_str().into(),
        connect_title: dialog_title("shell.connect_2"),
        edit_title: dialog_title("shell.configure"),
        title,
        mark: platform_mark(&adapter.id),
        limited: adapter.support == Support::Limited,
        input_label: t(match adapter.input_kind {
            InputKind::Handle => "sources.channel",
            InputKind::Url => "sources.channel_url",
            InputKind::HandleOrUrl => "shell.channel_or_url",
        }),
        modes: model(modes),
        preferred_mode: adapter
            .modes
            .iter()
            .position(|mode| mode.mode == SourceMode::Website)
            .unwrap_or_default() as i32,
        choice_key: choice.0.into(),
        choice_label: choice.1.into(),
        choice_selected: false,
    }
}

fn source_view(
    source: &SourceInfo,
    catalog: &[AdapterInfo],
    locale: &Locale,
    retry: bool,
) -> SourceRowView {
    let state = &source.state;
    let adapter = catalog
        .iter()
        .enumerate()
        .find(|(_, adapter)| adapter.id == source.adapter_id);
    let mode_index = adapter.and_then(|(_, adapter)| {
        adapter
            .modes
            .iter()
            .position(|mode| mode.mode == source.mode)
    });
    SourceRowView {
        id: source.id.0.to_string().into(),
        title: platform_title(&source.adapter_id, locale),
        mark: platform_mark(&source.adapter_id),
        channel: source.input.value().into(),
        status: locale.t(status_key(source.enabled, state)).into(),
        mode: locale.t(mode_key(source.mode)).into(),
        limited: adapter.is_some_and(|(_, adapter)| adapter.support == Support::Limited),
        connected: source.enabled && matches!(state, SourceState::Connected),
        needs_app: source.enabled
            && matches!(state, SourceState::Error { code } if needs_app(*code)),
        adapter_index: adapter
            .zip(mode_index)
            .map_or(-1, |((index, _), _)| index as i32),
        mode_index: mode_index.unwrap_or_default() as i32,
        enabled: source.enabled,
        send: source.send,
        retry: retry && source.enabled && matches!(state, SourceState::Error { .. }),
    }
}

fn status_key(enabled: bool, state: &SourceState) -> &'static str {
    if !enabled {
        return "id.status.disabled";
    }
    match state {
        SourceState::Connecting | SourceState::Switched { .. } => "id.status.connecting",
        SourceState::Connected => "id.status.listening",
        SourceState::Stopped => "id.status.ready",
        SourceState::Reconnecting {
            code: CoreErrorCode::StreamNotLive,
        } => "id.status.waiting_for_stream",
        SourceState::Reconnecting { .. } => "id.status.reconnecting",
        SourceState::Error {
            code: CoreErrorCode::SessionMissing | CoreErrorCode::SessionExpired,
        } => "id.status.sign_in_required",
        SourceState::Error { code } if needs_app(*code) => "sources.app_required",
        SourceState::Error { .. } => "id.status.connection_failed",
    }
}

fn error_key(code: CoreErrorCode) -> &'static str {
    match code {
        CoreErrorCode::InputNotAChannel => "sources.invalid_channel",
        CoreErrorCode::SourceExists => "sources.already_added",
        CoreErrorCode::PortInUse => "sources.signin_port_in_use",
        CoreErrorCode::SigninCancelled => "sources.signin_cancelled",
        CoreErrorCode::SigninTimeout => "sources.signin_timeout",
        CoreErrorCode::SigninPartial => "sources.signin_partial",
        CoreErrorCode::SigninNotDeclared | CoreErrorCode::NotImplemented => {
            "sources.signin_unavailable"
        }
        CoreErrorCode::ClientIdMissing | CoreErrorCode::ClientSecretMissing => {
            "sources.app_required"
        }
        CoreErrorCode::CredentialIo => "apps.platform_apps_storage_error",
        _ => "sources.change_failed",
    }
}

fn needs_app(code: CoreErrorCode) -> bool {
    matches!(
        code,
        CoreErrorCode::ClientIdMissing | CoreErrorCode::ClientSecretMissing
    )
}

// The window counterpart of app/shared/platform-look.js. An empty path uses the globe.
fn platform_mark(id: &str) -> PlatformMark {
    let (path, dark, light) = match id {
        "twitch" => (
            "M4 2h18v13l-6 6h-5l-3 3v-3H4V2zm2 2v15h4v2l2-2h4l4-4V4H6zm4 3h2v7h-2zm5 0h2v7h-2z",
            0xa970ff,
            0x7135ac,
        ),
        "youtube" => (
            "M22 7s-.2-2-2-2.5C18 4 12 4 12 4S6 4 4 4.5C2.2 5 2 7 2 7s-.5 2-.5 5S2 17 2 17s.2 2 2 2.5c2 .5 8 .5 8 .5s6 0 8-.5c1.8-.5 2-2.5 2-2.5s.5-2 .5-5S22 7 22 7zM10 8l6 4-6 4z",
            0xff4444,
            0xae2525,
        ),
        _ => return PlatformMark::default(),
    };
    PlatformMark {
        path: path.into(),
        dark: slint::Color::from_argb_encoded(0xff000000 | dark),
        light: slint::Color::from_argb_encoded(0xff000000 | light),
    }
}

fn platform_title(id: &str, locale: &Locale) -> SharedString {
    locale
        .lookup(&format!("sources.platform.{id}"))
        .unwrap_or(id)
        .into()
}

fn mode_key(mode: SourceMode) -> &'static str {
    match mode {
        SourceMode::Website => "apps.tab.website",
        SourceMode::Api => "apps.tab.platform_api",
    }
}

fn model<T: Clone + 'static>(values: Vec<T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from(values)))
}

fn set_strings(window: &AppWindow, locale: &Locale) {
    let strings = window.global::<SourceStrings>();
    let t = |key| SharedString::from(locale.t(key));
    strings.set_setup(t("shell.set_up_multichat"));
    strings.set_setup_help(t("shell.connect_the_channels_you_want_to"));
    strings.set_platforms(t("shell.platforms"));
    strings.set_none_connected(t("shell.no_platforms_connected"));
    strings.set_obs(t("shell.obs"));
    strings.set_widgets(t("shell.stream_widgets"));
    strings.set_sources(t("sources.title"));
    strings.set_website_first(t("sources.website_first"));
    strings.set_apps_hint(t("sources.apps_hint"));
    strings.set_app_required(t("sources.app_required"));
    strings.set_overlays_hint(t("sources.overlays_hint"));
    strings.set_open_sources(t("sources.open_sources"));
    strings.set_open_apps(t("id.topic.platform_apps"));
    strings.set_open_overlays(t("shell.open_editor"));
    strings.set_add(t("shell.add_platform"));
    strings.set_edit(t("sources.edit"));
    strings.set_no_sources(t("sources.no_sources"));
    strings.set_add_hint(t("shell.add_a_channel_to_collect_its"));
    strings.set_connect(t("shell.connect"));
    strings.set_integrations(t("id.group.integrations"));
    strings.set_loading(t("sources.loading"));
    strings.set_find(t("shell.find_a_platform"));
    strings.set_no_platforms(t("shell.no_platforms_found"));
    strings.set_limited(t("platforms.limited"));
    strings.set_mode(t("apps.connection"));
    strings.set_sign_in(t("engine.sign_in"));
    strings.set_sign_out(t("sources.sign_out"));
    strings.set_waiting_sign_in(t("sources.waiting_sign_in"));
    strings.set_account_channel(t("sources.account_channel"));
    strings.set_enabled(t("engine.collect_messages_from_this_source"));
    strings.set_sending(t("engine.allow_sending_messages_from_this_app"));
    strings.set_confirm_remove(t("sources.confirm_remove"));
    strings.set_back(t("engine.back"));
}

#[cfg(test)]
mod tests;
