//! Settings commands and a diagnostic view of normal core activity.

use crate::theme;
use gdv_core::settings::{setting_flag, setting_text};
use gdv_core::{CoreErrorCode, CoreHandle, ObsState, SessionState, SourceState};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

const LANGUAGE: &str = "app_language";
const THEME: &str = "app_theme";
const HIDE_BOTS: &str = "gdvhidebots";
const HIDE_COMMANDS: &str = "gdvhidecommands";
const BLOCKED_WORDS: &str = "gdvblockedwords";
const MUTED_USERS: &str = "gdvmutedusers";
const QUESTION_COLOR: &str = "gdvquestioncolor";
const LOG_LIMIT: usize = 200;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    #[default]
    English,
    Russian,
}

impl Language {
    pub fn from_saved(value: &Value) -> Self {
        match value.as_str() {
            Some("ru") => Self::Russian,
            _ => Self::English,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::Russian => "ru",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeChoice {
    pub fn from_saved(value: &Value) -> Self {
        match value.as_str() {
            Some("light") => Self::Light,
            Some("dark") => Self::Dark,
            _ => Self::System,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn is_dark(self, system_dark: bool) -> bool {
        theme::dark_theme(Some(self.code()), system_dark)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatFilters {
    pub hide_bots: bool,
    pub hide_commands: bool,
    /// Comma-separated case-insensitive substrings, as read by the core.
    pub blocked_words: String,
    /// Comma-separated case-insensitive author names, as read by the core.
    pub muted_users: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Preferences {
    pub language: Language,
    pub theme: ThemeChoice,
    pub chat_filters: ChatFilters,
    /// `#rrggbb` of the question highlight; empty for the accent.
    pub question_color: String,
}

impl Preferences {
    pub async fn load(core: &CoreHandle) -> Result<Self, CoreErrorCode> {
        let mut settings = Map::new();
        for key in [
            LANGUAGE,
            THEME,
            HIDE_BOTS,
            HIDE_COMMANDS,
            BLOCKED_WORDS,
            MUTED_USERS,
            QUESTION_COLOR,
        ] {
            settings.insert(
                key.into(),
                core.settings_get(key).await.map_err(|error| error.code)?,
            );
        }
        let settings = Value::Object(settings);
        Ok(Self {
            language: Language::from_saved(&settings[LANGUAGE]),
            theme: ThemeChoice::from_saved(&settings[THEME]),
            chat_filters: ChatFilters {
                hide_bots: setting_flag(&settings, HIDE_BOTS),
                hide_commands: setting_flag(&settings, HIDE_COMMANDS),
                blocked_words: setting_text(&settings, BLOCKED_WORDS),
                muted_users: setting_text(&settings, MUTED_USERS),
            },
            question_color: question_color(&setting_text(&settings, QUESTION_COLOR))
                .unwrap_or_default(),
        })
    }
}

pub enum Change {
    Language(Language),
    Theme(ThemeChoice),
    HideBots(bool),
    HideCommands(bool),
    BlockedWords(String),
    MutedUsers(String),
    /// `#rrggbb`, or empty for the accent. Other text is not saved.
    QuestionColor(String),
}

impl Change {
    /// Each action writes one setting. Nested legacy values keep their other fields.
    pub async fn save(self, core: &CoreHandle) -> Result<(), CoreErrorCode> {
        let (key, field, value) = match self {
            Self::Language(language) => (LANGUAGE, "", json!(language.code())),
            Self::Theme(theme) => (THEME, "", json!(theme.code())),
            Self::HideBots(enabled) => (HIDE_BOTS, "setting", json!(enabled)),
            Self::HideCommands(enabled) => (HIDE_COMMANDS, "setting", json!(enabled)),
            Self::BlockedWords(text) => (BLOCKED_WORDS, "textsetting", json!(text.trim())),
            Self::MutedUsers(text) => (MUTED_USERS, "textsetting", json!(text.trim())),
            Self::QuestionColor(text) => {
                let value = if text.trim().is_empty() {
                    String::new()
                } else {
                    question_color(&text).ok_or(CoreErrorCode::InvalidSetting)?
                };
                (QUESTION_COLOR, "", json!(value))
            }
        };
        let stored_key;
        let key = if !field.is_empty()
            && core
                .settings_get(key)
                .await
                .map_err(|error| error.code)?
                .is_object()
        {
            stored_key = format!("{key}.{field}");
            &stored_key
        } else {
            key
        };
        core.settings_set(key, value)
            .await
            .map_err(|error| error.code)
    }
}

/// The normalized `#rrggbb` form of a typed color, with or without `#`.
pub fn question_color(text: &str) -> Option<String> {
    let hex = text.trim().trim_start_matches('#');
    (hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| format!("#{}", hex.to_ascii_lowercase()))
}

pub async fn launch_at_login(core: &CoreHandle) -> Result<bool, CoreErrorCode> {
    core.launch_at_login_get().await.map_err(|error| error.code)
}

/// Returns the effective OS state. No profile setting mirrors the OS entry.
pub async fn set_launch_at_login(core: &CoreHandle, enabled: bool) -> Result<bool, CoreErrorCode> {
    core.launch_at_login_set(enabled)
        .await
        .map_err(|error| error.code)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostics {
    pub configured_sources: usize,
    pub connected_sources: usize,
    pub session: SessionState,
    pub relay_running: bool,
    pub overlay_running: bool,
    pub obs_configured: bool,
    pub obs_state: ObsState,
    pub obs_output_active: bool,
    pub obs_reason: Option<CoreErrorCode>,
}

impl Diagnostics {
    /// Current core status without account names, addresses, tokens or paths.
    pub async fn load(core: &CoreHandle) -> Result<Self, CoreErrorCode> {
        let (sources, session, relay, overlay, obs) = tokio::join!(
            core.sources(),
            core.session_state(),
            core.relay_status(),
            core.overlay_status(),
            core.obs_status()
        );
        let sources = sources.map_err(|error| error.code)?;
        let obs = obs.map_err(|error| error.code)?;
        Ok(Self {
            configured_sources: sources.len(),
            connected_sources: sources
                .iter()
                .filter(|source| source.state == SourceState::Connected)
                .count(),
            session: session.map_err(|error| error.code)?.state,
            relay_running: relay.map_err(|error| error.code)?.running,
            overlay_running: overlay.map_err(|error| error.code)?.running,
            obs_configured: obs.config.is_some(),
            obs_state: obs.state,
            obs_output_active: obs.state == ObsState::Armed && obs.output_active,
            obs_reason: obs.reason,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogLine {
    pub stamp: u64,
    pub level: LogLevel,
    pub code: Option<CoreErrorCode>,
}

/// The path for the same resolved profile passed to the core logger.
pub fn log_path(profile: &Path) -> PathBuf {
    profile.join("gdv-core.log")
}

/// A bounded view of the local log with no free-form text or error data.
pub async fn log_tail(core: &CoreHandle, limit: usize) -> Result<Vec<LogLine>, CoreErrorCode> {
    let entries = core
        .log_tail(limit.min(LOG_LIMIT))
        .await
        .map_err(|error| error.code)?;
    Ok(entries
        .into_iter()
        .filter_map(|entry| {
            let level = match entry.level.as_str() {
                "ERROR" => LogLevel::Error,
                "WARN" => LogLevel::Warn,
                "INFO" => LogLevel::Info,
                "DEBUG" => LogLevel::Debug,
                "TRACE" => LogLevel::Trace,
                _ => return None,
            };
            let code = entry.message.split_ascii_whitespace().find_map(|field| {
                let (name, value) = field.split_once('=')?;
                match name {
                    "code" | "reason" | "notice" => CoreErrorCode::from_name(value),
                    _ => None,
                }
            });
            Some(LogLine {
                stamp: entry.stamp,
                level,
                code,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gdv_core::{
        logging, CoreCommand, ObsConfig, ObsStatus, OverlayStatus, RelayStatus, SessionStatus,
        SettingsStore,
    };
    use std::{fs, path::PathBuf};
    use tokio::sync::broadcast;

    struct Profile(PathBuf);

    impl Drop for Profile {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn loaded_values_match_core_shapes_and_a_save_preserves_the_rest() {
        let profile = Profile(gdv_core::temp_profile("app-preferences"));
        let settings = SettingsStore::open(&profile.0).unwrap();
        settings.set("app_language", json!("ru")).unwrap();
        settings.set("app_theme", json!("old_value")).unwrap();
        settings
            .set(HIDE_BOTS, json!({"setting":true,"other":17}))
            .unwrap();
        settings.set(HIDE_COMMANDS, json!(true)).unwrap();
        settings
            .set(BLOCKED_WORDS, json!({"textparam1":" one, two ","other":23}))
            .unwrap();
        settings.set(MUTED_USERS, json!(" viewer ")).unwrap();
        let other = json!({"port":3003,"legacyEnabled":false});
        settings.set("localWebSocket", other.clone()).unwrap();
        let (events, _) = broadcast::channel(8);
        let (core, mut commands) = CoreHandle::new(events);
        let caller = async move {
            let prefs = Preferences::load(&core).await.unwrap();
            assert_eq!(prefs.language, Language::Russian);
            assert_eq!(prefs.theme, ThemeChoice::System);
            assert!(prefs.chat_filters.hide_bots && prefs.chat_filters.hide_commands);
            assert_eq!(prefs.chat_filters.blocked_words, "one, two");
            assert_eq!(prefs.chat_filters.muted_users, "viewer");
            Change::HideBots(false).save(&core).await.unwrap();
            Change::BlockedWords("new".into())
                .save(&core)
                .await
                .unwrap();
            Change::Language(Language::English)
                .save(&core)
                .await
                .unwrap();
            Change::Theme(ThemeChoice::Dark).save(&core).await.unwrap();
        };
        let service = async {
            while let Some(command) = commands.recv().await {
                match command {
                    CoreCommand::SettingsGet { key, reply } => {
                        reply.send(Ok(settings.get(&key))).unwrap();
                    }
                    CoreCommand::SettingsSet { key, value, reply } => {
                        reply.send(settings.set(&key, value)).unwrap();
                    }
                    _ => panic!("unexpected command"),
                }
            }
        };
        tokio::join!(caller, service);
        let reopened = SettingsStore::open(&profile.0).unwrap();
        assert_eq!(reopened.get(HIDE_BOTS), json!({"setting":false,"other":17}));
        assert_eq!(
            reopened.get(BLOCKED_WORDS),
            json!({"textsetting":"new","textparam1":" one, two ","other":23})
        );
        assert_eq!(reopened.get(MUTED_USERS), json!(" viewer "));
        assert_eq!(reopened.get(HIDE_COMMANDS), json!(true));
        assert_eq!(reopened.get("app_language"), json!("en"));
        assert_eq!(reopened.get("app_theme"), json!("dark"));
        assert_eq!(reopened.get("localWebSocket"), other);
    }

    #[test]
    fn supported_values_use_the_existing_locale_and_theme_defaults() {
        assert_eq!(Language::from_saved(&Value::Null), Language::English);
        for language in [Language::English, Language::Russian] {
            assert_eq!(
                crate::locale::Locale::new(language.code()).code(),
                language.code()
            );
        }
        assert!(ThemeChoice::System.is_dark(true));
        assert!(!ThemeChoice::Light.is_dark(true));
        assert!(ThemeChoice::Dark.is_dark(false));
    }

    #[tokio::test]
    async fn login_uses_core_and_log_returns_only_known_codes() {
        let (events, _) = broadcast::channel(8);
        let (core, mut commands) = CoreHandle::new(events);
        let profile = Profile(gdv_core::temp_profile("app-preferences-log"));
        fs::write(
            log_path(&profile.0),
            concat!(
                "10 ERROR code=port_in_use data=fixture-secret\n",
                "11 INFO code=fixture-secret\n",
                "12 fixture-secret fixture-secret\n",
            ),
        )
        .unwrap();
        let caller = async {
            assert!(!launch_at_login(&core).await.unwrap());
            assert!(set_launch_at_login(&core, true).await.unwrap());
            let rows = log_tail(&core, usize::MAX).await.unwrap();
            assert_eq!(rows.len(), 2);
            assert_eq!(
                rows[0],
                LogLine {
                    stamp: 10,
                    level: LogLevel::Error,
                    code: Some(CoreErrorCode::PortInUse),
                }
            );
            assert_eq!(
                rows[1],
                LogLine {
                    stamp: 11,
                    level: LogLevel::Info,
                    code: None
                }
            );
        };
        let service = async {
            let Some(CoreCommand::LaunchAtLoginGet { reply }) = commands.recv().await else {
                panic!("expected login read")
            };
            reply.send(Ok(false)).unwrap();
            let Some(CoreCommand::LaunchAtLoginSet { enabled, reply }) = commands.recv().await
            else {
                panic!("expected login write")
            };
            assert!(enabled);
            reply.send(Ok(true)).unwrap();
            let Some(CoreCommand::LogTail { limit, reply }) = commands.recv().await else {
                panic!("expected log tail")
            };
            assert_eq!(limit, LOG_LIMIT);
            reply.send(Ok(logging::tail(&profile.0, limit))).unwrap();
        };
        tokio::join!(caller, service);
    }

    #[tokio::test]
    async fn diagnostics_reads_the_services_and_ignores_stale_obs_output() {
        let (events, _) = broadcast::channel(8);
        let (core, mut commands) = CoreHandle::new(events);
        let caller = async move {
            let state = Diagnostics::load(&core).await.unwrap();
            assert!(state.relay_running && state.obs_configured);
            assert!(!state.overlay_running && !state.obs_output_active);
            assert_eq!(state.session, SessionState::Running);
            assert_eq!(state.obs_state, ObsState::Waiting);
            assert_eq!(state.obs_reason, Some(CoreErrorCode::ObsUnreachable));
        };
        let service = async {
            while let Some(command) = commands.recv().await {
                match command {
                    CoreCommand::Sources { reply } => reply.send(Ok(vec![])).unwrap(),
                    CoreCommand::SessionState { reply } => reply
                        .send(Ok(SessionStatus {
                            state: SessionState::Running,
                            ..Default::default()
                        }))
                        .unwrap(),
                    CoreCommand::RelayStatus { reply } => reply
                        .send(Ok(RelayStatus {
                            running: true,
                            host: "fixture".into(),
                            port: 3003,
                            clients: 1,
                            widgets: Vec::new(),
                        }))
                        .unwrap(),
                    CoreCommand::OverlayStatus { reply } => reply
                        .send(Ok(OverlayStatus {
                            running: false,
                            host: "fixture".into(),
                            port: 0,
                            has_token: true,
                        }))
                        .unwrap(),
                    CoreCommand::ObsStatus { reply } => reply
                        .send(Ok(ObsStatus {
                            config: Some(ObsConfig::default()),
                            state: ObsState::Waiting,
                            output_active: true,
                            reason: Some(CoreErrorCode::ObsUnreachable),
                            ..Default::default()
                        }))
                        .unwrap(),
                    _ => panic!("unexpected command"),
                }
            }
        };
        tokio::join!(caller, service);
    }
}
