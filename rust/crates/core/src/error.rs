//! Typed core errors. No interface text: a caller maps codes to text.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt;

/// Stable machine-readable error codes used in events and command results.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoreErrorCode {
    /// The requested bind address was already in use.
    PortInUse,
    /// The bind address was invalid.
    InvalidAddress,
    /// A settings file operation failed.
    SettingsIo,
    /// The settings file did not contain valid JSON of the expected version.
    SettingsFormat,
    /// A setting key was unknown or the value had the wrong type.
    InvalidSetting,
    /// The source field is not a channel this adapter accepts
    /// (`docs/PLATFORMS.md`, Adapter contract).
    InputNotAChannel,
    /// The command needs an adapter that is not registered.
    AdapterMissing,
    /// A reply names a source that is not running.
    SourceMissing,
    /// The source's adapter declares no `send` for the source's mode and
    /// engine.
    SendNotDeclared,
    /// The adapter does not offer the engine for the mode it was asked for
    /// (`docs/PLATFORMS.md`, Website transport, Engines).
    EngineNotDeclared,
    /// A URL was refused by the upstream guard.
    UpstreamBlocked,
    /// The requested service was not running.
    NotRunning,
    /// The service is already running.
    AlreadyRunning,
    /// An overlay path was refused.
    PathRefused,
    /// The operation belongs to a later task.
    NotImplemented,
    /// An internal operation failed.
    Internal,
}

impl CoreErrorCode {
    /// Stable code string for logs and wire payloads.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PortInUse => "port_in_use",
            Self::InvalidAddress => "invalid_address",
            Self::SettingsIo => "settings_io",
            Self::SettingsFormat => "settings_format",
            Self::InvalidSetting => "invalid_setting",
            Self::InputNotAChannel => "input.not_a_channel",
            Self::AdapterMissing => "adapter.missing",
            Self::SourceMissing => "source.missing",
            Self::SendNotDeclared => "send.not_declared",
            Self::EngineNotDeclared => "engine.not_declared",
            Self::UpstreamBlocked => "upstream_blocked",
            Self::NotRunning => "not_running",
            Self::AlreadyRunning => "already_running",
            Self::PathRefused => "path_refused",
            Self::NotImplemented => "not_implemented",
            Self::Internal => "internal",
        }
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
}
