//! Win32 ownership and activation for the app window.

use std::ffi::c_void;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr;
use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_ALREADY_EXISTS, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::{
    GetLengthSid, GetTokenInformation, TokenUser, SECURITY_MAX_SID_SIZE, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, GetCurrentProcess, OpenProcessToken, RegisterWaitForSingleObject,
    SetEvent, UnregisterWaitEx, INFINITE, WT_EXECUTEDEFAULT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};

pub struct Instance {
    _lock: OwnedHandle,
    event: OwnedHandle,
}

struct Callback(Box<dyn Fn() + Send + Sync>);

pub struct Activation<'a> {
    _instance: &'a Instance,
    wait: HANDLE,
    _callback: Box<Callback>,
}

impl Instance {
    /// One instance per profile of one account. Do this before the core or
    /// the profile opens. A secondary launch posts an activation and returns
    /// without opening either.
    pub fn acquire(profile: &Path) -> io::Result<Option<Self>> {
        let sid = account_sid()?;
        let profile = profile_key(profile)?;
        acquire_named(&format!("Global\\GD View Live.{sid}.{profile:016x}"))
    }

    pub fn on_activate(
        &self,
        callback: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Activation<'_>> {
        let callback = Box::new(Callback(Box::new(callback)));
        let context = ptr::from_ref(callback.as_ref()).cast();
        let mut wait = ptr::null_mut();
        // SAFETY: Activation owns the callback and borrows the event until it
        // cancels the wait and any outstanding callbacks.
        if unsafe {
            RegisterWaitForSingleObject(
                &mut wait,
                self.event.as_raw_handle(),
                Some(activated),
                context,
                INFINITE,
                WT_EXECUTEDEFAULT,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Activation {
            _instance: self,
            wait,
            _callback: callback,
        })
    }
}

unsafe extern "system" fn activated(context: *mut c_void, _: bool) {
    // SAFETY: The registered callback lives until the outstanding waits end.
    let callback = unsafe { &*context.cast::<Callback>() };
    (callback.0)();
}

impl Drop for Activation<'_> {
    fn drop(&mut self) {
        // SAFETY: This is outside the callback. Unregister synchronously
        // before dropping its context or allowing the event handle to close.
        if unsafe { UnregisterWaitEx(self.wait, INVALID_HANDLE_VALUE) } == 0 {
            std::process::abort();
        }
    }
}

fn acquire_named(name: &str) -> io::Result<Option<Instance>> {
    let event_name: Vec<u16> = format!("{name}.Show").encode_utf16().chain([0]).collect();
    let lock_name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    // SAFETY: The names are terminated and the handles are owned on success.
    let event = owned(unsafe { CreateEventW(ptr::null(), 0, 0, event_name.as_ptr()) })?;
    let lock = unsafe { CreateMutexW(ptr::null(), 0, lock_name.as_ptr()) };
    let already_running = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let lock = owned(lock)?;
    if already_running {
        // The primary may take the foreground: this launch holds it now.
        // Without this, Windows only flashes the taskbar button.
        unsafe { AllowSetForegroundWindow(ASFW_ANY) };
        // The auto-reset event keeps the signal if the primary is still starting.
        if unsafe { SetEvent(event.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        return Ok(None);
    }
    Ok(Some(Instance { _lock: lock, event }))
}

/// FNV-1a of the canonical, lower-case profile path: stable across builds,
/// so every version of the app finds the same lock for one profile.
fn profile_key(profile: &Path) -> io::Result<u64> {
    // The folder must exist to canonicalize, and the core creates it anyway.
    std::fs::create_dir_all(profile)?;
    let path = std::fs::canonicalize(profile)?;
    Ok(path
        .to_string_lossy()
        .to_lowercase()
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        }))
}

fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() {
        Err(io::Error::last_os_error())
    } else {
        // SAFETY: A successful Win32 call returned a new, owned handle.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }
}

fn account_sid() -> io::Result<String> {
    #[repr(C)]
    struct Account {
        user: TOKEN_USER,
        sid_storage: [u8; SECURITY_MAX_SID_SIZE as usize],
    }

    let mut handle = ptr::null_mut();
    // SAFETY: GetCurrentProcess returns a pseudohandle. OpenProcessToken
    // stores a separate owned handle through the output pointer on success.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut handle) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let account_handle = owned(handle)?;
    let mut data = Account {
        user: TOKEN_USER::default(),
        sid_storage: [0; SECURITY_MAX_SID_SIZE as usize],
    };
    let mut size = 0;
    // SAFETY: The aligned output holds TOKEN_USER and the maximum SID size.
    if unsafe {
        GetTokenInformation(
            account_handle.as_raw_handle(),
            TokenUser,
            ptr::from_mut(&mut data).cast(),
            std::mem::size_of::<Account>() as u32,
            &mut size,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: The successful query supplies a valid SID in data for this read.
    let sid = unsafe {
        let sid = data.user.User.Sid;
        std::slice::from_raw_parts(sid.cast::<u8>(), GetLengthSid(sid) as usize)
    };
    Ok(sid.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secondary_launch_activates_the_primary_even_before_it_starts_waiting() {
        let name = format!("Local\\GD View Live test.{}", std::process::id());
        let first = acquire_named(&name).unwrap().unwrap();
        assert!(acquire_named(&name).unwrap().is_none());
        let (send, receive) = std::sync::mpsc::channel();
        let activation = first
            .on_activate(move || {
                let _ = send.send(());
            })
            .unwrap();
        let timeout = std::time::Duration::from_secs(2);
        receive.recv_timeout(timeout).unwrap();
        assert!(acquire_named(&name).unwrap().is_none());
        receive.recv_timeout(timeout).unwrap();
        drop(activation);
        drop(first);
        assert!(acquire_named(&name).unwrap().is_some());
    }

    #[test]
    fn the_profile_key_follows_the_folder_not_its_spelling() {
        let root = std::env::temp_dir().join(format!("gdv-instance-{}", std::process::id()));
        let one = root.join("One");
        let key = profile_key(&one).unwrap();
        assert_eq!(profile_key(&root.join("one")).unwrap(), key);
        assert_eq!(profile_key(&one.join("..").join("One")).unwrap(), key);
        assert_ne!(profile_key(&root.join("Two")).unwrap(), key);
        let _ = std::fs::remove_dir_all(&root);
    }
}
