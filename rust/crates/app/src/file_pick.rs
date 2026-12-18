//! The system Open dialog for one image file.

use std::path::PathBuf;

/// Ask for one JPEG or PNG file, owned by the window `owner`. `filter` names
/// the file type in the dialog. `None` when the user cancels.
#[cfg(windows)]
pub fn image(owner: isize, filter: &str) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };

    let filter: Vec<u16> = format!("{filter}\0*.jpg;*.jpeg;*.png\0\0")
        .encode_utf16()
        .collect();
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
pub fn image(_owner: isize, _filter: &str) -> Option<PathBuf> {
    None
}
