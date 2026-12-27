//! Typed core errors. No interface text: a caller maps codes to text.

use serde_json::Value;
use std::fmt;

string_enum! {
    /// Stable machine-readable error codes used in events, command results and
    /// logs. A code names its subject first (`docs/CONTRACT.md`, Names).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum CoreErrorCode {
        /// The requested bind address was already in use.
        PortInUse = "port_in_use",
        /// The bind address was invalid.
        InvalidAddress = "invalid_address",
        /// A settings file operation failed.
        SettingsIo = "settings_io",
        /// The settings file did not contain valid JSON of the expected version.
        SettingsFormat = "settings_format",
        /// A setting key was unknown or the value had the wrong type.
        InvalidSetting = "invalid_setting",
        /// The Windows launch-at-login entry could not be read or changed.
        LaunchAtLoginIo = "launch_at_login_io",
        /// The source field is not a channel this adapter accepts
        /// (`docs/PLATFORMS.md`, Adapter contract).
        InputNotAChannel = "input_not_a_channel",
        /// The command needs an adapter that is not registered.
        AdapterMissing = "adapter_missing",
        /// A reply names a source that is not running.
        SourceMissing = "source_missing",
        /// The adapter's mode reads the channel of the signed-in account,
        /// and a saved source of that adapter and mode already exists.
        SourceExists = "source_exists",
        /// The source's adapter declares no `send` for the source's mode and
        /// engine.
        SendNotDeclared = "send_not_declared",
        /// A stream edit is empty, unsupported or unauthorized for this source.
        StreamEditRefused = "stream_edit_refused",
        /// The adapter does not offer the engine for the mode it was asked for
        /// (`docs/PLATFORMS.md`, Website transport, Engines).
        EngineNotDeclared = "engine_not_declared",
        /// The engine could not reach the chat.
        ConnectFailed = "connect_failed",
        /// The engine lost the chat after it was connected.
        ConnectionLost = "connection_lost",
        /// The mode needs a sign-in and none is stored.
        SessionMissing = "session_missing",
        /// The stored sign-in is no longer accepted.
        SessionExpired = "session_expired",
        /// No saved source is enabled for a new session.
        SessionNoSource = "session_no_source",
        ObsUnreachable = "obs_unreachable",
        ObsAuthFailed = "obs_auth_failed",
        ObsLoopbackUsed = "obs_loopback_used",
        AutoStartNoSource = "auto_start_no_source",
        AutoStartSourceFailed = "auto_start_source_failed",
        /// The chat answered with data the engine cannot read.
        ProtocolError = "protocol_error",
        /// The service answered with an HTTP status that is not a success.
        HttpStatus = "http_status",
        /// The service asked the client to slow down.
        RateLimited = "rate_limited",
        /// The platform's daily API quota is used up; the engine waits for
        /// the quota to reset.
        QuotaExceeded = "quota_exceeded",
        /// The channel has no live broadcast with a chat now.
        StreamNotLive = "stream_not_live",
        /// An active broadcast has no usable chat yet.
        ChatNotReady = "chat_not_ready",
        /// The source reads another channel than the one of the signed-in
        /// account (development builds only), so it cannot send.
        ChannelMismatch = "channel_mismatch",
        /// The platform ended the live chat of the broadcast.
        LiveChatEnded = "live_chat_ended",
        /// The adapter declares no sign-in for the mode.
        SigninNotDeclared = "signin_not_declared",
        /// The user cancelled the sign-in.
        SigninCancelled = "signin_cancelled",
        /// No answer came from the browser in time.
        SigninTimeout = "signin_timeout",
        /// A sign-in of the same mode and role waits for the browser.
        SigninPending = "signin_pending",
        /// The provider refused the sign-in.
        SigninRefused = "signin_refused",
        /// The browser that Website sign-in runs in could not be started.
        SigninBrowserMissing = "signin_browser_missing",
        /// The provider granted only part of the access the adapter asks for;
        /// the account is signed in with less.
        SigninPartial = "signin_partial",
        /// An API sign-in needs the client id of the user's app at the
        /// provider, and the vault holds none.
        ClientIdMissing = "client_id_missing",
        /// The adapter requires a client secret and none was supplied or saved.
        ClientSecretMissing = "client_secret_missing",
        /// The credential store could not read, write or decrypt an entry.
        CredentialIo = "credential_io",
        /// A URL was refused by the upstream guard.
        UpstreamBlocked = "upstream_blocked",
        /// The requested service was not running.
        NotRunning = "not_running",
        /// The service is already running.
        AlreadyRunning = "already_running",
        /// An overlay path was refused.
        PathRefused = "path_refused",
        /// A media id could not be found in the library.
        MediaMissing = "media_missing",
        /// The selected path did not resolve to a file.
        MediaInvalid = "media_invalid",
        /// The file extension is not supported by the media library.
        MediaUnsupported = "media_unsupported",
        /// The operation belongs to a later task.
        NotImplemented = "not_implemented",
        /// An internal operation failed.
        Internal = "internal",
    }
}

/// An error with a stable code and machine-readable data.
#[derive(Debug, Clone, PartialEq)]
pub struct CoreError {
    pub code: CoreErrorCode,
    pub data: Value,
}

impl CoreError {
    pub fn new(code: CoreErrorCode) -> Self {
        Self {
            code,
            data: Value::Null,
        }
    }

    pub fn with_data(code: CoreErrorCode, data: Value) -> Self {
        Self { code, data }
    }

    pub fn is_port_in_use(&self) -> bool {
        self.code == CoreErrorCode::PortInUse
    }
}

impl fmt::Display for CoreError {
    /// The log form is a code, not a message intended for the interface.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.code.as_str())?;
        if !self.data.is_null() {
            write!(f, " {}", self.data)?;
        }
        Ok(())
    }
}

impl std::error::Error for CoreError {}

impl From<std::io::Error> for CoreError {
    fn from(error: std::io::Error) -> Self {
        let code = if error.kind() == std::io::ErrorKind::AddrInUse {
            CoreErrorCode::PortInUse
        } else {
            CoreErrorCode::Internal
        };
        Self::with_data(
            code,
            serde_json::json!({ "os_error": error.raw_os_error() }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_in_use_is_typed() {
        let error = CoreError::new(CoreErrorCode::PortInUse);
        assert!(error.is_port_in_use());
        assert_eq!(error.to_string(), "port_in_use");
    }

    #[test]
    fn codes_are_snake_case_and_round_trip() {
        crate::names::check_names(CoreErrorCode::ALL, CoreErrorCode::as_str);
        let dotted = serde_json::json!("engine.not_declared");
        assert!(serde_json::from_value::<CoreErrorCode>(dotted).is_err());
    }
}
