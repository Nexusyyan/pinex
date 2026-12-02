//! On-demand downloader, SHA-256 verifier, and disk lifecycle manager for the local
//! PP-OCRv5 Mobile ONNX enhanced OCR pack (`<data_dir>/models/ocr/ppocr-v5/`).
//!
//! Keeps the base Pinex binary lightweight and portable while enabling high-accuracy multilingual
//! CJK + English offline OCR inside the ephemeral `--worker ocr` child process (0 MB idle RAM).

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures_util::StreamExt;
use pinex_core::config::replace_file_atomic;
use pinex_ocr::{
    ORT_DLL_NAME, ORT_PROVIDERS_DLL_NAME, PPOCR_V5_DET_FILENAME, PPOCR_V5_DET_SHA256,
    PPOCR_V5_REC_FILENAME, PPOCR_V5_REC_SHA256, is_ppocr_v5_installed, ppocr_v5_installed_bytes,
    ppocr_v5_model_dir,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Lifecycle state of the optional local PP-OCRv5 Mobile ONNX model pack.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OcrModelPhase {
    #[default]
    NotInstalled,
    Downloading,
    Installed,
    Error,
}

/// Serializable status snapshot exposed to the Settings `OCR & Scroll` pane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcrModelStatusDto {
    pub supported: bool,
    pub phase: OcrModelPhase,
    pub installed: bool,
    pub installed_bytes: u64,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub current_file: Option<String>,
    pub error: Option<String>,
    pub model_dir: String,
}

struct DownloadSpec {
    label: &'static str,
    mirrors: &'static [&'static str],
    sha256: &'static str,
    expected_bytes: u64,
}

const DET_SPEC: DownloadSpec = DownloadSpec {
    label: PPOCR_V5_DET_FILENAME,
    mirrors: &[
        "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv5/det/ch_PP-OCRv5_det_mobile.onnx",
        "https://modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv5/det/ch_PP-OCRv5_det_mobile.onnx",
    ],
    sha256: PPOCR_V5_DET_SHA256,
    expected_bytes: 4_819_576,
};

const REC_SPEC: DownloadSpec = DownloadSpec {
    label: PPOCR_V5_REC_FILENAME,
    mirrors: &[
        "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv5/rec/ch_PP-OCRv5_rec_mobile.onnx",
        "https://modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv5/rec/ch_PP-OCRv5_rec_mobile.onnx",
    ],
    sha256: PPOCR_V5_REC_SHA256,
    expected_bytes: 16_631_306,
};

#[cfg(target_arch = "aarch64")]
const ORT_WHEEL_SPEC: DownloadSpec = DownloadSpec {
    label: "onnxruntime-1.31.1-win-arm64",
    mirrors: &[
        "https://pypi.tuna.tsinghua.edu.cn/packages/c4/c6/1995e04cc964c6abac426f59525b41c31f766c9392cabfb1e67c51718823/onnxruntime-1.31.1-cp311-cp311-win_arm64.whl",
        "https://files.pythonhosted.org/packages/c4/c6/1995e04cc964c6abac426f59525b41c31f766c9392cabfb1e67c51718823/onnxruntime-1.31.1-cp311-cp311-win_arm64.whl",
    ],
    sha256: "93800007a7023b3ab26ad72e6463d0d57d84ead49a2f6341954d91438e046bc0",
    expected_bytes: 14_735_267,
};

#[cfg(not(target_arch = "aarch64"))]
const ORT_WHEEL_SPEC: DownloadSpec = DownloadSpec {
    label: "onnxruntime-1.31.1-win-x64",
    mirrors: &[
        "https://pypi.tuna.tsinghua.edu.cn/packages/45/b2/793b4051d8dc6acb379ead9b72050f0ffa283ca49a6904add2e218b83e2e/onnxruntime-1.31.1-cp312-cp312-win_amd64.whl",
        "https://files.pythonhosted.org/packages/45/b2/793b4051d8dc6acb379ead9b72050f0ffa283ca49a6904add2e218b83e2e/onnxruntime-1.31.1-cp312-cp312-win_amd64.whl",
    ],
    sha256: "ae8a9a351efda685cc59a66226cdefaa37a126c1d66872ca23a2de9425326130",
    expected_bytes: 14_888_466,
};

/// Thread-safe coordinator for checking, downloading, verifying, and removing PP-OCRv5 assets.
pub struct OcrModelManager {
    model_dir: PathBuf,
    status: Mutex<OcrModelStatusDto>,
    busy: AtomicBool,
}

impl OcrModelManager {
    /// Creates a new model manager rooted at `<data_dir>/models/ocr/ppocr-v5/`.
    #[must_use]
    pub fn new(data_dir: &Path) -> Self {
        let model_dir = ppocr_v5_model_dir(data_dir);
        let initial = build_disk_status(&model_dir);
        Self {
            model_dir,
            status: Mutex::new(initial),
            busy: AtomicBool::new(false),
        }
    }

    /// Returns the resolved target directory storing PP-OCRv5 assets.
    #[must_use]
    pub fn model_dir(&self) -> &Path {
        &self.model_dir
    }

    /// Returns the latest status snapshot, refreshing disk state when not actively downloading.
    #[must_use]
    pub fn snapshot(&self) -> OcrModelStatusDto {
        if self.busy.load(Ordering::Acquire) {
            return self
                .status
                .lock()
                .map(|g| g.clone())
                .unwrap_or_else(|_| build_disk_status(&self.model_dir));
        }
        let fresh = build_disk_status(&self.model_dir);
        if let Ok(mut guard) = self.status.lock() {
            // Preserve a recent error banner unless files are now installed on disk.
            if guard.phase == OcrModelPhase::Error && !fresh.installed {
                return guard.clone();
            }
            *guard = fresh.clone();
        }
        fresh
    }

    /// Starts a non-blocking background download of the PP-OCRv5 Mobile ONNX pack.
    ///
    /// Returns the immediate `Downloading` snapshot so Settings JSON-RPC callers never block.
    pub fn start_download_background(self: &std::sync::Arc<Self>) -> Result<OcrModelStatusDto, String> {
        if !cfg!(target_os = "windows") {
            return Err("Enhanced PP-OCRv5 pack is only required on Windows (macOS uses built-in Apple Vision)".to_string());
        }
        if self
            .busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Ok(self.snapshot());
        }
        let total_expected =
            ORT_WHEEL_SPEC.expected_bytes + DET_SPEC.expected_bytes + REC_SPEC.expected_bytes;
        let initial = self.update_status(|st| {
            st.phase = OcrModelPhase::Downloading;
            st.downloaded_bytes = 0;
            st.total_bytes = Some(total_expected);
            st.current_file = Some(ORT_WHEEL_SPEC.label.to_string());
            st.error = None;
        });
        let mgr = std::sync::Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            if let Err(err) = mgr.download_models_locked(total_expected).await {
                tracing::warn!(error = %err, "PP-OCRv5 background model download failed");
            }
        });
        Ok(initial)
    }

    /// Downloads and verifies the PP-OCRv5 Mobile ONNX models and ONNX Runtime DLL into `model_dir`.
    pub async fn download_models(&self) -> Result<OcrModelStatusDto, String> {
        if !cfg!(target_os = "windows") {
            return Err("Enhanced PP-OCRv5 pack is only required on Windows (macOS uses built-in Apple Vision)".to_string());
        }
        if self
            .busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Ok(self.snapshot());
        }
        let total_expected =
            ORT_WHEEL_SPEC.expected_bytes + DET_SPEC.expected_bytes + REC_SPEC.expected_bytes;
        self.update_status(|st| {
            st.phase = OcrModelPhase::Downloading;
            st.downloaded_bytes = 0;
            st.total_bytes = Some(total_expected);
            st.current_file = Some(ORT_WHEEL_SPEC.label.to_string());
            st.error = None;
        });
        self.download_models_locked(total_expected).await
    }

    async fn download_models_locked(&self, total_expected: u64) -> Result<OcrModelStatusDto, String> {
        let _guard = BusyResetGuard(&self.busy);

        let result = self.run_download_pipeline(total_expected).await;
        match result {
            Ok(()) => {
                let installed = build_disk_status(&self.model_dir);
                self.update_status(|st| {
                    *st = installed.clone();
                });
                Ok(installed)
            }
            Err(err) => {
                let failed = self.update_status(|st| {
                    st.phase = OcrModelPhase::Error;
                    st.installed = is_ppocr_v5_installed(&self.model_dir);
                    st.installed_bytes = ppocr_v5_installed_bytes(&self.model_dir);
                    st.current_file = None;
                    st.error = Some(err.clone());
                });
                let _ = failed;
                Err(err)
            }
        }
    }

    /// Removes all downloaded PP-OCRv5 files from disk.
    pub fn remove_models(&self) -> Result<OcrModelStatusDto, String> {
        if self.busy.load(Ordering::Acquire) {
            return Err("cannot remove models while download is in progress".to_string());
        }
        if self.model_dir.exists() {
            fs::remove_dir_all(&self.model_dir).map_err(|err| {
                format!(
                    "failed to remove PP-OCRv5 directory '{}': {err}",
                    self.model_dir.display()
                )
            })?;
        }
        let fresh = build_disk_status(&self.model_dir);
        self.update_status(|st| {
            *st = fresh.clone();
        });
        Ok(fresh)
    }

    async fn run_download_pipeline(&self, total_expected: u64) -> Result<(), String> {
        fs::create_dir_all(&self.model_dir).map_err(|err| {
            format!(
                "failed to create model directory '{}': {err}",
                self.model_dir.display()
            )
        })?;

        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::builder()
            .user_agent(format!("Pinex/{}", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(300))
            .build()
            .map_err(|err| format!("failed to build HTTP client: {err}"))?;

        let mut base_offset = 0u64;

        // 1. ONNX Runtime DLLs extracted from the official Microsoft Windows wheel.
        if !self.model_dir.join(ORT_DLL_NAME).is_file() {
            let tmp_whl = self.model_dir.join(format!(".ort.{}.whl.tmp", Uuid::new_v4()));
            let dl_res = self
                .download_with_mirrors(&client, &ORT_WHEEL_SPEC, &tmp_whl, base_offset, total_expected)
                .await;
            if let Err(err) = dl_res {
                let _ = fs::remove_file(&tmp_whl);
                return Err(err);
            }
            let extract_res = extract_ort_dlls_from_wheel(&tmp_whl, &self.model_dir);
            let _ = fs::remove_file(&tmp_whl);
            extract_res?;
        }
        base_offset = base_offset.saturating_add(ORT_WHEEL_SPEC.expected_bytes);

        // 2. PP-OCRv5 mobile detector ONNX.
        let det_target = self.model_dir.join(PPOCR_V5_DET_FILENAME);
        if !verify_existing_file_sha256(&det_target, DET_SPEC.sha256) {
            let tmp_det = self.model_dir.join(format!(".det.{}.tmp", Uuid::new_v4()));
            if let Err(err) = self
                .download_with_mirrors(&client, &DET_SPEC, &tmp_det, base_offset, total_expected)
                .await
            {
                let _ = fs::remove_file(&tmp_det);
                return Err(err);
            }
            replace_file_atomic(&tmp_det, &det_target).map_err(|err| {
                let _ = fs::remove_file(&tmp_det);
                format!("failed to finalize '{}': {err}", det_target.display())
            })?;
        }
        base_offset = base_offset.saturating_add(DET_SPEC.expected_bytes);

        // 3. PP-OCRv5 mobile recognizer ONNX (contains embedded 18,383-char dictionary metadata).
        let rec_target = self.model_dir.join(PPOCR_V5_REC_FILENAME);
        if !verify_existing_file_sha256(&rec_target, REC_SPEC.sha256) {
            let tmp_rec = self.model_dir.join(format!(".rec.{}.tmp", Uuid::new_v4()));
            if let Err(err) = self
                .download_with_mirrors(&client, &REC_SPEC, &tmp_rec, base_offset, total_expected)
                .await
            {
                let _ = fs::remove_file(&tmp_rec);
                return Err(err);
            }
            replace_file_atomic(&tmp_rec, &rec_target).map_err(|err| {
                let _ = fs::remove_file(&tmp_rec);
                format!("failed to finalize '{}': {err}", rec_target.display())
            })?;
        }

        if !is_ppocr_v5_installed(&self.model_dir) {
            return Err("PP-OCRv5 download completed but required files are missing".to_string());
        }
        Ok(())
    }

    async fn download_with_mirrors(
        &self,
        client: &reqwest::Client,
        spec: &DownloadSpec,
        tmp_path: &Path,
        base_offset: u64,
        total_expected: u64,
    ) -> Result<(), String> {
        self.update_status(|st| {
            st.current_file = Some(spec.label.to_string());
            st.downloaded_bytes = base_offset;
            st.total_bytes = Some(total_expected);
        });

        let mut last_err = String::new();
        for url in spec.mirrors {
            match self
                .download_single_verified(client, url, spec, tmp_path, base_offset, total_expected)
                .await
            {
                Ok(()) => return Ok(()),
                Err(err) => {
                    tracing::warn!(url, file = spec.label, error = %err, "OCR asset mirror failed");
                    let _ = fs::remove_file(tmp_path);
                    last_err = err;
                }
            }
        }
        Err(format!(
            "failed to download {} from all mirrors: {last_err}",
            spec.label
        ))
    }

    async fn download_single_verified(
        &self,
        client: &reqwest::Client,
        url: &str,
        spec: &DownloadSpec,
        tmp_path: &Path,
        base_offset: u64,
        total_expected: u64,
    ) -> Result<(), String> {
        let resp = client
            .get(url)
            .send()
            .await
            .map_err(|err| format!("HTTP request error: {err}"))?;
        if !resp.status().is_success() {
            return Err(format!("HTTP status {}", resp.status()));
        }

        let mut file = fs::File::create(tmp_path)
            .map_err(|err| format!("failed to create temp file: {err}"))?;
        let mut hasher = Sha256::new();
        let mut file_bytes = 0u64;
        let mut stream = resp.bytes_stream();

        while let Some(chunk_res) = stream.next().await {
            let chunk = chunk_res.map_err(|err| format!("stream read error: {err}"))?;
            file.write_all(&chunk)
                .map_err(|err| format!("disk write error: {err}"))?;
            hasher.update(&chunk);
            file_bytes = file_bytes.saturating_add(chunk.len() as u64);
            let overall = base_offset.saturating_add(file_bytes);
            self.update_status(|st| {
                st.downloaded_bytes = overall.min(total_expected);
            });
        }
        file.sync_all()
            .map_err(|err| format!("disk flush error: {err}"))?;
        drop(file);

        let digest = hex_lower(&hasher.finalize());
        if digest != spec.sha256 {
            return Err(format!(
                "SHA-256 mismatch for {} (expected {}, got {digest})",
                spec.label, spec.sha256
            ));
        }
        Ok(())
    }

    fn update_status(&self, f: impl FnOnce(&mut OcrModelStatusDto)) -> OcrModelStatusDto {
        match self.status.lock() {
            Ok(mut guard) => {
                f(&mut guard);
                guard.clone()
            }
            Err(_) => build_disk_status(&self.model_dir),
        }
    }
}

struct BusyResetGuard<'a>(&'a AtomicBool);

impl Drop for BusyResetGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn build_disk_status(model_dir: &Path) -> OcrModelStatusDto {
    let installed = is_ppocr_v5_installed(model_dir);
    let installed_bytes = ppocr_v5_installed_bytes(model_dir);
    OcrModelStatusDto {
        supported: cfg!(target_os = "windows"),
        phase: if installed {
            OcrModelPhase::Installed
        } else {
            OcrModelPhase::NotInstalled
        },
        installed,
        installed_bytes,
        downloaded_bytes: if installed { installed_bytes } else { 0 },
        total_bytes: None,
        current_file: None,
        error: None,
        model_dir: model_dir.to_string_lossy().into_owned(),
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn verify_existing_file_sha256(path: &Path, expected_hex: &str) -> bool {
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buf[..n]),
            Err(_) => return false,
        }
    }
    hex_lower(&hasher.finalize()) == expected_hex
}

/// Extracts `onnxruntime.dll` and `onnxruntime_providers_shared.dll` from an ONNX Runtime wheel zip.
pub(crate) fn extract_ort_dlls_from_wheel(wheel_path: &Path, target_dir: &Path) -> Result<(), String> {
    let file = fs::File::open(wheel_path)
        .map_err(|err| format!("failed to open ONNX Runtime wheel: {err}"))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|err| format!("failed to parse ONNX Runtime wheel archive: {err}"))?;

    let mut extracted_core = false;
    for idx in 0..archive.len() {
        let mut entry = archive
            .by_index(idx)
            .map_err(|err| format!("failed to read wheel entry #{idx}: {err}"))?;
        let Ok(name_cow) = entry.name() else {
            continue;
        };
        let name = name_cow.into_owned();
        let target_name = if name.ends_with(&format!("/{ORT_DLL_NAME}")) || name == ORT_DLL_NAME {
            Some(ORT_DLL_NAME)
        } else if name.ends_with(&format!("/{ORT_PROVIDERS_DLL_NAME}"))
            || name == ORT_PROVIDERS_DLL_NAME
        {
            Some(ORT_PROVIDERS_DLL_NAME)
        } else {
            None
        };

        if let Some(out_name) = target_name {
            let tmp_out = target_dir.join(format!(".{out_name}.{}.tmp", Uuid::new_v4()));
            let mut bytes = Vec::with_capacity(entry.size() as usize);
            entry
                .read_to_end(&mut bytes)
                .map_err(|err| format!("failed to extract {out_name}: {err}"))?;
            // Verify Windows MZ PE header before placing DLL on disk.
            if bytes.len() < 2 || &bytes[0..2] != b"MZ" {
                return Err(format!("extracted {out_name} failed PE header check"));
            }
            fs::write(&tmp_out, &bytes)
                .map_err(|err| format!("failed to write {out_name}: {err}"))?;
            let final_dst = target_dir.join(out_name);
            replace_file_atomic(&tmp_out, &final_dst).map_err(|err| {
                let _ = fs::remove_file(&tmp_out);
                format!("failed to move {out_name} into place: {err}")
            })?;
            if out_name == ORT_DLL_NAME {
                extracted_core = true;
            }
        }
    }

    if !extracted_core {
        return Err(format!(
            "wheel archive did not contain {ORT_DLL_NAME}"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_ort_dlls_validates_pe_header_and_installs_cleanly() {
        let dir = tempfile::tempdir().expect("tempdir");
        let whl_path = dir.path().join("mock.whl");
        {
            let file = fs::File::create(&whl_path).expect("create mock whl");
            let mut zw = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("onnxruntime/capi/onnxruntime.dll", opts)
                .expect("start dll");
            zw.write_all(b"MZmock-pe-payload").expect("write dll");
            zw.start_file("onnxruntime/capi/onnxruntime_providers_shared.dll", opts)
                .expect("start shared");
            zw.write_all(b"MZmock-shared").expect("write shared");
            zw.finish().expect("finish zip");
        }

        let target = dir.path().join("out");
        fs::create_dir_all(&target).expect("mkdir");
        extract_ort_dlls_from_wheel(&whl_path, &target).expect("extract dlls");
        assert!(target.join(ORT_DLL_NAME).is_file());
        assert!(target.join(ORT_PROVIDERS_DLL_NAME).is_file());
    }

    #[test]
    fn model_manager_reports_not_installed_and_removes_cleanly() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mgr = OcrModelManager::new(dir.path());
        let snap = mgr.snapshot();
        assert!(!snap.installed);
        assert_eq!(snap.phase, OcrModelPhase::NotInstalled);
        assert_eq!(snap.installed_bytes, 0);

        fs::create_dir_all(mgr.model_dir()).expect("mkdir");
        fs::write(mgr.model_dir().join(PPOCR_V5_DET_FILENAME), b"det").expect("det");
        fs::write(mgr.model_dir().join(PPOCR_V5_REC_FILENAME), b"rec").expect("rec");
        fs::write(mgr.model_dir().join(ORT_DLL_NAME), b"MZdll").expect("dll");

        let ready = mgr.snapshot();
        assert!(ready.installed);
        assert_eq!(ready.phase, OcrModelPhase::Installed);
        assert!(ready.installed_bytes >= 11);

        let cleared = mgr.remove_models().expect("remove");
        assert!(!cleared.installed);
        assert_eq!(cleared.phase, OcrModelPhase::NotInstalled);
        assert_eq!(cleared.installed_bytes, 0);
    }

    #[cfg(target_os = "windows")]
    #[tokio::test]
    async fn live_download_verifies_sha256_and_extracts_when_env_set() {
        if std::env::var("PINEX_TEST_LIVE_OCR_DOWNLOAD").as_deref() != Ok("1") {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let mgr = OcrModelManager::new(dir.path());
        let installed = mgr.download_models().await.expect("live download models");
        assert!(installed.installed);
        assert_eq!(installed.phase, OcrModelPhase::Installed);
        assert!(installed.installed_bytes > 35_000_000);
        assert!(mgr.model_dir().join(ORT_DLL_NAME).is_file());
        assert!(mgr.model_dir().join(PPOCR_V5_DET_FILENAME).is_file());
        assert!(mgr.model_dir().join(PPOCR_V5_REC_FILENAME).is_file());

        let cleared = mgr.remove_models().expect("remove after live download");
        assert!(!cleared.installed);
        assert_eq!(cleared.phase, OcrModelPhase::NotInstalled);
    }
}
