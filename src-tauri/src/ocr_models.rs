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
use reqwest::redirect::Policy as RedirectPolicy;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Maximum permitted entry count inside an ONNX Runtime wheel archive (anti zip-bomb).
const MAX_WHEEL_ENTRIES: usize = 512;

/// Maximum permitted uncompressed byte size for a single extracted ONNX Runtime DLL (64 MiB).
pub const MAX_EXTRACTED_ORT_DLL_BYTES: u64 = 64 * 1024 * 1024;

/// Maximum redirect hops followed while fetching PP-OCRv5 assets.
const MAX_OCR_DOWNLOAD_REDIRECTS: usize = 8;

const ALLOWED_OCR_EXACT_HOSTS: &[&str] = &[
    "modelscope.cn",
    "modelscope.oss-cn-beijing.aliyuncs.com",
    "pypi.tuna.tsinghua.edu.cn",
    "mirrors.tuna.tsinghua.edu.cn",
    "files.pythonhosted.org",
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

const ALLOWED_OCR_HOST_SUFFIXES: &[&str] = &[
    ".modelscope.cn",
    ".pythonhosted.org",
    ".githubusercontent.com",
];

/// Validates that an OCR model/wheel download or redirect URL uses HTTPS on an allowlisted host
/// (or loopback HTTP strictly when `allow_loopback` is enabled in unit tests).
pub fn validate_ocr_model_url(raw: &str, allow_loopback: bool) -> Result<reqwest::Url, String> {
    let url = reqwest::Url::parse(raw.trim())
        .map_err(|err| format!("invalid OCR download URL: {err}"))?;
    let host = url
        .host_str()
        .ok_or_else(|| "OCR download URL is missing a host".to_string())?
        .to_ascii_lowercase();

    if allow_loopback
        && matches!(url.scheme(), "http" | "https")
        && matches!(host.as_str(), "127.0.0.1" | "localhost" | "::1")
    {
        return Ok(url);
    }

    if url.scheme() != "https" {
        return Err("OCR download URL must use HTTPS".to_string());
    }
    let allowed = ALLOWED_OCR_EXACT_HOSTS.contains(&host.as_str())
        || ALLOWED_OCR_HOST_SUFFIXES
            .iter()
            .any(|suffix| host.ends_with(suffix));
    if !allowed {
        return Err(format!("OCR download host '{host}' is not allowlisted"));
    }
    Ok(url)
}

fn build_ocr_http_client(
    use_system_proxy: bool,
    allow_loopback: bool,
) -> Result<reqwest::Client, String> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let redirect_policy = RedirectPolicy::custom(move |attempt| {
        if attempt.previous().len() >= MAX_OCR_DOWNLOAD_REDIRECTS {
            return attempt.error("too many OCR asset redirects");
        }
        match validate_ocr_model_url(attempt.url().as_str(), allow_loopback) {
            Ok(_) => attempt.follow(),
            Err(err) => attempt.error(err),
        }
    });

    let mut builder = reqwest::Client::builder()
        .user_agent(format!("Pinex/{}", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(300))
        .redirect(redirect_policy);
    if !use_system_proxy {
        builder = builder.no_proxy();
    }
    builder
        .build()
        .map_err(|err| format!("failed to build HTTP client: {err}"))
}

async fn send_ocr_request_with_proxy_fallback(
    url: &reqwest::Url,
    allow_loopback: bool,
) -> Result<reqwest::Response, String> {
    let modes: &[bool] = if allow_loopback {
        &[false]
    } else {
        &[true, false]
    };

    let mut last_err = String::new();
    for &use_proxy in modes {
        let client = build_ocr_http_client(use_proxy, allow_loopback)?;
        match client.get(url.clone()).send().await {
            Ok(resp) => {
                if resp.status().is_success() {
                    return Ok(resp);
                }
                let status = resp.status();
                last_err = format!("HTTP status {status}");
                if status.as_u16() == 404 {
                    break;
                }
            }
            Err(err) => {
                last_err = format!("HTTP request error: {err}");
            }
        }
    }
    Err(last_err)
}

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
    max_bytes: u64,
}

const DET_SPEC: DownloadSpec = DownloadSpec {
    label: PPOCR_V5_DET_FILENAME,
    mirrors: &[
        "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv5/det/ch_PP-OCRv5_det_mobile.onnx",
        "https://modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv5/det/ch_PP-OCRv5_det_mobile.onnx",
    ],
    sha256: PPOCR_V5_DET_SHA256,
    expected_bytes: 4_819_576,
    max_bytes: 12 * 1024 * 1024,
};

const REC_SPEC: DownloadSpec = DownloadSpec {
    label: PPOCR_V5_REC_FILENAME,
    mirrors: &[
        "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv5/rec/ch_PP-OCRv5_rec_mobile.onnx",
        "https://modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv5/rec/ch_PP-OCRv5_rec_mobile.onnx",
    ],
    sha256: PPOCR_V5_REC_SHA256,
    expected_bytes: 16_631_306,
    max_bytes: 32 * 1024 * 1024,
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
    max_bytes: 40 * 1024 * 1024,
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
    max_bytes: 40 * 1024 * 1024,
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

        let mut base_offset = 0u64;

        // 1. ONNX Runtime DLLs extracted from the official Microsoft Windows wheel.
        if !self.model_dir.join(ORT_DLL_NAME).is_file() {
            let tmp_whl = self.model_dir.join(format!(".ort.{}.whl.tmp", Uuid::new_v4()));
            let dl_res = self
                .download_with_mirrors(&ORT_WHEEL_SPEC, &tmp_whl, base_offset, total_expected)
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
                .download_with_mirrors(&DET_SPEC, &tmp_det, base_offset, total_expected)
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
                .download_with_mirrors(&REC_SPEC, &tmp_rec, base_offset, total_expected)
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
                .download_single_verified(
                    url,
                    spec.label,
                    spec.sha256,
                    spec.max_bytes,
                    tmp_path,
                    base_offset,
                    total_expected,
                    false,
                )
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

    #[allow(clippy::too_many_arguments)]
    async fn download_single_verified(
        &self,
        url: &str,
        label: &str,
        expected_sha256: &str,
        max_bytes: u64,
        tmp_path: &Path,
        base_offset: u64,
        total_expected: u64,
        allow_loopback: bool,
    ) -> Result<(), String> {
        let validated_url = validate_ocr_model_url(url, allow_loopback)?;
        let resp = send_ocr_request_with_proxy_fallback(&validated_url, allow_loopback).await?;
        if let Some(content_len) = resp.content_length()
            && content_len > max_bytes
        {
            return Err(format!(
                "OCR asset {label} exceeds maximum download size ({content_len} > {max_bytes} bytes)"
            ));
        }

        let mut file = fs::File::create(tmp_path)
            .map_err(|err| format!("failed to create temp file: {err}"))?;
        let mut hasher = Sha256::new();
        let mut file_bytes = 0u64;
        let mut stream = resp.bytes_stream();

        while let Some(chunk_res) = stream.next().await {
            let chunk = chunk_res.map_err(|err| format!("stream read error: {err}"))?;
            file_bytes = file_bytes.saturating_add(chunk.len() as u64);
            if file_bytes > max_bytes {
                drop(file);
                let _ = fs::remove_file(tmp_path);
                return Err(format!(
                    "OCR asset {label} exceeded streaming byte limit ({file_bytes} > {max_bytes} bytes)"
                ));
            }
            file.write_all(&chunk)
                .map_err(|err| format!("disk write error: {err}"))?;
            hasher.update(&chunk);
            let overall = base_offset.saturating_add(file_bytes);
            self.update_status(|st| {
                st.downloaded_bytes = overall.min(total_expected);
            });
        }
        file.sync_all()
            .map_err(|err| format!("disk flush error: {err}"))?;
        drop(file);

        let digest = hex_lower(&hasher.finalize());
        if digest != expected_sha256 {
            let _ = fs::remove_file(tmp_path);
            return Err(format!(
                "SHA-256 mismatch for {label} (expected {expected_sha256}, got {digest})"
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

/// Extracts `onnxruntime.dll` and `onnxruntime_providers_shared.dll` from an ONNX Runtime wheel zip
/// using bounded streaming I/O and archive safety checks (anti zip-slip / zip-bomb).
pub(crate) fn extract_ort_dlls_from_wheel(wheel_path: &Path, target_dir: &Path) -> Result<(), String> {
    let file = fs::File::open(wheel_path)
        .map_err(|err| format!("failed to open ONNX Runtime wheel: {err}"))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|err| format!("failed to parse ONNX Runtime wheel archive: {err}"))?;

    if archive.len() > MAX_WHEEL_ENTRIES {
        return Err(format!(
            "ONNX Runtime wheel has too many entries ({} > {MAX_WHEEL_ENTRIES})",
            archive.len()
        ));
    }

    let mut extracted_core = false;
    for idx in 0..archive.len() {
        let entry = archive
            .by_index(idx)
            .map_err(|err| format!("failed to read wheel entry #{idx}: {err}"))?;
        let Ok(name_cow) = entry.name() else {
            continue;
        };
        let name = name_cow.into_owned();
        if entry.enclosed_name().is_none() {
            return Err(format!(
                "ONNX Runtime wheel entry failed path containment check: '{name}'"
            ));
        }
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
            if entry.size() > MAX_EXTRACTED_ORT_DLL_BYTES {
                return Err(format!(
                    "wheel entry {out_name} exceeds maximum size ({} > {MAX_EXTRACTED_ORT_DLL_BYTES} bytes)",
                    entry.size()
                ));
            }
            let tmp_out = target_dir.join(format!(".{out_name}.{}.tmp", Uuid::new_v4()));
            let mut out_file = fs::File::create(&tmp_out)
                .map_err(|err| format!("failed to create temp file for {out_name}: {err}"))?;
            let mut reader = entry.take(MAX_EXTRACTED_ORT_DLL_BYTES + 1);
            let mut buf = [0u8; 64 * 1024];
            let mut header = [0u8; 2];
            let mut header_filled = 0usize;
            let mut total_written = 0u64;

            loop {
                let n = reader
                    .read(&mut buf)
                    .map_err(|err| format!("failed to extract {out_name}: {err}"))?;
                if n == 0 {
                    break;
                }
                if header_filled < 2 {
                    let take = (2 - header_filled).min(n);
                    header[header_filled..header_filled + take].copy_from_slice(&buf[..take]);
                    header_filled += take;
                }
                total_written = total_written.saturating_add(n as u64);
                if total_written > MAX_EXTRACTED_ORT_DLL_BYTES {
                    drop(out_file);
                    let _ = fs::remove_file(&tmp_out);
                    return Err(format!(
                        "extracted {out_name} exceeded maximum allowed size ({MAX_EXTRACTED_ORT_DLL_BYTES} bytes)"
                    ));
                }
                out_file
                    .write_all(&buf[..n])
                    .map_err(|err| format!("failed to write {out_name}: {err}"))?;
            }
            out_file
                .sync_all()
                .map_err(|err| format!("failed to flush {out_name}: {err}"))?;
            drop(out_file);

            // Verify Windows MZ PE header before placing DLL on disk.
            if header_filled < 2 || &header != b"MZ" {
                let _ = fs::remove_file(&tmp_out);
                return Err(format!("extracted {out_name} failed PE header check"));
            }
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
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn ocr_model_url_allowlist_enforces_https_and_trusted_hosts() {
        assert!(
            validate_ocr_model_url(
                "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv5/det/ch_PP-OCRv5_det_mobile.onnx",
                false
            )
            .is_ok()
        );
        assert!(
            validate_ocr_model_url(
                "https://files.pythonhosted.org/packages/test/onnxruntime.whl",
                false
            )
            .is_ok()
        );
        assert!(
            validate_ocr_model_url(
                "https://pypi.tuna.tsinghua.edu.cn/packages/test/onnxruntime.whl",
                false
            )
            .is_ok()
        );
        assert!(validate_ocr_model_url("http://www.modelscope.cn/model.onnx", false).is_err());
        assert!(validate_ocr_model_url("https://evil.example.com/model.onnx", false).is_err());
        assert!(validate_ocr_model_url("https://modelscope.cn.evil.com/model.onnx", false).is_err());
        assert!(validate_ocr_model_url("http://127.0.0.1:8080/model.onnx", false).is_err());
        assert!(validate_ocr_model_url("http://127.0.0.1:8080/model.onnx", true).is_ok());
    }

    #[tokio::test]
    async fn loopback_download_enforces_max_bytes_and_rejects_untrusted_redirect() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mgr = OcrModelManager::new(dir.path());
        fs::create_dir_all(mgr.model_dir()).expect("mkdir");

        let valid_body = b"verified-ppocr-v5-payload";
        let valid_sha = hex_lower(&Sha256::digest(valid_body));
        let oversized_body = vec![b'X'; 4096];

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("addr");

        let server = thread::spawn(move || {
            for _ in 0..3 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut req_buf = [0u8; 2048];
                let n = stream.read(&mut req_buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&req_buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("");
                match path {
                    "/valid.onnx" => {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            valid_body.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                        let _ = stream.write_all(valid_body);
                    }
                    "/oversized.onnx" => {
                        // Send without Content-Length (Connection: close streaming) to prove
                        // the chunked streaming cap aborts before filling disk.
                        let hdr = "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n";
                        let _ = stream.write_all(hdr.as_bytes());
                        let _ = stream.write_all(&oversized_body);
                    }
                    "/evil-redirect.onnx" => {
                        let hdr = "HTTP/1.1 302 Found\r\nLocation: https://evil.example.com/hijack.onnx\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = stream.write_all(hdr.as_bytes());
                    }
                    _ => {
                        let hdr = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = stream.write_all(hdr.as_bytes());
                    }
                }
                let _ = stream.flush();
            }
        });

        let ok_tmp = mgr.model_dir().join("ok.tmp");
        mgr.download_single_verified(
            &format!("http://{addr}/valid.onnx"),
            "valid.onnx",
            &valid_sha,
            1024,
            &ok_tmp,
            0,
            1024,
            true,
        )
        .await
        .expect("valid download succeeds");
        assert_eq!(fs::read(&ok_tmp).expect("read ok"), valid_body);

        let big_tmp = mgr.model_dir().join("big.tmp");
        let big_err = mgr
            .download_single_verified(
                &format!("http://{addr}/oversized.onnx"),
                "oversized.onnx",
                &valid_sha,
                512,
                &big_tmp,
                0,
                512,
                true,
            )
            .await
            .expect_err("oversized stream must be aborted");
        assert!(
            big_err.contains("exceeded streaming byte limit"),
            "unexpected error: {big_err}"
        );
        assert!(!big_tmp.exists(), "oversized temp file must be removed");

        let redir_tmp = mgr.model_dir().join("redir.tmp");
        let redir_err = mgr
            .download_single_verified(
                &format!("http://{addr}/evil-redirect.onnx"),
                "evil-redirect.onnx",
                &valid_sha,
                1024,
                &redir_tmp,
                0,
                1024,
                true,
            )
            .await
            .expect_err("redirect to untrusted host must be rejected");
        assert!(
            redir_err.contains("not allowlisted") || redir_err.contains("HTTP request error"),
            "unexpected redirect error: {redir_err}"
        );

        let _ = server.join();
    }

    #[test]
    fn extract_ort_dlls_rejects_bad_pe_and_zip_slip() {
        let dir = tempfile::tempdir().expect("tempdir");

        let bad_pe = dir.path().join("bad_pe.whl");
        {
            let file = fs::File::create(&bad_pe).expect("create bad pe whl");
            let mut zw = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("onnxruntime/capi/onnxruntime.dll", opts)
                .expect("start dll");
            zw.write_all(b"NOT_A_PE_HEADER").expect("write");
            zw.finish().expect("finish");
        }
        let target = dir.path().join("out_bad_pe");
        fs::create_dir_all(&target).expect("mkdir");
        assert!(extract_ort_dlls_from_wheel(&bad_pe, &target).is_err());

        let slip = dir.path().join("slip.whl");
        {
            let file = fs::File::create(&slip).expect("create slip whl");
            let mut zw = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("../escape.txt", opts).expect("start slip");
            zw.write_all(b"evil").expect("write");
            zw.start_file("onnxruntime/capi/onnxruntime.dll", opts)
                .expect("start dll");
            zw.write_all(b"MZok").expect("write");
            zw.finish().expect("finish");
        }
        let target2 = dir.path().join("out_slip");
        fs::create_dir_all(&target2).expect("mkdir");
        assert!(extract_ort_dlls_from_wheel(&slip, &target2).is_err());
    }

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
