//! Settings store: one JSON file in the profile folder, atomic writes.
//!
//! The Rust profile folder is `%APPDATA%\GD View Live`. Tests and fixture runs
//! override it with `GDV_PROFILE_DIR`. The Electron profile is never read here.

use crate::error::{CoreError, CoreErrorCode};
use crate::js::lookup;
use serde_json::{json, Map, Value};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

/// Current layout of `settings.json`.
pub const SCHEMA_VERSION: u32 = 1;
pub const SETTINGS_FILE: &str = "settings.json";
pub const PROFILE_ENV: &str = "GDV_PROFILE_DIR";
pub(crate) const WIDGET_SETTINGS_KEY: &str = "overlay_widgets";

/// Top-level keys that the core services own (file layout, overlay token,
/// relay port, stream id, on/off state) and the window (place and size, theme,
/// language). A hub settings answer never carries them.
pub const CORE_KEYS: &[&str] = &[
    "schema_version",
    "localMediaLibrary",
    "localWebSocket",
    WIDGET_SETTINGS_KEY,
    crate::stream_filters::KEY,
    "overlay_styles",
    "streamID",
    "state",
    "app_window",
    "app_theme",
    "app_language",
];

/// Resolve the Rust profile folder. No Electron path is touched.
pub fn profile_dir() -> PathBuf {
    if let Some(value) = std::env::var_os(PROFILE_ENV) {
        if !value.is_empty() {
            return PathBuf::from(value);
        }
    }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        if !appdata.is_empty() {
            return PathBuf::from(appdata).join("GD View Live");
        }
    }
    std::env::temp_dir().join("gdv-core")
}

/// One JSON document, held behind a lock for the current-thread runtime and
/// for the test-control port.
pub struct SettingsStore {
    path: PathBuf,
    data: RwLock<Value>,
}

impl SettingsStore {
    /// Open a store in `profile_dir`, creating the file on first use.
    pub fn open(profile: &Path) -> Result<Self, CoreError> {
        fs::create_dir_all(profile).map_err(|_error| {
            CoreError::with_data(
                CoreErrorCode::SettingsIo,
                json!({ "path": profile.to_string_lossy() }),
            )
        })?;
        let path = profile.join(SETTINGS_FILE);
        let mut data = if path.is_file() {
            let text = fs::read_to_string(&path).map_err(|_| {
                CoreError::with_data(CoreErrorCode::SettingsIo, json!({ "path": SETTINGS_FILE }))
            })?;
            serde_json::from_str::<Value>(&text)
                .map_err(|_| CoreError::new(CoreErrorCode::SettingsFormat))?
        } else {
            Value::Object(Map::new())
        };
        if !data.is_object() {
            return Err(CoreError::new(CoreErrorCode::SettingsFormat));
        }
        let changed =
            data.get("schema_version").and_then(Value::as_u64) != Some(SCHEMA_VERSION as u64);
        if changed {
            data.as_object_mut()
                .expect("checked object")
                .insert("schema_version".into(), json!(SCHEMA_VERSION));
        }
        let store = Self {
            path,
            data: RwLock::new(data),
        };
        if changed {
            store.persist()?;
        }
        Ok(store)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Read a value. A dotted key addresses a nested object.
    pub fn get(&self, key: &str) -> Value {
        let data = self.data.read().expect("settings lock poisoned");
        lookup(&data, key).cloned().unwrap_or(Value::Null)
    }

    /// Set a value and persist it atomically.
    pub fn set(&self, key: &str, value: Value) -> Result<(), CoreError> {
        let mut data = self.data.write().expect("settings lock poisoned");
        let mut next = data.clone();
        insert(&mut next, key, value);
        write_atomic(
            &self.path,
            &next,
            self.path.parent().unwrap_or(Path::new(".")),
        )?;
        *data = next;
        Ok(())
    }

    /// Replace settings from a snapshot (test control `reset`).
    pub fn replace(&self, snapshot: Value) -> Result<(), CoreError> {
        let mut data = self.data.write().expect("settings lock poisoned");
        *data = snapshot;
        write_atomic(
            &self.path,
            &data,
            self.path.parent().unwrap_or(Path::new(".")),
        )?;
        Ok(())
    }

    pub fn snapshot(&self) -> Value {
        self.data.read().expect("settings lock poisoned").clone()
    }

    /// `getSettingFlag` of one stored value (see [`setting_flag`]).
    pub fn flag(&self, key: &str) -> bool {
        let data = self.data.read().expect("settings lock poisoned");
        setting_flag(&data, key)
    }

    /// `getSettingTextValue` of one stored value (see [`setting_text`]).
    pub fn text(&self, key: &str) -> String {
        let data = self.data.read().expect("settings lock poisoned");
        setting_text(&data, key)
    }

    /// The hub settings: every top-level value except `CORE_KEYS`.
    pub fn hub_snapshot(&self) -> Value {
        let mut data = self.snapshot();
        if let Some(object) = data.as_object_mut() {
            object.retain(|key, _| !CORE_KEYS.contains(&key.as_str()));
        }
        data
    }

    /// Remove a top-level key and persist. A missing key is not an error.
    pub fn remove(&self, key: &str) -> Result<(), CoreError> {
        let mut data = self.data.write().expect("settings lock poisoned");
        let removed = data
            .as_object_mut()
            .and_then(|object| object.remove(key))
            .is_some();
        if removed {
            write_atomic(
                &self.path,
                &data,
                self.path.parent().unwrap_or(Path::new(".")),
            )?;
        }
        Ok(())
    }

    fn persist(&self) -> Result<(), CoreError> {
        let data = self.data.read().expect("settings lock poisoned");
        write_atomic(
            &self.path,
            &data,
            self.path.parent().unwrap_or(Path::new(".")),
        )
    }
}

/// Write a temp file in the same folder, flush it, then rename it into place.
/// A failed write leaves the old target file untouched.
pub(crate) fn write_atomic(target: &Path, data: &Value, folder: &Path) -> Result<(), CoreError> {
    let bytes = serde_json::to_vec_pretty(data)
        .map_err(|_| CoreError::new(CoreErrorCode::SettingsFormat))?;
    write_atomic_bytes(target, &bytes, folder)
}

/// [`write_atomic`] for bytes that are not JSON, such as encrypted records.
pub(crate) fn write_atomic_bytes(
    target: &Path,
    bytes: &[u8],
    folder: &Path,
) -> Result<(), CoreError> {
    let name = format!(
        "{}.{:x}.tmp",
        target.file_name().unwrap_or_default().to_string_lossy(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let temp = folder.join(name);
    let result = (|| -> Result<(), CoreError> {
        let mut file = File::create(&temp).map_err(|_| {
            CoreError::with_data(
                CoreErrorCode::SettingsIo,
                json!({ "path": temp.to_string_lossy() }),
            )
        })?;
        file.write_all(bytes).map_err(|_| {
            CoreError::with_data(
                CoreErrorCode::SettingsIo,
                json!({ "path": temp.to_string_lossy() }),
            )
        })?;
        file.flush()
            .map_err(|_| CoreError::new(CoreErrorCode::SettingsIo))?;
        file.sync_all()
            .map_err(|_| CoreError::new(CoreErrorCode::SettingsIo))?;
        drop(file);
        fs::rename(&temp, target).map_err(|_| {
            CoreError::with_data(
                CoreErrorCode::SettingsIo,
                json!({ "path": target.to_string_lossy() }),
            )
        })?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn insert(data: &mut Value, key: &str, value: Value) {
    let parts: Vec<&str> = key.split('.').collect();
    let mut current = data;
    for part in &parts[..parts.len().saturating_sub(1)] {
        if !current.is_object() {
            *current = Value::Object(Map::new());
        }
        let object = current.as_object_mut().expect("just created object");
        if !object.contains_key(*part) {
            object.insert((*part).into(), Value::Object(Map::new()));
        }
        current = object.get_mut(*part).expect("just inserted");
    }
    if let Some(last) = parts.last() {
        if let Some(object) = current.as_object_mut() {
            object.insert((*last).into(), value);
        }
    }
}

pub(crate) fn numbered(kind: &str, prefix: &str) -> bool {
    kind.strip_prefix(prefix)
        .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
}

/// `getSettingFlag` (`app/background.js:2351`).
pub fn setting_flag(settings: &Value, key: &str) -> bool {
    match settings.get(key) {
        Some(Value::Bool(value)) => *value,
        Some(Value::Object(entry)) => entry.get("setting") == Some(&Value::Bool(true)),
        _ => false,
    }
}

/// `getSettingTextValue` (`app/background.js:13998`): `textsetting`, then
/// the first `textparamN`; a plain string is read as is.
pub fn setting_text(settings: &Value, key: &str) -> String {
    match settings.get(key) {
        Some(Value::String(text)) => text.trim().to_string(),
        Some(Value::Object(entry)) => {
            if let Some(text) = entry.get("textsetting").and_then(Value::as_str) {
                return text.trim().to_string();
            }
            entry
                .iter()
                .find(|(name, value)| numbered(name, "textparam") && value.is_string())
                .and_then(|(_, value)| value.as_str())
                .map(|text| text.trim().to_string())
                .unwrap_or_default()
        }
        _ => String::new(),
    }
}

/// A unique temporary profile folder for tests and fixture runs.
pub fn temp_profile(tag: &str) -> PathBuf {
    let mut path = std::env::temp_dir();
    path.push(format!("gdv-core-{}-{}", tag, std::process::id()));
    let _ = fs::create_dir_all(&path);
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(tag: &str) -> PathBuf {
        temp_profile(&format!("settings-{tag}-{}", std::process::id()))
    }

    #[test]
    fn stores_schema_version_and_round_trips_nested_keys() {
        let dir = profile("roundtrip");
        let _ = fs::remove_dir_all(&dir);
        let store = SettingsStore::open(&dir).unwrap();
        assert_eq!(store.get("schema_version"), json!(SCHEMA_VERSION));
        store.set("localWebSocket.port", json!(3003)).unwrap();
        assert_eq!(store.get("localWebSocket.port"), json!(3003));
        let reopened = SettingsStore::open(&dir).unwrap();
        assert_eq!(reopened.get("localWebSocket.port"), json!(3003));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_write_leaves_old_file_intact() {
        let dir = profile("atomic");
        let _ = fs::remove_dir_all(&dir);
        let store = SettingsStore::open(&dir).unwrap();
        store.set("probe", json!("old")).unwrap();
        let before = fs::read(store.path()).unwrap();

        // A file where the temp file should be created cannot hold a temp file.
        let bad_folder = dir.join("not-a-folder");
        fs::write(&bad_folder, b"blocked").unwrap();
        let error =
            write_atomic(store.path(), &json!({ "probe": "new" }), &bad_folder).unwrap_err();
        assert_eq!(error.code, CoreErrorCode::SettingsIo);
        assert_eq!(fs::read(store.path()).unwrap(), before);
        assert_eq!(store.get("probe"), json!("old"));
        let _ = fs::remove_dir_all(&dir);
    }
}
