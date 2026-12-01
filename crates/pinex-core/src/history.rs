//! Opt-in disk-backed screenshot history ring with bounded WebP thumbnails and LRU eviction.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::config::{HistoryConfig, ImageFormat, atomic_write_bytes};
use crate::error::{CoreError, CoreResult};
use crate::image_buf::RgbaBuffer;

const HISTORY_DIR_NAME: &str = "history";
const INDEX_FILE_NAME: &str = "index.json";
const THUMBNAIL_MAX_DIM: u32 = 480;

/// Metadata entry for a locally archived screenshot thumbnail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryItem {
    pub id: String,
    pub created_at_ms: u64,
    pub width: u32,
    pub height: u32,
    pub format: String,
    pub file_size_bytes: u64,
    pub thumbnail_path: String,
    #[serde(alias = "original_path")]
    pub saved_path: Option<String>,
    pub label: Option<String>,
}

/// Live availability state of the full-resolution original file referenced by a history record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryOriginalState {
    /// Original saved file exists on disk and can be located, re-copied, or re-pinned.
    OriginalAvailable,
    /// Older or unsaved capture archived as a <=480px thumbnail with no original file path.
    ThumbnailOnly,
    /// Original file path was recorded when saved, but the file was moved or deleted from disk.
    OriginalMissing,
}

/// Live history entry combining persisted [`HistoryItem`] metadata with dynamically probed
/// original-file and thumbnail availability (never writes extra files to disk).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    #[serde(flatten)]
    pub item: HistoryItem,
    pub original_state: HistoryOriginalState,
    pub original_format: Option<String>,
    pub original_file_size_bytes: Option<u64>,
    pub thumbnail_available: bool,
}

impl HistoryEntry {
    /// Probes filesystem state for `item` without mutating disk or `index.json`.
    #[must_use]
    pub fn from_item(item: HistoryItem) -> Self {
        let normalized_saved = item
            .saved_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let (original_state, original_format, original_file_size_bytes) = match normalized_saved {
            None => (HistoryOriginalState::ThumbnailOnly, None, None),
            Some(raw_path) => {
                let path = Path::new(raw_path);
                let fmt = infer_original_format_label(path);
                match fs::metadata(path) {
                    Ok(meta) if meta.is_file() => (
                        HistoryOriginalState::OriginalAvailable,
                        fmt,
                        Some(meta.len()),
                    ),
                    _ => (HistoryOriginalState::OriginalMissing, fmt, None),
                }
            }
        };

        let thumbnail_available = !item.thumbnail_path.trim().is_empty()
            && Path::new(&item.thumbnail_path).is_file();

        Self {
            item,
            original_state,
            original_format,
            original_file_size_bytes,
            thumbnail_available,
        }
    }
}

/// Preview payload for a single history entry (inline data URL for thumbnail/fallback preview).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryPreview {
    pub entry: HistoryEntry,
    pub data_url: Option<String>,
    pub preview_width: u32,
    pub preview_height: u32,
}

/// Bounded opt-in disk ring for recent screenshot thumbnails.
///
/// When `config.enabled` is `false`, all operations leave the filesystem untouched (0 bytes, 0 files).
#[derive(Debug, Clone)]
pub struct HistoryStore {
    data_dir: PathBuf,
    config: HistoryConfig,
}

impl HistoryStore {
    /// Creates a store rooted under `data_dir/history`.
    #[must_use]
    pub fn new(data_dir: impl Into<PathBuf>, config: HistoryConfig) -> Self {
        Self {
            data_dir: data_dir.into(),
            config,
        }
    }

    /// Returns the current history configuration.
    #[must_use]
    pub const fn config(&self) -> &HistoryConfig {
        &self.config
    }

    /// Updates the store's retention configuration.
    pub fn set_config(&mut self, config: HistoryConfig) {
        self.config = config;
    }

    /// Directory path where history thumbnails and metadata live when enabled.
    #[must_use]
    pub fn history_dir(&self) -> PathBuf {
        self.data_dir.join(HISTORY_DIR_NAME)
    }

    /// Records a capture into the disk history ring if enabled.
    /// Returns `Ok(None)` without touching disk when history is disabled.
    pub fn record_capture(
        &self,
        image: &RgbaBuffer,
        saved_path: Option<String>,
        label: Option<String>,
    ) -> CoreResult<Option<HistoryItem>> {
        if !self.config.enabled {
            return Ok(None);
        }

        let dir = self.history_dir();
        fs::create_dir_all(&dir)?;

        let id = Uuid::new_v4().to_string();
        let thumb = image.resize_thumbnail(THUMBNAIL_MAX_DIM)?;
        let webp_bytes = thumb.encode_webp()?;
        let thumb_file = dir.join(format!("{id}.webp"));
        atomic_write_bytes(&thumb_file, &webp_bytes)?;

        let item = HistoryItem {
            id,
            created_at_ms: now_epoch_ms(),
            width: image.width(),
            height: image.height(),
            format: "webp".to_string(),
            file_size_bytes: webp_bytes.len() as u64,
            thumbnail_path: thumb_file.to_string_lossy().to_string(),
            saved_path,
            label,
        };

        let mut items = self.read_index_raw()?;
        items.insert(0, item.clone());
        self.evict_and_persist(&mut items)?;

        Ok(Some(item))
    }

    /// Lists recorded history items, newest first. Returns empty when disabled or uninitialized.
    pub fn list(&self) -> CoreResult<Vec<HistoryItem>> {
        if !self.config.enabled {
            return Ok(Vec::new());
        }
        self.read_index_raw()
    }

    /// Lists recorded history entries enriched with live original-file and thumbnail availability.
    /// Returns empty without touching the filesystem when history is disabled.
    pub fn list_entries(&self) -> CoreResult<Vec<HistoryEntry>> {
        if !self.config.enabled {
            return Ok(Vec::new());
        }
        Ok(self
            .read_index_raw()?
            .into_iter()
            .map(HistoryEntry::from_item)
            .collect())
    }

    /// Looks up a single history entry by `id` and probes its live original/thumbnail state.
    pub fn get_entry(&self, id: &str) -> CoreResult<Option<HistoryEntry>> {
        if !self.config.enabled {
            return Ok(None);
        }
        Ok(self
            .read_index_raw()?
            .into_iter()
            .find(|item| item.id == id)
            .map(HistoryEntry::from_item))
    }

    /// Decodes the full-resolution original image referenced by history entry `id`.
    ///
    /// Returns a descriptive [`CoreError::History`] if the entry is thumbnail-only or if its
    /// original file has been moved/deleted.
    pub fn load_original_image(&self, id: &str) -> CoreResult<(HistoryEntry, RgbaBuffer)> {
        let entry = self
            .get_entry(id)?
            .ok_or_else(|| CoreError::History(format!("history entry '{id}' was not found")))?;

        match entry.original_state {
            HistoryOriginalState::OriginalAvailable => {
                let path = entry.item.saved_path.as_deref().ok_or_else(|| {
                    CoreError::History(format!("history entry '{id}' has no original file path"))
                })?;
                let bytes = fs::read(path).map_err(|err| {
                    CoreError::History(format!(
                        "failed to read original image '{}': {err}",
                        path
                    ))
                })?;
                let rgba = RgbaBuffer::decode_bytes(&bytes)?;
                Ok((entry, rgba))
            }
            HistoryOriginalState::ThumbnailOnly => Err(CoreError::History(
                "history entry is thumbnail-only and has no saved original file".to_string(),
            )),
            HistoryOriginalState::OriginalMissing => Err(CoreError::History(
                "original image file was moved or deleted from disk".to_string(),
            )),
        }
    }

    /// Loads an inline preview data URL for history entry `id` without writing anything to disk.
    ///
    /// Uses the stored `<=480px` thumbnail when present (so missing-original and legacy
    /// thumbnail-only entries still preview cleanly), falling back to an in-memory downscale of
    /// the original file if the thumbnail is absent.
    pub fn load_preview(&self, id: &str) -> CoreResult<HistoryPreview> {
        let entry = self
            .get_entry(id)?
            .ok_or_else(|| CoreError::History(format!("history entry '{id}' was not found")))?;

        if entry.thumbnail_available
            && let Ok(bytes) = fs::read(&entry.item.thumbnail_path)
            && let Ok(decoded) = RgbaBuffer::decode_bytes(&bytes)
        {
            let mime = mime_type_for_path(Path::new(&entry.item.thumbnail_path), &entry.item.format);
            let data_url = format!("data:{mime};base64,{}", encode_base64(&bytes));
            return Ok(HistoryPreview {
                preview_width: decoded.width(),
                preview_height: decoded.height(),
                data_url: Some(data_url),
                entry,
            });
        }

        if entry.original_state == HistoryOriginalState::OriginalAvailable
            && let Some(saved_path) = entry.item.saved_path.as_deref()
            && let Ok(bytes) = fs::read(saved_path)
            && let Ok(decoded) = RgbaBuffer::decode_bytes(&bytes)
            && let Ok(thumb) = decoded.resize_thumbnail(THUMBNAIL_MAX_DIM)
            && let Ok(webp) = thumb.encode_webp()
        {
            let data_url = format!("data:image/webp;base64,{}", encode_base64(&webp));
            return Ok(HistoryPreview {
                preview_width: thumb.width(),
                preview_height: thumb.height(),
                data_url: Some(data_url),
                entry,
            });
        }

        Ok(HistoryPreview {
            entry,
            data_url: None,
            preview_width: 0,
            preview_height: 0,
        })
    }

    /// Deletes all recorded thumbnails and resets the index file.
    pub fn clear(&self) -> CoreResult<()> {
        let dir = self.history_dir();
        if !dir.exists() {
            return Ok(());
        }
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_file() {
                let _ = fs::remove_file(path);
            }
        }
        Ok(())
    }

    /// Returns total bytes currently stored inside the history directory (0 when absent/disabled).
    #[must_use]
    pub fn disk_usage_bytes(&self) -> u64 {
        let dir = self.history_dir();
        if !dir.exists() {
            return 0;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            return 0;
        };
        let mut total = 0u64;
        for entry in entries.flatten() {
            if let Ok(meta) = entry.metadata()
                && meta.is_file()
            {
                total = total.saturating_add(meta.len());
            }
        }
        total
    }

    fn index_path(&self) -> PathBuf {
        self.history_dir().join(INDEX_FILE_NAME)
    }

    fn read_index_raw(&self) -> CoreResult<Vec<HistoryItem>> {
        let path = self.index_path();
        if !path.exists() {
            return Ok(Vec::new());
        }
        let raw = fs::read_to_string(path)?;
        let items: Vec<HistoryItem> = serde_json::from_str(&raw)?;
        Ok(items)
    }

    fn evict_and_persist(&self, items: &mut Vec<HistoryItem>) -> CoreResult<()> {
        let max_items = self.config.max_items.max(1);
        let max_bytes = self.config.max_disk_mb.max(1).saturating_mul(1024 * 1024);

        while items.len() > max_items {
            if let Some(removed) = items.pop() {
                remove_thumbnail_quietly(&removed.thumbnail_path);
            }
        }

        let mut total_bytes: u64 = items.iter().map(|i| i.file_size_bytes).sum();
        while items.len() > 1 && total_bytes > max_bytes {
            if let Some(removed) = items.pop() {
                total_bytes = total_bytes.saturating_sub(removed.file_size_bytes);
                remove_thumbnail_quietly(&removed.thumbnail_path);
            }
        }

        let payload = serde_json::to_string_pretty(items)?;
        atomic_write_bytes(&self.index_path(), payload.as_bytes())
    }
}

fn infer_original_format_label(path: &Path) -> Option<String> {
    if let Some(fmt) = ImageFormat::from_path(path) {
        return Some(match fmt {
            ImageFormat::Png => "png".to_string(),
            ImageFormat::Jpeg => "jpeg".to_string(),
            ImageFormat::Webp => "webp".to_string(),
        });
    }
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .filter(|ext| !ext.is_empty())
}

fn mime_type_for_path(path: &Path, fallback_format: &str) -> &'static str {
    let tag = ImageFormat::from_path(path)
        .map(|fmt| match fmt {
            ImageFormat::Png => "png",
            ImageFormat::Jpeg => "jpeg",
            ImageFormat::Webp => "webp",
        })
        .unwrap_or(fallback_format);
    match tag.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        _ => "image/webp",
    }
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn remove_thumbnail_quietly(path: &str) {
    let p = Path::new(path);
    if p.exists() {
        let _ = fs::remove_file(p);
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn disabled_history_writes_zero_files_and_zero_bytes() {
        let tmp = TempDir::new().unwrap();
        let store = HistoryStore::new(tmp.path(), HistoryConfig::default());
        let img = RgbaBuffer::new_solid(64, 64, [255, 0, 0, 255]).unwrap();

        let recorded = store.record_capture(&img, None, None).unwrap();
        assert!(recorded.is_none());
        assert!(!store.history_dir().exists());
        assert_eq!(store.disk_usage_bytes(), 0);
        assert!(store.list().unwrap().is_empty());
    }

    #[test]
    fn enabled_history_evicts_oldest_items_and_clears_cleanly() {
        let tmp = TempDir::new().unwrap();
        let cfg = HistoryConfig {
            enabled: true,
            max_items: 2,
            max_disk_mb: 10,
        };
        let store = HistoryStore::new(tmp.path(), cfg);

        let img1 = RgbaBuffer::new_solid(64, 64, [255, 0, 0, 255]).unwrap();
        let img2 = RgbaBuffer::new_solid(64, 64, [0, 255, 0, 255]).unwrap();
        let img3 = RgbaBuffer::new_solid(64, 64, [0, 0, 255, 255]).unwrap();

        let first = store
            .record_capture(&img1, None, Some("first".to_string()))
            .unwrap()
            .unwrap();
        let second = store
            .record_capture(&img2, None, Some("second".to_string()))
            .unwrap()
            .unwrap();
        let third = store
            .record_capture(&img3, None, Some("third".to_string()))
            .unwrap()
            .unwrap();

        let items = store.list().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id, third.id);
        assert_eq!(items[1].id, second.id);
        assert!(!Path::new(&first.thumbnail_path).exists());
        assert!(Path::new(&third.thumbnail_path).exists());
        assert!(store.disk_usage_bytes() > 0);

        store.clear().unwrap();
        assert!(store.list().unwrap().is_empty());
        assert_eq!(store.disk_usage_bytes(), 0);
    }

    #[test]
    fn history_entries_distinguish_original_missing_and_legacy_thumbnail_only() {
        let tmp = TempDir::new().unwrap();
        let cfg = HistoryConfig {
            enabled: true,
            max_items: 10,
            max_disk_mb: 16,
        };
        let store = HistoryStore::new(tmp.path(), cfg);

        // 1. Saved capture with existing original PNG.
        let orig_path = tmp.path().join("shot_orig.png");
        let orig_img = RgbaBuffer::new_solid(1200, 800, [18, 128, 224, 255]).unwrap();
        fs::write(&orig_path, orig_img.encode_png().unwrap()).unwrap();
        let saved_item = store
            .record_capture(
                &orig_img,
                Some(orig_path.to_string_lossy().into_owned()),
                Some("capture".to_string()),
            )
            .unwrap()
            .unwrap();

        // 2. Legacy thumbnail-only entry written using the original 9-field index.json schema.
        let legacy_thumb_path = store.history_dir().join("legacy-01.webp");
        let legacy_thumb = RgbaBuffer::new_solid(480, 270, [200, 80, 40, 255]).unwrap();
        fs::write(&legacy_thumb_path, legacy_thumb.encode_webp().unwrap()).unwrap();

        let mut raw_items: Vec<serde_json::Value> =
            serde_json::from_str(&fs::read_to_string(store.index_path()).unwrap()).unwrap();
        raw_items.push(serde_json::json!({
            "id": "legacy-01",
            "created_at_ms": 1_700_000_000_000u64,
            "width": 1920,
            "height": 1080,
            "format": "webp",
            "file_size_bytes": fs::metadata(&legacy_thumb_path).unwrap().len(),
            "thumbnail_path": legacy_thumb_path.to_string_lossy().to_string(),
            "saved_path": null,
            "label": "copy"
        }));
        fs::write(
            store.index_path(),
            serde_json::to_string_pretty(&raw_items).unwrap(),
        )
        .unwrap();

        let entries = store.list_entries().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].item.id, saved_item.id);
        assert_eq!(
            entries[0].original_state,
            HistoryOriginalState::OriginalAvailable
        );
        assert_eq!(entries[0].original_format.as_deref(), Some("png"));
        assert!(entries[0].original_file_size_bytes.unwrap() > 0);
        assert!(entries[0].thumbnail_available);

        assert_eq!(entries[1].item.id, "legacy-01");
        assert_eq!(
            entries[1].original_state,
            HistoryOriginalState::ThumbnailOnly
        );
        assert!(entries[1].original_format.is_none());
        assert!(entries[1].thumbnail_available);

        // Original image loads at full 1200x800 resolution for OriginalAvailable.
        let (_, loaded_orig) = store.load_original_image(&saved_item.id).unwrap();
        assert_eq!(loaded_orig.width(), 1200);
        assert_eq!(loaded_orig.height(), 800);

        // Legacy thumbnail-only entry opens preview cleanly (<=480px), rejects original load.
        let legacy_preview = store.load_preview("legacy-01").unwrap();
        assert!(
            legacy_preview
                .data_url
                .as_deref()
                .is_some_and(|u| u.starts_with("data:image/webp;base64,"))
        );
        assert_eq!(legacy_preview.preview_width, 480);
        assert_eq!(legacy_preview.preview_height, 270);
        let legacy_err = store.load_original_image("legacy-01").unwrap_err();
        assert!(legacy_err.to_string().contains("thumbnail-only"));

        // 3. Moving/deleting the saved file flips the entry to OriginalMissing while keeping
        // its thumbnail preview viewable.
        fs::remove_file(&orig_path).unwrap();
        let after_move = store.get_entry(&saved_item.id).unwrap().unwrap();
        assert_eq!(
            after_move.original_state,
            HistoryOriginalState::OriginalMissing
        );
        assert!(after_move.original_file_size_bytes.is_none());
        assert!(after_move.thumbnail_available);

        let missing_err = store.load_original_image(&saved_item.id).unwrap_err();
        assert!(missing_err.to_string().contains("moved or deleted"));

        let missing_preview = store.load_preview(&saved_item.id).unwrap();
        assert!(
            missing_preview
                .data_url
                .as_deref()
                .is_some_and(|u| u.starts_with("data:image/webp;base64,"))
        );
        assert!(missing_preview.preview_width <= 480);
        assert!(missing_preview.preview_height <= 480);
    }
}
