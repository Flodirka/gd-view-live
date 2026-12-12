//! Windows services used by the desktop app.

use crate::{CoreError, CoreErrorCode};

pub const AUTOSTART_ARG: &str = "--gdv-autostart";

pub(crate) fn launch_at_login_get() -> Result<bool, CoreError> {
    #[cfg(windows)]
    {
        let exe = std::env::current_exe().map_err(login::io_error)?;
        // A path too long for a Run value cannot be the stored entry.
        let Ok(expected) = login::command(&exe) else {
            return Ok(false);
        };
        login::get(login::RUN_KEY, login::ENTRY, &expected)
    }
    #[cfg(not(windows))]
    Err(CoreError::new(CoreErrorCode::NotImplemented))
}

pub(crate) fn launch_at_login_set(enabled: bool) -> Result<bool, CoreError> {
    #[cfg(windows)]
    {
        let command = if enabled {
            let exe = std::env::current_exe().map_err(login::io_error)?;
            Some(login::command(&exe)?)
        } else {
            None
        };
        login::set(login::RUN_KEY, login::ENTRY, command.as_deref())?;
        launch_at_login_get()
    }
    #[cfg(not(windows))]
    {
        let _ = enabled;
        Err(CoreError::new(CoreErrorCode::NotImplemented))
    }
}

#[cfg(windows)]
mod login {
    use super::*;
    use std::{ffi::OsStr, os::windows::ffi::OsStrExt, path::Path, ptr};
    use windows_sys::Win32::Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS, WIN32_ERROR,
    };
    use windows_sys::Win32::System::Registry::{
        RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ,
    };

    pub(super) const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    pub(super) const ENTRY: &str = "GD View Live";

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    pub(super) fn command(exe: &Path) -> Result<Vec<u16>, CoreError> {
        let command = ['"' as u16]
            .into_iter()
            .chain(exe.as_os_str().encode_wide())
            .chain(OsStr::new(&format!("\" {AUTOSTART_ARG}")).encode_wide())
            .chain([0])
            .collect::<Vec<_>>();
        // Windows only runs Run values up to MAX_PATH characters.
        if command.len() > 260 {
            return Err(CoreError::with_data(
                CoreErrorCode::LaunchAtLoginIo,
                serde_json::json!({ "reason": "command_too_long" }),
            ));
        }
        Ok(command)
    }

    pub(super) fn io_error(error: std::io::Error) -> CoreError {
        CoreError::with_data(
            CoreErrorCode::LaunchAtLoginIo,
            serde_json::json!({ "os_error": error.raw_os_error() }),
        )
    }

    fn status_error(status: WIN32_ERROR) -> CoreError {
        io_error(std::io::Error::from_raw_os_error(status as i32))
    }

    /// On only when the stored command is this app's command: a value left
    /// by a moved or another copy of the app reads as off.
    pub(super) fn get(key: &str, name: &str, expected: &[u16]) -> Result<bool, CoreError> {
        let key = wide(key);
        let name = wide(name);
        // One extra unit tells a longer stored value from an equal one.
        let mut stored = vec![0u16; expected.len() + 1];
        let mut bytes = std::mem::size_of_val(stored.as_slice()) as u32;
        // SAFETY: Both strings are null-terminated, and `bytes` is the buffer size.
        match unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                ptr::null_mut(),
                stored.as_mut_ptr().cast(),
                &mut bytes,
            )
        } {
            ERROR_FILE_NOT_FOUND | ERROR_MORE_DATA => Ok(false),
            ERROR_SUCCESS => Ok(stored[..bytes as usize / 2] == *expected),
            status => Err(status_error(status)),
        }
    }

    pub(super) fn set(key: &str, name: &str, command: Option<&[u16]>) -> Result<(), CoreError> {
        let key = wide(key);
        let name = wide(name);
        // SAFETY: Both strings are null-terminated. Set copies the command buffer.
        let status = unsafe {
            if let Some(command) = command {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    name.as_ptr(),
                    REG_SZ,
                    command.as_ptr().cast(),
                    std::mem::size_of_val(command) as u32,
                )
            } else {
                RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr())
            }
        };
        if status == ERROR_SUCCESS || (command.is_none() && status == ERROR_FILE_NOT_FOUND) {
            Ok(())
        } else {
            Err(status_error(status))
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn login_command_quotes_the_app_path_and_has_only_the_login_flag() {
            let command =
                command(Path::new(r"C:\Program Files\GD View Live\gdv-live.exe")).unwrap();
            assert_eq!(command.last(), Some(&0));
            assert_eq!(
                String::from_utf16(&command[..command.len() - 1]).unwrap(),
                r#""C:\Program Files\GD View Live\gdv-live.exe" --gdv-autostart"#
            );
        }
    }
}
