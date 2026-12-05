//! The window theme: the saved choice (`app_theme`), else the Windows theme.

/// True for the dark theme. A saved `light` or `dark` wins; with no saved
/// choice the window follows the system.
pub fn dark_theme(saved: Option<&str>, system_dark: bool) -> bool {
    match saved {
        Some("light") => false,
        Some("dark") => true,
        _ => system_dark,
    }
}

/// True when Windows asks apps for the dark theme: the `AppsUseLightTheme`
/// value of the user's personalization key is 0. Without the value Windows
/// shows apps light.
#[cfg(windows)]
pub fn system_dark() -> bool {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let wide = |text: &str| text.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let value = wide("AppsUseLightTheme");
    let mut data: u32 = 1;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: both names are NUL-terminated UTF-16 that live for the call;
    // `data` and `size` point to a u32 the call fills.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut data as *mut u32).cast(),
            &mut size,
        )
    };
    status == 0 && data == 0
}

#[cfg(not(windows))]
pub fn system_dark() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_choice_wins_else_the_system_theme() {
        assert!(dark_theme(None, true), "no setting, system dark");
        assert!(!dark_theme(None, false), "no setting, system light");
        assert!(!dark_theme(Some("light"), true), "saved light");
        assert!(dark_theme(Some("dark"), false), "saved dark");
    }
}
