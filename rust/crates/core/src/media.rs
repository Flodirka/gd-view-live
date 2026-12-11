//! Profile-owned media records. Consumers use only a media id.

use crate::error::{CoreError, CoreErrorCode};
use crate::settings::SettingsStore;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const ASSETS_KEY: &str = "localMediaLibrary.assets";
pub(crate) const ID_PREFIX: &str = "asset_";

/// A widget or action stores this value to refer to registered media.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaReference {
    pub id: String,
}

string_enum! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum MediaKind {
        Image = "image",
        Audio = "audio",
        Video = "video",
    }
}

/// Library commands return metadata without a filesystem path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaAsset {
    pub id: String,
    pub kind: MediaKind,
    pub mime_type: String,
    pub file_name: String,
    pub available: bool,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct StoredMedia {
    path: PathBuf,
    canonical_path: PathBuf,
    pub(crate) kind: MediaKind,
    pub(crate) mime_type: String,
}

impl StoredMedia {
    async fn register(path: &Path) -> Result<Self, CoreError> {
        let invalid = |_| CoreError::new(CoreErrorCode::MediaInvalid);
        let path = std::path::absolute(path).map_err(invalid)?;
        let canonical_path = tokio::fs::canonicalize(&path).await.map_err(invalid)?;
        if !tokio::fs::metadata(&canonical_path)
            .await
            .map_err(invalid)?
            .is_file()
        {
            return Err(CoreError::new(CoreErrorCode::MediaInvalid));
        }
        let (kind, mime_type) = format(&canonical_path)
            .ok_or_else(|| CoreError::new(CoreErrorCode::MediaUnsupported))?;
        Ok(Self {
            path,
            canonical_path,
            kind,
            mime_type: mime_type.into(),
        })
    }

    pub(crate) async fn checked_path(&self) -> Option<&Path> {
        let real = tokio::fs::canonicalize(&self.path).await.ok()?;
        if real != self.canonical_path || !tokio::fs::metadata(&real).await.ok()?.is_file() {
            return None;
        }
        Some(&self.canonical_path)
    }

    fn describe(&self, id: String, available: bool) -> MediaAsset {
        MediaAsset {
            id,
            kind: self.kind,
            mime_type: self.mime_type.clone(),
            file_name: self
                .canonical_path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into(),
            available,
        }
    }
}

/// File formats accepted by the library and their HTTP content types.
pub(crate) fn format(path: &Path) -> Option<(MediaKind, &'static str)> {
    use MediaKind::{Audio, Image, Video};
    Some(
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "avif" => (Image, "image/avif"),
            "gif" => (Image, "image/gif"),
            "jpeg" | "jpg" => (Image, "image/jpeg"),
            "png" => (Image, "image/png"),
            "svg" => (Image, "image/svg+xml"),
            "webp" => (Image, "image/webp"),
            "aac" => (Audio, "audio/aac"),
            "flac" => (Audio, "audio/flac"),
            "m4a" => (Audio, "audio/mp4"),
            "mp3" => (Audio, "audio/mpeg"),
            "oga" | "ogg" | "opus" => (Audio, "audio/ogg"),
            "wav" => (Audio, "audio/wav"),
            "m4v" | "mp4" => (Video, "video/mp4"),
            "mov" => (Video, "video/quicktime"),
            "ogv" => (Video, "video/ogg"),
            "webm" => (Video, "video/webm"),
            _ => return None,
        },
    )
}

fn read(settings: &SettingsStore) -> Result<BTreeMap<String, StoredMedia>, CoreError> {
    match settings.get(ASSETS_KEY) {
        Value::Null => Ok(BTreeMap::new()),
        assets => serde_json::from_value(assets)
            .map_err(|_| CoreError::new(CoreErrorCode::SettingsFormat)),
    }
}

fn save(settings: &SettingsStore, records: BTreeMap<String, StoredMedia>) -> Result<(), CoreError> {
    let value =
        serde_json::to_value(records).map_err(|_| CoreError::new(CoreErrorCode::SettingsFormat))?;
    settings.set(ASSETS_KEY, value)
}

pub(crate) fn get(settings: &SettingsStore, id: &str) -> Option<StoredMedia> {
    let suffix = id.strip_prefix(ID_PREFIX)?;
    if suffix.len() != 32 || !suffix.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    serde_json::from_value(settings.get(&format!("{ASSETS_KEY}.{id}"))).ok()
}

pub(crate) async fn add(settings: &SettingsStore, path: &Path) -> Result<MediaAsset, CoreError> {
    let record = StoredMedia::register(path).await?;
    let mut records = read(settings)?;
    let id = loop {
        let id = format!("{ID_PREFIX}{:032x}", rand::random::<u128>());
        if !records.contains_key(&id) {
            break id;
        }
    };
    let asset = record.describe(id.clone(), true);
    records.insert(id, record);
    save(settings, records)?;
    Ok(asset)
}

pub(crate) async fn list(settings: &SettingsStore) -> Result<Vec<MediaAsset>, CoreError> {
    let records = read(settings)?;
    let mut assets = Vec::with_capacity(records.len());
    for (id, record) in records {
        assets.push(record.describe(id, record.checked_path().await.is_some()));
    }
    Ok(assets)
}

pub(crate) async fn relink(
    settings: &SettingsStore,
    id: String,
    path: &Path,
) -> Result<MediaAsset, CoreError> {
    let mut records = read(settings)?;
    let existing = records
        .get_mut(&id)
        .ok_or_else(|| CoreError::new(CoreErrorCode::MediaMissing))?;
    *existing = StoredMedia::register(path).await?;
    let asset = existing.describe(id, true);
    save(settings, records)?;
    Ok(asset)
}

pub(crate) fn remove(settings: &SettingsStore, id: &str) -> Result<bool, CoreError> {
    let mut records = read(settings)?;
    if records.remove(id).is_none() {
        return Ok(false);
    }
    save(settings, records)?;
    Ok(true)
}
