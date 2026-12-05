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
        /// The source field is not a channel this adapter accepts
        /// (`docs/PLATFORMS.md`, Adapter contract).
        InputNotAChannel = "input_not_a_channel",
        /// The command needs an adapter that is not registered.
        AdapterMissing = "adapter_missing",
        /// A reply names a source that is not running.
        SourceMissing = "source_missing",
        /// The source's adapter declares no `send` for the source's mode and
        /// engine.
        SendNotDeclared = "send_not_declared",
        /// The adapter does not offer the engine for the mode it was asked for
        /// (`docs/PLATFORMS.md`, Website transport, Engines).
        EngineNotDeclared = "engine_not_declared",
        /// A URL was refused by the upstream guard.
        UpstreamBlocked = "upstream_blocked",
        /// The requested service was not running.
        NotRunning = "not_running",
        /// The service is already running.
        AlreadyRunning = "already_running",
        /// An overlay path was refused.
        PathRefused = "path_refused",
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
        for &code in CoreErrorCode::ALL {
            assert!(
                crate::names::is_snake_case(code.as_str()),
                "{}",
                code.as_str()
            );
            let wire = serde_json::to_value(code).unwrap();
            assert_eq!(wire, serde_json::json!(code.as_str()));
            assert_eq!(serde_json::from_value::<CoreErrorCode>(wire).unwrap(), code);
        }
        assert!(
            serde_json::from_value::<CoreErrorCode>(serde_json::json!("engine.not_declared"))
                .is_err()
        );
    }
}
