//! The token vault: one DPAPI-encrypted JSON record per namespace, in one
//! folder of the profile. A write goes to a temp file and is renamed into
//! place, so a failed write leaves the old record.

use super::dpapi;
use crate::error::{CoreError, CoreErrorCode};
use crate::settings::write_atomic_bytes;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const EXTENSION: &str = "bin";

pub struct Vault {
    folder: PathBuf,
    /// One writer at a time, so read-modify-write of a record holds.
    lock: Mutex<()>,
}

fn credential_io() -> CoreError {
    CoreError::new(CoreErrorCode::CredentialIo)
}

/// A namespace is lowercase ASCII letters, digits, `_`, `-` and `.`.
fn checked(namespace: &str) -> Result<&str, CoreError> {
    let valid = !namespace.is_empty()
        && namespace.len() <= 128
        && !namespace.starts_with('.')
        && namespace
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-' | '.'));
    if valid {
        Ok(namespace)
    } else {
        Err(CoreError::with_data(
            CoreErrorCode::CredentialIo,
            serde_json::json!({ "namespace": "invalid" }),
        ))
    }
}

impl Vault {
    pub fn open(folder: &Path) -> Self {
        Self {
            folder: folder.to_path_buf(),
            lock: Mutex::new(()),
        }
    }

    fn path(&self, namespace: &str) -> PathBuf {
        self.folder.join(format!("{namespace}.{EXTENSION}"))
    }

    pub fn put(&self, namespace: &str, value: &Value) -> Result<(), CoreError> {
        let namespace = checked(namespace)?;
        let plain = serde_json::to_vec(value).map_err(|_| credential_io())?;
        let sealed = dpapi::protect(&plain, namespace.as_bytes())?;
        let _guard = self.lock.lock().map_err(|_| credential_io())?;
        std::fs::create_dir_all(&self.folder).map_err(|_| credential_io())?;
        write_atomic_bytes(&self.path(namespace), &sealed, &self.folder)
            .map_err(|_| credential_io())
    }

    pub fn get(&self, namespace: &str) -> Result<Option<Value>, CoreError> {
        let namespace = checked(namespace)?;
        let _guard = self.lock.lock().map_err(|_| credential_io())?;
        let sealed = match std::fs::read(self.path(namespace)) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(credential_io()),
        };
        let plain = dpapi::unprotect(&sealed, namespace.as_bytes())?;
        serde_json::from_slice(&plain)
            .map(Some)
            .map_err(|_| credential_io())
    }

    /// Delete a record. True when one was there.
    pub fn remove(&self, namespace: &str) -> Result<bool, CoreError> {
        let namespace = checked(namespace)?;
        let _guard = self.lock.lock().map_err(|_| credential_io())?;
        match std::fs::remove_file(self.path(namespace)) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(_) => Err(credential_io()),
        }
    }

    /// Every stored namespace, sorted.
    pub fn namespaces(&self) -> Result<Vec<String>, CoreError> {
        let entries = match std::fs::read_dir(&self.folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => return Err(credential_io()),
        };
        let mut names: Vec<String> = entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let path = entry.path();
                (path.extension()? == EXTENSION)
                    .then(|| path.file_stem()?.to_str().map(str::to_string))
                    .flatten()
            })
            .filter(|name| checked(name).is_ok())
            .collect();
        names.sort();
        Ok(names)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_namespace_cannot_leave_the_folder() {
        for bad in ["", "../x", "a/b", "A", ".hidden", "a\\b"] {
            assert!(checked(bad).is_err(), "{bad}");
        }
        assert!(checked("api.test-1_x").is_ok());
    }
}
