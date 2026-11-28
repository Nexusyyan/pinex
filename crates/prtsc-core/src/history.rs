//! Opt-in disk-backed screenshot history ring with bounded WebP thumbnails and LRU eviction.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::config::{HistoryConfig, atomic_write_bytes};
use crate::error::CoreResult;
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
    pub saved_path: Option<String>,
    pub label: Option<String>,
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
}
