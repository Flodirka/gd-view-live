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
    /// Held across every file operation of the folder: one read, write or
    /// delete at a time, and across the read, change and write of
    /// [`Vault::update`], so two changes of one record never lose each other.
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
        let _guard = self.lock.lock().map_err(|_| credential_io())?;
        self.write_record(namespace, value)
    }

    pub fn get(&self, namespace: &str) -> Result<Option<Value>, CoreError> {
        let namespace = checked(namespace)?;
        let _guard = self.lock.lock().map_err(|_| credential_io())?;
        self.read_record(namespace)
    }

    /// Read a record, change it and write it back with the lock held from the
    /// read to the write. `change` gets the stored value, or `None`, and
    /// returns the value to store; an error from it writes nothing.
    pub fn update(
        &self,
        namespace: &str,
        change: impl FnOnce(Option<Value>) -> Result<Value, CoreError>,
    ) -> Result<(), CoreError> {
        let namespace = checked(namespace)?;
        let _guard = self.lock.lock().map_err(|_| credential_io())?;
        let changed = change(self.read_record(namespace)?)?;
        self.write_record(namespace, &changed)
    }

    /// Call with the lock held.
    fn read_record(&self, namespace: &str) -> Result<Option<Value>, CoreError> {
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

    /// Call with the lock held.
    fn write_record(&self, namespace: &str, value: &Value) -> Result<(), CoreError> {
        let plain = serde_json::to_vec(value).map_err(|_| credential_io())?;
        let sealed = dpapi::protect(&plain, namespace.as_bytes())?;
        std::fs::create_dir_all(&self.folder).map_err(|_| credential_io())?;
        write_atomic_bytes(&self.path(namespace), &sealed, &self.folder)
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
