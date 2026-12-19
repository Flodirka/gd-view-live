//! The system Open dialog for one image file.

use std::path::PathBuf;

/// The JPEG and PNG files a stream thumbnail takes.
pub const THUMBNAIL: &str = "*.jpg;*.jpeg;*.png";
/// The image files the media library takes.
pub const MEDIA_IMAGE: &str = "*.png;*.jpg;*.jpeg;*.gif;*.webp;*.avif;*.svg";

/// Ask for one image file matching `patterns`, owned by the window `owner`.
/// `filter` names the file type in the dialog. `None` when the user cancels.
#[cfg(windows)]
pub fn image(owner: isize, filter: &str, patterns: &str) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };

    let filter: Vec<u16> = format!("{filter}\0{patterns}\0\0").encode_utf16().collect();
    let mut file = vec![0u16; 4096];
    // SAFETY: a zeroed OPENFILENAMEW is the documented starting state; every
    // pointer it gets outlives the call.
    let mut dialog: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    dialog.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    dialog.hwndOwner = owner as _;
    dialog.lpstrFilter = filter.as_ptr();
    dialog.lpstrFile = file.as_mut_ptr();
    dialog.nMaxFile = file.len() as u32;
    dialog.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    // SAFETY: `dialog` is initialized above and its buffers are alive.
    if unsafe { GetOpenFileNameW(&mut dialog) } == 0 {
        return None;
    }
    let end = file.iter().position(|c| *c == 0).unwrap_or(file.len());
    Some(std::ffi::OsString::from_wide(&file[..end]).into())
}

#[cfg(not(windows))]
pub fn image(_owner: isize, _filter: &str, _patterns: &str) -> Option<PathBuf> {
    None
}

/// The native handle of the window, for dialogs it owns; 0 when unknown.
pub fn owner(window: &crate::AppWindow) -> isize {
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use slint::winit_030::WinitWindowAccessor;
    use slint::ComponentHandle;
    window
        .window()
        .with_winit_window(|w| match w.window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(handle)) => handle.hwnd.get(),
            _ => 0,
        })
        .unwrap_or(0)
}
