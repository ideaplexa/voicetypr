use std::path::PathBuf;
#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
use std::sync::atomic::Ordering;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::Arc;

use reqwest::Client;
use serde::Serialize;
use tauri::AppHandle;

#[cfg(test)]
use super::error::ParakeetError;
#[cfg(test)]
use super::messages::ParakeetResponse;
use super::messages::{ParakeetStreamConfig, ParakeetStreamEngine, ParakeetVocabularyTerm};
use super::sidecar::ParakeetClient;

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
mod cache;
mod catalog;
mod client_ops;
mod commands;
mod eou;
mod lifecycle;
#[cfg(target_os = "macos")]
mod light;
mod nano;
#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
pub(crate) mod recovery;
mod transcription;
#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
mod warm;
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
mod windows;
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
mod windows_preview;
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
pub(crate) use windows::WhisperBackend;

#[cfg(all(test, not(all(target_os = "windows", target_arch = "x86_64"))))]
use cache::{
    cohere_installed_size_for_install, cohere_pin_install, cohere_update_size,
    fluid_audio_model_dir, model_files_complete, CoherePinInstall,
};
#[cfg(test)]
use transcription::{diarization_cancelled, diarize_in_turn};

#[derive(Debug, Clone, Serialize)]
pub struct ParakeetModelStatus {
    pub name: String,
    pub display_name: String,
    pub size: u64,
    pub url: String,
    pub sha256: String,
    pub downloaded: bool,
    pub speed_score: u8,
    pub accuracy_score: u8,
    pub recommended: bool,
    pub engine: String,
    pub supported_languages: Vec<String>,
    pub runtime: String,
    /// Bytes of the update offered over an earlier verified download.
    pub update_size: Option<u64>,
    pub lifecycle: crate::model_lifecycle::ModelLifecycle,
    pub successor: Option<crate::model_lifecycle::ModelSuccessor>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ParakeetEouModelStatus {
    pub chunk_ms: u16,
    pub downloaded: bool,
    pub path: Option<String>,
}

const EOU_MODEL_SIZE_BYTES: u64 = 250 * 1024 * 1024;

#[derive(Debug, Clone)]
// The Windows ONNX backend reads the cancel flag, the language and the
// vocabulary (own runtime only), never `translate`.
#[cfg_attr(all(target_os = "windows", target_arch = "x86_64"), allow(dead_code))]
pub struct ParakeetTranscriptionOptions {
    pub language: Option<String>,
    pub translate: bool,
    pub custom_vocabulary: Vec<ParakeetVocabularyTerm>,
    pub cancel_flag: Option<Arc<AtomicBool>>,
    /// Time this take already spent waiting out a keep-warm before its load.
    pub warm_wait_ms: u64,
    /// Whether the caller already loaded Core ML for this take. When false
    /// (the caller skipped Core ML preload expecting the Nano Metal pilot),
    /// an eligibility flip or retirement loads Core ML before transcribing.
    pub coreml_preloaded: bool,
    pub take_generation: Option<u64>,
}

impl ParakeetTranscriptionOptions {
    pub fn new(
        language: Option<String>,
        translate: bool,
        cancel_flag: Option<Arc<AtomicBool>>,
    ) -> Self {
        Self {
            language,
            translate,
            custom_vocabulary: Vec::new(),
            cancel_flag,
            warm_wait_ms: 0,
            coreml_preloaded: true,
            take_generation: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct ParakeetVocabularyStatus {
    pub supported: bool,
    pub ready: bool,
}

pub struct ParakeetManager {
    client: ParakeetClient,
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    onnx: super::onnx::session::OnnxSession,
    root_dir: PathBuf,
    last_model_load_ms: AtomicU64,
    last_inference_ms: AtomicU64,
    last_warmup_ms: AtomicU64,
    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    real_transcription_active: AtomicBool,
    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    keep_warm: super::keep_warm::KeepWarm,
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "windows", target_arch = "x86_64")
    ))]
    nano_metal: super::nano_metal::NanoMetal,
    #[allow(dead_code)]
    http: Client,
}

#[cfg_attr(
    not(all(target_os = "windows", target_arch = "x86_64")),
    allow(dead_code)
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreloadOutcome {
    Loaded,
    Superseded,
}

impl PreloadOutcome {
    #[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
    fn for_selection(engine: Option<&str>, model: Option<&str>, expected_model: &str) -> Self {
        if super::onnx::selected_model_matches(engine, model, "parakeet", expected_model) {
            Self::Loaded
        } else {
            Self::Superseded
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct ParakeetTimingSnapshot {
    pub model_load_ms: u64,
    pub inference_ms: u64,
    pub warmup_ms: u64,
    pub total_ms: u64,
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
struct TranscriptionActiveGuard<'a>(&'a AtomicBool);

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
impl Drop for TranscriptionActiveGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

const PARAKEET_UNAVAILABLE_EVENT: &str = "parakeet-unavailable";

pub struct ParakeetStreamRequest<'a> {
    pub app: AppHandle,
    pub model_name: &'a str,
    pub language: Option<String>,
    pub sample_rate: u32,
    pub channels: u16,
    pub engine: ParakeetStreamEngine,
    pub chunk_ms: Option<u16>,
    pub config: Option<ParakeetStreamConfig>,
}

impl ParakeetManager {
    pub fn new(root_dir: PathBuf) -> Self {
        #[cfg(any(
            all(target_os = "macos", target_arch = "aarch64"),
            all(target_os = "windows", target_arch = "x86_64")
        ))]
        let nano_metal = crate::parakeet::nano_metal::NanoMetal::new(&root_dir);
        Self {
            client: ParakeetClient::new("parakeet-sidecar"),
            #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
            onnx: crate::parakeet::onnx::session::OnnxSession::new(),
            root_dir,
            last_model_load_ms: AtomicU64::new(0),
            last_inference_ms: AtomicU64::new(0),
            last_warmup_ms: AtomicU64::new(0),
            #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
            real_transcription_active: AtomicBool::new(false),
            #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
            keep_warm: Default::default(),
            #[cfg(any(
                all(target_os = "macos", target_arch = "aarch64"),
                all(target_os = "windows", target_arch = "x86_64")
            ))]
            nano_metal,
            http: Client::new(),
        }
    }

    #[allow(dead_code)]
    pub async fn shutdown(&self) {
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        self.onnx.shutdown().await;
        self.client.shutdown().await;
    }
}

#[cfg(test)]
mod tests;
