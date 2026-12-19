//! Settings pages for the app, chat filters and service diagnostics.

use crate::locale::Locale;
use crate::overlays::bindings::{hex, swatch};
use crate::preferences::{self, Change, Diagnostics, Language, LogLevel, Preferences, ThemeChoice};
use crate::{
    AppWindow, DiagnosticRow, PreferenceLogRow, PreferencePage, PreferencesStrings, PreferencesUi,
    Theme,
};
use gdv_core::{CoreHandle, ObsConfig, ObsStatus, SessionState};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn bind(window: &AppWindow, core: CoreHandle, locale: Arc<Locale>) {
    let strings = window.global::<PreferencesStrings>();
    let t = |key| SharedString::from(locale.t(key));
    strings.set_general(t("id.topic.general"));
    strings.set_chat_filters(t("prefs.chat_filters"));
    strings.set_diagnostics(t("id.topic.diagnostics"));
    strings.set_theme(t("settings.app_theme"));
    strings.set_system(t("prefs.system"));
    strings.set_light(t("prefs.light"));
    strings.set_dark(t("prefs.dark"));
    strings.set_language(t("settings.general.interface_language"));
    strings.set_launch_at_login(t("settings.launch_at_sign_in"));
    strings.set_hide_bots(t("panels.hide_bots"));
    strings.set_hide_commands(t("id.setting.hide_commands"));
    strings.set_blocked_words(t("settings.blocked_words_or_phrases"));
    strings.set_muted_users(t("id.setting.muted_users"));
    strings.set_question_highlight(t("prefs.question_highlight"));
    strings.set_reset_color(t("prefs.reset_color"));
    strings.set_comma_separated(t("prefs.comma_separated"));
    strings.set_chat_help(t("settings.help.chat_filters"));
    strings.set_refresh(t("prefs.refresh"));
    strings.set_log(t("prefs.log"));
    strings.set_log_empty(t("prefs.log_empty"));
    strings.set_age(t("prefs.log_age"));
    strings.set_level(t("prefs.log_level"));
    strings.set_code(t("prefs.log_code"));

    let ui = window.global::<PreferencesUi>();
    let search_locale = Arc::clone(&locale);
    ui.on_matches_topic(move |query, page| {
        let keys: &[&str] = match page {
            PreferencePage::General => &[
                "id.topic.general",
                "settings.app_theme",
                "settings.general.interface_language",
                "settings.launch_at_sign_in",
            ],
            PreferencePage::ChatFilters => &[
                "prefs.chat_filters",
                "panels.hide_bots",
                "id.setting.hide_commands",
                "settings.blocked_words_or_phrases",
                "id.setting.muted_users",
            ],
            PreferencePage::Diagnostics => &["id.topic.diagnostics", "prefs.log"],
            PreferencePage::None => return false,
        };
        let query = query.trim().to_lowercase();
        keys.iter()
            .any(|key| search_locale.t(key).to_lowercase().contains(&query))
    });

    let weak = window.as_weak();
    let diagnostics = {
        let weak = weak.clone();
        let core = core.clone();
        let locale = Arc::clone(&locale);
        move || refresh_diagnostics(weak.clone(), core.clone(), Arc::clone(&locale))
    };
    ui.on_refresh_diagnostics(diagnostics);
    let dispatch = move |action| {
        run(weak.clone(), core.clone(), Arc::clone(&locale), action);
    };
    let load = dispatch.clone();
    ui.on_load(move || load(Action::Load));
    let theme = dispatch.clone();
    ui.on_choose_theme(move |index| {
        let choice = match index {
            0 => ThemeChoice::System,
            1 => ThemeChoice::Light,
            2 => ThemeChoice::Dark,
            _ => return,
        };
        theme(Action::Save(Change::Theme(choice)));
    });
    let language = dispatch.clone();
    ui.on_choose_language(move |index| {
        let choice = match index {
            0 => Language::English,
            1 => Language::Russian,
            _ => return,
        };
        language(Action::Save(Change::Language(choice)));
    });
    let startup = dispatch.clone();
    ui.on_set_launch_at_login(move |enabled| startup(Action::Startup(enabled)));
    let hide_bots = dispatch.clone();
    ui.on_set_hide_bots(move |enabled| hide_bots(Action::Save(Change::HideBots(enabled))));
    let hide_commands = dispatch.clone();
    ui.on_set_hide_commands(move |enabled| {
        hide_commands(Action::Save(Change::HideCommands(enabled)))
    });
    let words = dispatch.clone();
    ui.on_set_blocked_words(move |value| {
        words(Action::Save(Change::BlockedWords(value.to_string())))
    });
    let muted = dispatch.clone();
    ui.on_set_muted_users(move |value| muted(Action::Save(Change::MutedUsers(value.to_string()))));
    let picked = dispatch.clone();
    ui.on_pick_question_color(move |color| picked(Action::Save(Change::QuestionColor(hex(color)))));
    let typed = dispatch.clone();
    ui.on_set_question_color(move |value| {
        typed(Action::Save(Change::QuestionColor(value.to_string())))
    });
    // Stream reads the question highlight before Settings opens.
    dispatch(Action::Load);
}

enum Action {
    Load,
    Save(Change),
    Startup(bool),
}

fn run(weak: slint::Weak<AppWindow>, core: CoreHandle, locale: Arc<Locale>, action: Action) {
    let Some(window) = weak.upgrade() else { return };
    let ui = window.global::<PreferencesUi>();
    if ui.get_busy() {
        return;
    }
    ui.set_busy(true);
    ui.set_notice(SharedString::default());
    let _ = slint::spawn_local(async move {
        let action_error = match action {
            Action::Load => None,
            Action::Save(change) => change.save(&core).await.err().map(|_| "prefs.save_failed"),
            Action::Startup(enabled) => preferences::set_launch_at_login(&core, enabled)
                .await
                .err()
                .map(|_| "prefs.login_save_failed"),
        };
        let (snapshot, login) = tokio::join!(
            Preferences::load(&core),
            preferences::launch_at_login(&core)
        );
        let Some(window) = weak.upgrade() else { return };
        let ui = window.global::<PreferencesUi>();
        match snapshot {
            Ok(snapshot) => {
                ui.set_language_index(i32::from(snapshot.language == Language::Russian));
                ui.set_language_notice(if snapshot.language.code() == locale.code() {
                    SharedString::default()
                } else {
                    locale.t("prefs.language_restart").into()
                });
                ui.set_theme_index(match snapshot.theme {
                    ThemeChoice::System => 0,
                    ThemeChoice::Light => 1,
                    ThemeChoice::Dark => 2,
                });
                window
                    .global::<Theme>()
                    .set_dark(snapshot.theme.is_dark(crate::theme::system_dark()));
                ui.set_hide_bots(snapshot.chat_filters.hide_bots);
                ui.set_hide_commands(snapshot.chat_filters.hide_commands);
                ui.set_blocked_words(snapshot.chat_filters.blocked_words.into());
                ui.set_muted_users(snapshot.chat_filters.muted_users.into());
                ui.set_question_custom(!snapshot.question_color.is_empty());
                ui.set_question_color(swatch(&snapshot.question_color));
                ui.set_question_hex(snapshot.question_color.into());
                ui.set_loaded(true);
                if login.is_err() {
                    ui.set_notice(locale.t("prefs.login_unavailable").into());
                }
            }
            Err(_) => {
                ui.set_loaded(false);
                ui.set_notice(locale.t("prefs.load_failed").into());
            }
        }
        ui.set_login_loaded(login.is_ok());
        if let Ok(enabled) = login {
            ui.set_launch_at_login(enabled);
        }
        if let Some(key) = action_error {
            ui.set_notice(locale.t(key).into());
        }
        ui.set_busy(false);
    });
}

fn refresh_diagnostics(weak: slint::Weak<AppWindow>, core: CoreHandle, locale: Arc<Locale>) {
    let Some(window) = weak.upgrade() else { return };
    let ui = window.global::<PreferencesUi>();
    if ui.get_diagnostics_busy() {
        return;
    }
    ui.set_diagnostics_busy(true);
    let _ = slint::spawn_local(async move {
        let (diagnostics, log) =
            tokio::join!(Diagnostics::load(&core), preferences::log_tail(&core, 50));
        let Some(window) = weak.upgrade() else { return };
        let ui = window.global::<PreferencesUi>();
        ui.set_diagnostics_busy(false);
        match diagnostics {
            Ok(status) => {
                ui.set_diagnostics_error(SharedString::default());
                ui.set_diagnostic_rows(model(diagnostic_rows(status, &locale)));
            }
            Err(_) => {
                ui.set_diagnostics_error(locale.t("prefs.diagnostics_unavailable").into());
                ui.set_diagnostic_rows(ModelRc::default());
            }
        }
        match log {
            Ok(entries) => {
                ui.set_log_error(SharedString::default());
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs();
                let rows = entries
                    .into_iter()
                    .rev()
                    .map(|entry| PreferenceLogRow {
                        age: age(now.saturating_sub(entry.stamp), &locale).into(),
                        level: match entry.level {
                            LogLevel::Error => "ERROR",
                            LogLevel::Warn => "WARN",
                            LogLevel::Info => "INFO",
                            LogLevel::Debug => "DEBUG",
                            LogLevel::Trace => "TRACE",
                        }
                        .into(),
                        code: entry.code.map(|code| code.as_str()).unwrap_or("—").into(),
                    })
                    .collect();
                ui.set_log_rows(model(rows));
            }
            Err(_) => {
                ui.set_log_error(locale.t("prefs.log_unavailable").into());
                ui.set_log_rows(ModelRc::default());
            }
        }
    });
}

fn diagnostic_rows(status: Diagnostics, locale: &Locale) -> Vec<DiagnosticRow> {
    let row = |label, status: String, active| DiagnosticRow {
        label: locale.t(label).into(),
        status: status.into(),
        active,
    };
    let running = |active| {
        locale.t(if active {
            "ports.running"
        } else {
            "prefs.stopped"
        })
    };
    let (obs_label, obs_connected) = crate::obs::status_view(&ObsStatus {
        config: status.obs_configured.then(ObsConfig::default),
        state: status.obs_state,
        output_active: status.obs_output_active,
        reason: status.obs_reason,
        ..Default::default()
    });
    let session_running = status.session == SessionState::Running;
    vec![
        row(
            "prefs.connected_sources",
            format!(
                "{} / {}",
                status.connected_sources, status.configured_sources
            ),
            status.connected_sources > 0,
        ),
        row("prefs.session", running(session_running), session_running),
        row(
            "ports.relay",
            running(status.relay_running),
            status.relay_running,
        ),
        row(
            "ports.overlay",
            running(status.overlay_running),
            status.overlay_running,
        ),
        row("shell.obs", locale.t(obs_label), obs_connected),
    ]
}

fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from(rows)))
}

fn age(seconds: u64, locale: &Locale) -> String {
    let (value, unit) = if seconds >= 86_400 {
        (seconds / 86_400, "prefs.age_days")
    } else if seconds >= 3_600 {
        (seconds / 3_600, "prefs.age_hours")
    } else if seconds >= 60 {
        (seconds / 60, "prefs.age_minutes")
    } else {
        (seconds, "prefs.age_seconds")
    };
    format!("{value} {}", locale.t(unit))
}
