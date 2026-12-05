//! DPAPI: data encrypted with the key of the signed-in Windows user, so no
//! other user and no other machine can read it. The entropy binds a record
//! to its namespace: a record copied to another name does not decrypt.

use crate::error::{CoreError, CoreErrorCode};

fn credential_io() -> CoreError {
    CoreError::new(CoreErrorCode::CredentialIo)
}

#[cfg(windows)]
mod imp {
    use super::credential_io;
    use crate::error::CoreError;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    fn blob(bytes: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB {
            cbData: bytes.len() as u32,
            pbData: bytes.as_ptr() as *mut u8,
        }
    }

    /// Copy the output blob and free it with `LocalFree`, as DPAPI requires.
    fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        // SAFETY: on success DPAPI sets `pbData` to `cbData` bytes it
        // allocated with LocalAlloc; they are copied once and freed once.
        unsafe {
            let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            LocalFree(out.pbData.cast());
            bytes
        }
    }

    pub fn protect(data: &[u8], entropy: &[u8]) -> Result<Vec<u8>, CoreError> {
        let input = blob(data);
        let entropy = blob(entropy);
        let mut out = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };
        // SAFETY: the input blobs point at live slices for the whole call;
        // `out` is written by the call and freed in `take`.
        let ok = unsafe {
            CryptProtectData(
                &input,
                std::ptr::null(),
                &entropy,
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(credential_io());
        }
        Ok(take(out))
    }

    pub fn unprotect(data: &[u8], entropy: &[u8]) -> Result<Vec<u8>, CoreError> {
        let input = blob(data);
        let entropy = blob(entropy);
        let mut out = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };
        // SAFETY: as in `protect`.
        let ok = unsafe {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                &entropy,
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(credential_io());
        }
        Ok(take(out))
    }
}

#[cfg(windows)]
pub use imp::{protect, unprotect};

/// The app runs on Windows only; elsewhere the vault refuses every record.
#[cfg(not(windows))]
pub fn protect(_data: &[u8], _entropy: &[u8]) -> Result<Vec<u8>, CoreError> {
    Err(credential_io())
}

#[cfg(not(windows))]
pub fn unprotect(_data: &[u8], _entropy: &[u8]) -> Result<Vec<u8>, CoreError> {
    Err(credential_io())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn a_record_decrypts_only_with_its_entropy() {
        let sealed = protect(b"secret-value", b"api.test").unwrap();
        assert!(!sealed.windows(12).any(|w| w == b"secret-value"));
        assert_eq!(unprotect(&sealed, b"api.test").unwrap(), b"secret-value");
        assert_eq!(
            unprotect(&sealed, b"website.test").unwrap_err().code,
            CoreErrorCode::CredentialIo
        );
    }
}
