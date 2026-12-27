//! Settings and Setup share the same source state from CoreHandle.

use crate::locale::Locale;
use crate::shell::{Screen, ScreenContext, ScreenView};
use crate::{
    AppWindow, ChatStatus, ChatTone, IconName, PlatformMark, SetupStrings, SourceAdapterView,
    SourceModeView, SourcePickerView, SourceRowView, SourceStrings, SourceUi,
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

const PLATFORM_CATALOG: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/platform-picker.rs"));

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
    ui.on_find_source(|rows, id| rows.iter().find(|row| row.id == id).unwrap_or_default());
    let categories: Vec<_> = [
        ("", "shell.all"),
        ("streaming", "sources.category_streaming"),
        ("meetings", "sources.category_meetings"),
        ("communities", "sources.category_communities"),
        ("adult", "sources.category_adult"),
        ("shopping", "sources.category_shopping"),
    ]
    .into_iter()
    .filter(|(id, _)| id.is_empty() || PLATFORM_CATALOG.iter().any(|entry| entry.1 == *id))
    .collect();
    window.global::<SourceStrings>().set_categories(model(
        categories
            .iter()
            .map(|(_, key)| locale.t(key).into())
            .collect(),
    ));
    ui.on_filter_platforms(move |platforms, query, category| {
        let category = categories
            .get(category as usize)
            .map_or("", |entry| entry.0);
        let query = query.trim().to_lowercase();
        model(
            platforms
                .iter()
                .filter(|platform| {
                    (category.is_empty() || platform.category == category)
                        && platform.title.to_lowercase().contains(&query)
                })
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
        move |id,
              adapter,
              mode,
              input,
              label,
              enabled,
              send,
              choice,
              selected,
              channel_from_signin| {
            save(Action::Save {
                id,
                label,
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
        label: SharedString,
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
                label,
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
                if channel_from_signin
                    && main_account(&core.accounts().await?, &adapter, mode.as_str()).is_none()
                {
                    return Err(CoreError::new(CoreErrorCode::SessionMissing));
                }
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
                    core.source_edit_named(id, mode, &input, enabled, send, Some(&label))
                        .await?;
                } else {
                    let input = if channel_from_signin { "" } else { &input };
                    // Let the adapter validate the add before changing its shared choice.
                    let id = core
                        .source_add_named(
                            &adapter,
                            mode,
                            input,
                            enabled && choice.is_empty(),
                            send,
                            &label,
                        )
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
        let operation = match &action {
            Action::Save { .. } => "save",
            Action::Retry(..) => "retry",
            Action::Remove(..) => "remove",
            Action::SignIn(..) => "signin",
            Action::SignOut(..) => "signout",
            Action::Cancel(..) => "cancel",
        };
        let result = action.execute(&core).await;
        if let Err(error) | Ok(Some(error)) = &result {
            log::warn!(
                "code=source_action_failed step={operation} reason={}",
                error.code.as_str()
            );
        }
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
            ui.set_accounts_error(
                view.accounts_error
                    .map(|_| locale.t("sources.account_status_unavailable").into())
                    .unwrap_or_default(),
            );
            ui.set_picker(model(picker_view(&view.adapters)));
            ui.set_adapters(model(view.adapters));
            ui.set_rows(model(view.rows));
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

fn main_account<'a>(
    accounts: &'a [gdv_core::Account],
    adapter: &str,
    mode: &str,
) -> Option<&'a gdv_core::Account> {
    accounts.iter().find(|account| {
        account.adapter_id == adapter
            && account.mode.as_str() == mode
            && account.role == AccountRole::Main
    })
}

async fn load(core: &CoreHandle, locale: &Locale) -> Result<SourcesView, CoreError> {
    let mut catalog = core.adapters_list().await?;
    catalog.sort_by_key(|adapter| adapter.support == Support::Limited);
    for adapter in &mut catalog {
        adapter
            .modes
            .sort_by_key(|mode| mode.mode != SourceMode::Api);
    }
    let accounts = core.accounts().await;
    let accounts_error = accounts.as_ref().err().map(|error| error.code);
    let accounts = accounts.unwrap_or_default();
    let mut adapters = Vec::new();
    for adapter in &catalog {
        let mut view = adapter_view(adapter, locale);
        let mut modes: Vec<_> = view.modes.iter().collect();
        for mode in &mut modes {
            if let Some(account) = main_account(&accounts, &adapter.id, &mode.id) {
                mode.signed_in = true;
                mode.account = if account.name.is_empty() {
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
            source_view(source, &catalog, &accounts, locale, retry)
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
            let mode_id = mode.mode.as_str();
            let sign_in_key = format!("sources.{}.{mode_id}.sign_in", adapter.id);
            let hint_key = format!("sources.{mode_id}.hint");
            SourceModeView {
                id: mode.mode.as_str().into(),
                title: t(mode_key(mode.mode)),
                sign_in: mode.signin_roles.contains(&AccountRole::Main),
                signed_in: false,
                account: "".into(),
                channel_from_signin: mode.channel_from_signin,
                send,
                sign_in_label: locale
                    .lookup(&sign_in_key)
                    .unwrap_or(&locale.t("engine.sign_in"))
                    .into(),
                hint: locale.lookup(&hint_key).unwrap_or_default().into(),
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
    let (title, mark) = platform(&adapter.id);
    let dialog_title = |key| locale.t(key).replace("{platform}", &title).into();
    SourceAdapterView {
        id: adapter.id.as_str().into(),
        connect_title: dialog_title("shell.connect_2"),
        edit_title: dialog_title("shell.configure"),
        title,
        mark,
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
    accounts: &[gdv_core::Account],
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
    let (platform, mark) = platform(&source.adapter_id);
    let mut channel = source.input.value();
    if channel.is_empty()
        && adapter
            .zip(mode_index)
            .is_some_and(|((_, adapter), index)| adapter.modes[index].channel_from_signin)
    {
        if let Some(account) = main_account(accounts, &source.adapter_id, source.mode.as_str()) {
            channel = &account.name;
        }
    }
    let title = if !source.label.is_empty() {
        source.label.as_str().into()
    } else if !channel.is_empty() {
        channel.into()
    } else {
        platform
    };
    SourceRowView {
        id: source.id.0.to_string().into(),
        title,
        mark,
        label: source.label.as_str().into(),
        channel: channel.into(),
        chat: chat_status(source.enabled, state, locale),
        mode: locale
            .t(match source.mode {
                SourceMode::Api => "sources.api_short",
                mode => mode_key(mode),
            })
            .into(),
        limited: adapter.is_some_and(|(_, adapter)| adapter.support == Support::Limited),
        adapter_index: adapter
            .zip(mode_index)
            .map_or(-1, |((index, _), _)| index as i32),
        mode_index: mode_index.unwrap_or_default() as i32,
        enabled: source.enabled,
        send: source.send,
        retry: retry && source.enabled && matches!(state, SourceState::Error { .. }),
    }
}

pub(crate) fn chat_status(enabled: bool, state: &SourceState, locale: &Locale) -> ChatStatus {
    use CoreErrorCode as Code;
    use SourceState as State;
    let (tone, key, hint) = match state {
        _ if !enabled => (ChatTone::Inactive, "id.status.disabled", ""),
        State::Stopped => (
            ChatTone::Inactive,
            "id.status.chat_stopped",
            "shell.start_collection_when_you_are_ready",
        ),
        State::Connecting | State::Switched { .. } => (
            ChatTone::Pending,
            "id.status.connecting",
            "sources.checking_chat",
        ),
        State::Connected => (
            ChatTone::Connected,
            "id.status.chat_connected",
            "shell.incoming_messages_will_appear_here",
        ),
        State::Reconnecting {
            code: Code::StreamNotLive,
        } => (
            ChatTone::Pending,
            "id.status.waiting_for_stream",
            "sources.await_stream",
        ),
        State::Reconnecting {
            code: Code::ChatNotReady,
        } => (
            ChatTone::Pending,
            "id.status.waiting_for_chat",
            "sources.await_chat",
        ),
        State::Reconnecting {
            code: Code::QuotaExceeded,
        } => (
            ChatTone::Pending,
            "id.status.quota_wait",
            "sources.retry_auto",
        ),
        State::Reconnecting {
            code: Code::RateLimited,
        } => (
            ChatTone::Pending,
            "id.status.rate_wait",
            "sources.retry_auto",
        ),
        State::Reconnecting { .. } => (
            ChatTone::Pending,
            "id.status.reconnecting",
            "sources.retry_auto",
        ),
        State::Error {
            code: Code::SessionMissing | Code::SessionExpired,
        } => (
            ChatTone::Login,
            "id.status.sign_in_required",
            "sources.login_chat",
        ),
        State::Error {
            code: Code::StreamNotLive,
        } => (
            ChatTone::Failed,
            "id.status.stream_not_live",
            "sources.check_chat",
        ),
        State::Error {
            code: Code::LiveChatEnded,
        } => (
            ChatTone::Inactive,
            "id.status.chat_ended",
            "sources.chat_ended_help",
        ),
        State::Error { .. } => (
            ChatTone::Failed,
            "id.status.connection_failed",
            "sources.check_chat",
        ),
    };
    ChatStatus {
        tone,
        label: locale.t(key).into(),
        hint: if hint.is_empty() {
            SharedString::new()
        } else {
            locale.t(hint).into()
        },
    }
}

fn error_key(code: CoreErrorCode) -> &'static str {
    match code {
        CoreErrorCode::InputNotAChannel => "sources.invalid_channel",
        CoreErrorCode::SessionMissing => "id.status.sign_in_required",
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

pub(crate) fn platform(id: &str) -> (SharedString, PlatformMark) {
    let (name, path, dark, light) = include!(concat!(env!("OUT_DIR"), "/platforms.rs"));
    (
        name.into(),
        PlatformMark {
            path: path.into(),
            dark: slint::Color::from_argb_encoded(0xff000000 | dark),
            light: slint::Color::from_argb_encoded(0xff000000 | light),
        },
    )
}

fn picker_view(adapters: &[SourceAdapterView]) -> Vec<SourcePickerView> {
    let registered = adapters.iter().enumerate().map(|(index, adapter)| {
        let category = PLATFORM_CATALOG
            .iter()
            .find(|entry| adapter.id == entry.0)
            .map_or("", |entry| entry.1);
        SourcePickerView {
            mark: adapter.mark.clone(),
            title: adapter.title.clone(),
            category: category.into(),
            adapter_index: index as i32,
            limited: adapter.limited,
        }
    });
    let upcoming = PLATFORM_CATALOG
        .iter()
        .filter(|(id, _)| !adapters.iter().any(|adapter| adapter.id == *id))
        .map(|(id, category)| {
            let (title, mark) = platform(id);
            SourcePickerView {
                mark,
                title,
                category: (*category).into(),
                adapter_index: -1,
                limited: false,
            }
        });
    registered.chain(upcoming).collect()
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
    strings.set_obs(t("shell.obs_connection"));
    strings.set_widgets(t("shell.stream_widgets"));
    strings.set_platforms_help(t("sources.platforms_help"));
    strings.set_application(t("id.group.application"));
    strings.set_open_apps(t("id.topic.platform_apps"));
    strings.set_add(t("shell.add_platform"));
    strings.set_edit(t("sources.edit_row"));
    strings.set_add_hint(t("shell.add_a_channel_to_collect_its"));
    strings.set_connect(t("shell.connect"));
    strings.set_integrations(t("id.group.integrations"));
    strings.set_loading(t("sources.loading"));
    strings.set_find(t("shell.find_a_platform"));
    strings.set_category(t("sources.category"));
    strings.set_coming_later(t("sources.coming_later"));
    strings.set_picker_help(t("sources.picker_help"));
    strings.set_no_platforms(t("shell.no_platforms_found"));
    strings.set_limited(t("platforms.limited"));
    strings.set_mode(t("apps.connection"));
    strings.set_sign_in(t("engine.sign_in"));
    strings.set_signed_in(t("sources.signed_in"));
    strings.set_chat(t("shell.kind.chat"));
    strings.set_account(t("shell.account"));
    strings.set_in_use(t("sources.in_use"));
    strings.set_sign_out(t("sources.sign_out"));
    strings.set_waiting_sign_in(t("sources.waiting_sign_in"));
    strings.set_sign_in_required(t("id.status.sign_in_required"));
    strings.set_row_name(t("sources.row_name"));
    strings.set_enabled(t("engine.collect_messages_from_this_source"));
    strings.set_sending(t("sources.allow_send"));
    strings.set_confirm_remove(t("sources.remove_platform"));
    let template = locale.t("sources.remove_platform_help");
    strings.on_remove_description(move |name| template.replace("{name}", &name).into());
    strings.set_back(t("engine.back"));

    let setup = window.global::<SetupStrings>();
    setup.set_configure(t("shell.configure_2"));
    setup.set_connect_obs(t("shell.connect_obs"));
    setup.set_add_widget(t("widgets.add_widget"));
    setup.set_widgets_loading(t("sources.widgets_loading"));
    setup.set_no_widgets(t("widgets.no_widgets_yet"));
}

#[cfg(test)]
mod tests;
