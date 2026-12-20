#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
#[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
use std::time::Duration;
use std::time::Instant;

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
use log::trace;
use log::warn;
use reqwest::Client;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use super::error::ParakeetError;
use super::messages::{
    ParakeetCommand, ParakeetResponse, ParakeetStreamConfig, ParakeetStreamEngine,
    ParakeetVocabularyTerm,
};
#[cfg(target_os = "macos")]
use super::models::get_available_models;
use super::models::{ParakeetModelDefinition, ParakeetModelKind};
use super::sidecar::{
    ParakeetClient, ParakeetStreamHandle, ParakeetStreamOpenRequest, ParakeetStreamPartial,
};
#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
use crate::utils::logger::log_performance;

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
mod warm;
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
mod windows;
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
pub(crate) use windows::WhisperBackend;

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
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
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

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
fn fluid_audio_model_dir(home: &Path, definition: &ParakeetModelDefinition) -> PathBuf {
    home.join("Library/Application Support/FluidAudio/Models")
        .join(definition.cache_subdir)
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
fn model_files_complete(model_dir: &Path, definition: &ParakeetModelDefinition) -> bool {
    let complete = |name: &str| {
        let path = model_dir.join(name);
        let needs_metadata = match definition.kind {
            ParakeetModelKind::CohereTranscribe2Nano8bit
            | ParakeetModelKind::CohereTranscribe2NanoFull => true,
            ParakeetModelKind::TdtUltra => name == "Preprocessor.mlmodelc",
            _ => return path.exists(),
        };
        let nonempty = |path: &Path| path.metadata().is_ok_and(|m| m.is_file() && m.len() > 0);
        if !name.ends_with(".mlmodelc") {
            return nonempty(&path);
        }
        [
            "analytics/coremldata.bin",
            "coremldata.bin",
            "model.mil",
            "weights/weight.bin",
        ]
        .iter()
        .all(|asset| nonempty(&path.join(asset)))
            && (!needs_metadata || nonempty(&path.join("metadata.json")))
    };
    definition
        .files
        .iter()
        .all(|file| complete(file.filename) || file.alternate.is_some_and(complete))
}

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
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    pub(crate) fn uses_pilot_admission(app: &AppHandle, model_name: &str) -> bool {
        super::onnx::own_v3::enabled(app, model_name)
    }

    pub fn new(root_dir: PathBuf) -> Self {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        let nano_metal = super::nano_metal::NanoMetal::new(&root_dir);
        Self {
            client: ParakeetClient::new("parakeet-sidecar"),
            #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
            onnx: super::onnx::session::OnnxSession::new(),
            root_dir,
            last_model_load_ms: AtomicU64::new(0),
            last_inference_ms: AtomicU64::new(0),
            last_warmup_ms: AtomicU64::new(0),
            #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
            real_transcription_active: AtomicBool::new(false),
            #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
            keep_warm: Default::default(),
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            nano_metal,
            http: Client::new(),
        }
    }

    /// Waits out a keep-warm inference already holding the sidecar, with the
    /// request's engine clock paused, until `cancel` is set.
    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    pub async fn wait_for_warm_ms(&self, cancel: Option<&AtomicBool>) -> u64 {
        crate::transcription::engine_clock::queue(self.keep_warm.wait_for_warm(cancel))
            .await
            .as_millis() as u64
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    pub async fn wait_for_warm_ms(&self, _cancel: Option<&AtomicBool>) -> u64 {
        0
    }

    pub fn latest_timing_snapshot(&self) -> ParakeetTimingSnapshot {
        let model_load_ms = self.last_model_load_ms.load(Ordering::Relaxed);
        let inference_ms = self.last_inference_ms.load(Ordering::Relaxed);
        let warmup_ms = self.last_warmup_ms.load(Ordering::Relaxed);
        ParakeetTimingSnapshot {
            model_load_ms,
            inference_ms,
            warmup_ms,
            total_ms: model_load_ms.saturating_add(inference_ms),
        }
    }

    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    fn real_transcription_busy(&self, app: &AppHandle) -> bool {
        if self.real_transcription_active.load(Ordering::SeqCst) {
            return true;
        }

        app.try_state::<crate::AppState>()
            .map(|state| {
                matches!(
                    state.get_current_state(),
                    crate::RecordingState::Starting
                        | crate::RecordingState::Recording
                        | crate::RecordingState::Stopping
                        | crate::RecordingState::Transcribing
                )
            })
            .unwrap_or(false)
    }

    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    fn mark_real_transcription_active(&self) -> TranscriptionActiveGuard<'_> {
        self.real_transcription_active.store(true, Ordering::SeqCst);
        TranscriptionActiveGuard(&self.real_transcription_active)
    }

    /// The transcribe request names its model so the sidecar decodes with it
    /// even if another job loaded a different model, or the child was respawned.
    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    pub(crate) fn transcribe_command(
        definition: &ParakeetModelDefinition,
        audio_path: &Path,
        language: Option<String>,
        translate: bool,
        custom_vocabulary: Vec<ParakeetVocabularyTerm>,
    ) -> ParakeetCommand {
        ParakeetCommand::Transcribe {
            audio_path: audio_path.to_string_lossy().to_string(),
            model_id: Some(definition.id.to_string()),
            model_version: Some(Self::model_version_for(definition).to_string()),
            language,
            translate_to_english: translate,
            prompt: None,
            use_word_timestamps: Some(true),
            chunk_duration: None,
            overlap_duration: None,
            attention: None,
            local_attention_context: None,
            custom_vocabulary: (!custom_vocabulary.is_empty()).then_some(custom_vocabulary),
        }
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub(crate) async fn transcribe_if_idle(
        &self,
        model: &str,
        path: &Path,
        language: Option<String>,
        vocabulary: Vec<ParakeetVocabularyTerm>,
        proceed: impl Fn() -> bool,
    ) -> Result<Option<ParakeetResponse>, ParakeetError> {
        let Some(definition) = self.get_model_definition(model) else {
            return Ok(None);
        };
        let command = Self::transcribe_command(definition, path, language, false, vocabulary);
        match self
            .client
            .send_when_free(&command, std::time::Duration::ZERO, proceed)
            .await
        {
            super::sidecar::SlotRun::Ran(result) => result.map(Some),
            _ => Ok(None),
        }
    }

    fn model_version_for(definition: &ParakeetModelDefinition) -> &'static str {
        match definition.kind {
            ParakeetModelKind::TdtV2 => "v2",
            ParakeetModelKind::TdtV3 => "v3",
            ParakeetModelKind::TdtUltra => "ultra",
            ParakeetModelKind::UnifiedEnglish640 => "unified_640",
            ParakeetModelKind::NemotronMultilingual1120 => "nemotron_multilingual_1120",
            ParakeetModelKind::CohereTranscribe2Nano8bit => "cohere_2_nano_8bit",
            ParakeetModelKind::CohereTranscribe2NanoFull => "cohere_2_nano_full",
        }
    }

    /// Returns available Parakeet models for the current architecture.
    ///
    /// Platform-filtered catalog: CoreML on Apple Silicon, ONNX on Windows x64.
    ///
    /// # Platform Behavior
    /// - **macOS (Apple Silicon)**: Returns all Parakeet models
    /// - **macOS (Intel)**: Returns an empty list (Parakeet requires Apple Silicon)
    /// - **Windows x64**: Returns the ONNX models (V3, Ultra) after CPU admission
    /// - **Windows ARM64/Linux**: Returns empty vector
    #[allow(clippy::needless_return)]
    pub fn list_models(&self) -> Vec<ParakeetModelStatus> {
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        {
            let root = self.onnx_root();
            return super::models::catalog_for_platform("windows", "x86_64")
                .into_iter()
                .map(|definition| ParakeetModelStatus {
                    name: definition.id.to_string(),
                    display_name: definition.display_name.to_string(),
                    size: definition.estimated_size,
                    url: super::onnx::download::model(definition.id)
                        .and_then(|model| model.page_url())
                        .unwrap_or_default(),
                    sha256: String::new(),
                    downloaded: self.is_onnx_downloaded(definition.id),
                    update_size: super::onnx::download::model(definition.id)
                        .and_then(|model| model.update_size(&root)),
                    speed_score: definition.speed_score,
                    accuracy_score: definition.accuracy_score,
                    recommended: definition.recommended,
                    engine: "parakeet".to_string(),
                    supported_languages: definition
                        .languages
                        .iter()
                        .map(|s| (*s).to_string())
                        .collect(),
                    runtime: "onnx".to_string(),
                })
                .collect();
        }
        #[cfg(not(any(
            target_os = "macos",
            all(target_os = "windows", target_arch = "x86_64")
        )))]
        {
            return vec![];
        }

        #[cfg(target_os = "macos")]
        {
            // Use get_available_models() which filters out Apple Silicon-only models on Intel
            get_available_models()
                .into_iter()
                .map(|definition| ParakeetModelStatus {
                    name: definition.id.to_string(),
                    display_name: definition.display_name.to_string(),
                    size: definition.estimated_size,
                    url: format!("https://huggingface.co/{}", definition.repo_id),
                    sha256: String::new(),
                    downloaded: self.is_model_downloaded(definition),
                    speed_score: definition.speed_score,
                    accuracy_score: definition.accuracy_score,
                    recommended: definition.recommended,
                    engine: "parakeet".to_string(),
                    supported_languages: definition
                        .languages
                        .iter()
                        .map(|language| (*language).to_string())
                        .collect(),
                    runtime: "coreml".to_string(),
                    update_size: None,
                })
                .collect()
        }
    }

    pub fn get_model_definition(
        &self,
        model_name: &str,
    ) -> Option<&'static ParakeetModelDefinition> {
        super::models::catalog_for_platform(std::env::consts::OS, std::env::consts::ARCH)
            .into_iter()
            .find(|model| model.id == model_name)
    }

    pub async fn open_stream(
        &self,
        request: ParakeetStreamRequest<'_>,
        partial_callback: impl FnMut(ParakeetStreamPartial) + Send + 'static,
    ) -> Result<ParakeetStreamHandle, String> {
        self.open_stream_for_take(request, None, partial_callback)
            .await
    }

    pub(crate) async fn open_stream_for_take(
        &self,
        request: ParakeetStreamRequest<'_>,
        generation: Option<u64>,
        partial_callback: impl FnMut(ParakeetStreamPartial) + Send + 'static,
    ) -> Result<ParakeetStreamHandle, String> {
        let ParakeetStreamRequest {
            app,
            model_name,
            language,
            sample_rate,
            channels,
            engine,
            chunk_ms,
            config,
        } = request;
        let Some(definition) = self.get_model_definition(model_name) else {
            return Err(format!("Unknown Parakeet model: {model_name}"));
        };
        if !self.is_model_downloaded(definition) {
            return Err(format!("Parakeet model is not downloaded: {model_name}"));
        }
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
        let warm = generation.is_none()
            && matches!(engine, ParakeetStreamEngine::DecodeAhead)
            && self.keep_warm.start_warm_due();
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        let warm = false;

        #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
        let active = generation.map(|generation| Self::warm_permission(app.clone(), generation));
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        let active: Option<super::sidecar::StreamActive> = {
            let _ = generation;
            None
        };
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
        let app_for_rewarm = app.clone();
        let stream = self
            .client
            .open_stream(
                ParakeetStreamOpenRequest {
                    app,
                    model_id: definition.id.to_string(),
                    model_version: Some(Self::model_version_for(definition).to_string()),
                    language,
                    sample_rate,
                    channels,
                    engine,
                    chunk_ms,
                    config,
                    warm,
                    active: active.clone(),
                },
                partial_callback,
            )
            .await
            .map_err(|error| error.to_string())?;
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
        if let (ParakeetStreamEngine::DecodeAhead, Some(active)) = (engine, active) {
            self.spawn_stream_rewarm(&app_for_rewarm, stream.warmer(), active);
        }
        Ok(stream)
    }

    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    pub fn model_dir(&self, model_name: &str) -> PathBuf {
        self.root_dir.join(model_name)
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    fn onnx_root(&self) -> PathBuf {
        self.root_dir
            .parent()
            .unwrap_or(&self.root_dir)
            .join("parakeet-onnx")
    }

    /// A folder verified at the current revision or at an earlier one both count.
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    pub fn is_onnx_downloaded(&self, model_name: &str) -> bool {
        super::onnx::download::model(model_name).is_some_and(|model| {
            model.installed(&self.onnx_root()) != super::onnx::download::Installed::Missing
        })
    }

    /// Check if a Parakeet model is available.
    /// FluidAudio stores models in ~/Library/Application Support/FluidAudio/Models/<repo-folder>/.
    #[cfg_attr(
        all(target_os = "windows", target_arch = "x86_64"),
        allow(clippy::needless_return)
    )]
    pub fn is_model_downloaded(&self, definition: &ParakeetModelDefinition) -> bool {
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        {
            return self.is_onnx_downloaded(definition.id);
        }
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
        {
            let Some(home) = dirs::home_dir() else {
                return false;
            };

            let fluid_audio_model_path = fluid_audio_model_dir(&home, definition);
            let complete = model_files_complete(&fluid_audio_model_path, definition);

            if complete {
                trace!("Found complete FluidAudio model for {}", definition.id);
            }

            complete
        }
    }

    pub async fn download_model(
        &self,
        app: &AppHandle,
        model_name: &str,
        cancel_flag: Option<Arc<AtomicBool>>,
        mut progress_callback: impl FnMut(u64, u64, Option<String>) + Send + 'static,
    ) -> Result<(), String> {
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        {
            let _ = app;
            let Some(model) = super::onnx::download::model(model_name) else {
                return Err("This Parakeet model is not available on Windows.".into());
            };
            let cancel = cancel_flag.unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
            let root = self.onnx_root();
            let directory = model.directory(&root);
            let unload_cancel = Arc::clone(&cancel);
            return super::onnx::download::download_published(
                model,
                &self.http,
                &root,
                &super::onnx::MODEL_OPERATION_LOCK,
                &super::onnx::LOCAL_MODEL_GATE,
                self.onnx.unload_if_holding(&directory, &unload_cancel),
                cancel,
                move |downloaded, total| progress_callback(downloaded, total, None),
            )
            .await;
        }
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
        {
            let Some(definition) = self.get_model_definition(model_name) else {
                return Err(format!("Unknown Parakeet model: {model_name}"));
            };

            // For Swift sidecar, delegate download to FluidAudio
            // Send load_model command which triggers download in Swift
            let version = Self::model_version_for(definition);

            let command = ParakeetCommand::LoadModel {
                model_id: definition.id.to_string(),
                model_version: Some(version.to_string()),
                force_download: Some(true),
                local_path: None,
                cache_dir: None,
                precision: "bf16".to_string(),
                attention: "full".to_string(),
                local_attention_context: 256,
                chunk_duration: Some(120.0),
                overlap_duration: Some(15.0),
                eager_unload: Some(false),
            };

            // Send to sidecar and let it handle the download
            let estimated_size = definition.estimated_size;
            let mut last_downloaded = 0;
            match self
                .send_command_with_progress_and_cancel(
                    app,
                    &command,
                    cancel_flag.clone(),
                    |progress, phase| {
                        let progress = progress.clamp(0.0, 1.0) as f64;
                        let downloaded = (estimated_size as f64 * progress).round() as u64;
                        last_downloaded = downloaded;
                        progress_callback(downloaded, estimated_size, phase.map(str::to_string));
                    },
                )
                .await
            {
                Ok(ParakeetResponse::Status {
                    loaded_model: Some(id),
                    ..
                }) if id == definition.id => {
                    if cancel_flag
                        .as_ref()
                        .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed))
                    {
                        let _ = self.delete_model(app, model_name).await;
                        return Err("Cancelled by user".to_string());
                    }

                    // Download/load completed for the requested version
                    if last_downloaded < estimated_size {
                        progress_callback(
                            estimated_size,
                            estimated_size,
                            Some("complete".to_string()),
                        );
                    }
                    Ok(())
                }
                Ok(ParakeetResponse::Status {
                    loaded_model: Some(other_id),
                    ..
                }) => Err(format!(
                    "Sidecar loaded '{}' but '{}' was requested",
                    other_id, definition.id
                )),
                Ok(ParakeetResponse::Ok { .. }) => {
                    Err("Unexpected OK without status payload".to_string())
                }
                Ok(ParakeetResponse::Error { code, message, .. }) => {
                    Err(format!("Failed to download model: {}: {}", code, message))
                }
                Err(e) => Err(format!("Failed to communicate with sidecar: {}", e)),
                _ => Err("Unexpected response from sidecar".to_string()),
            }
        }
    }

    pub async fn eou_model_status(
        &self,
        app: &AppHandle,
        chunk_ms: u16,
    ) -> Result<ParakeetEouModelStatus, ParakeetError> {
        match self
            .send_command(app, &ParakeetCommand::EouModelStatus { chunk_ms })
            .await?
        {
            ParakeetResponse::EouModelStatus {
                chunk_ms,
                downloaded,
                path,
            } => Ok(ParakeetEouModelStatus {
                chunk_ms,
                downloaded,
                path,
            }),
            ParakeetResponse::Error { code, message, .. } => {
                Err(ParakeetError::SidecarError { code, message })
            }
            other => Err(ParakeetError::SidecarError {
                code: "unexpected_response".to_string(),
                message: format!("Unexpected EOU status response: {:?}", other),
            }),
        }
    }

    pub async fn download_eou_model(
        &self,
        app: &AppHandle,
        chunk_ms: u16,
        mut progress_callback: impl FnMut(u64, u64, Option<String>) + Send + 'static,
    ) -> Result<(), String> {
        let mut last_downloaded = 0;
        match self
            .send_command_with_progress_and_cancel(
                app,
                &ParakeetCommand::DownloadEouModel { chunk_ms },
                None,
                |progress, phase| {
                    let progress = progress.clamp(0.0, 1.0) as f64;
                    let downloaded = (EOU_MODEL_SIZE_BYTES as f64 * progress).round() as u64;
                    last_downloaded = downloaded;
                    progress_callback(downloaded, EOU_MODEL_SIZE_BYTES, phase.map(str::to_string));
                },
            )
            .await
        {
            Ok(ParakeetResponse::Ok { .. }) => {
                if last_downloaded < EOU_MODEL_SIZE_BYTES {
                    progress_callback(
                        EOU_MODEL_SIZE_BYTES,
                        EOU_MODEL_SIZE_BYTES,
                        Some("complete".to_string()),
                    );
                }
                Ok(())
            }
            Ok(ParakeetResponse::Error { code, message, .. }) => {
                Err(format!("Failed to download EOU model: {code}: {message}"))
            }
            Ok(other) => Err(format!("Unexpected EOU download response: {other:?}")),
            Err(error) => Err(format!("Failed to communicate with sidecar: {error}")),
        }
    }

    // Unused since decode-ahead replaced EOU for live preview (plan 051); returns
    // with the EOU activation path when upstream FluidAudio fixes empty transcripts.
    #[allow(dead_code)]
    pub async fn warmup_eou(&self, app: &AppHandle, chunk_ms: u16) -> Result<(), ParakeetError> {
        match self
            .send_command(app, &ParakeetCommand::WarmupEou { chunk_ms })
            .await?
        {
            ParakeetResponse::Warmed { warmed: true, .. } => Ok(()),
            ParakeetResponse::Warmed { error, .. } => Err(ParakeetError::SidecarError {
                code: "eou_warmup_failed".to_string(),
                message: error.unwrap_or_else(|| "EOU warmup failed".to_string()),
            }),
            ParakeetResponse::Error { code, message, .. } => {
                Err(ParakeetError::SidecarError { code, message })
            }
            other => Err(ParakeetError::SidecarError {
                code: "unexpected_response".to_string(),
                message: format!("Unexpected EOU warmup response: {:?}", other),
            }),
        }
    }

    pub async fn delete_model(&self, app: &AppHandle, model_name: &str) -> Result<(), String> {
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        {
            let _ = app;
            let Some(model) = super::onnx::download::model(model_name) else {
                return Err("This Parakeet model is not available on Windows.".into());
            };
            let root = self.onnx_root();
            let directory = model.directory(&root);
            return super::onnx::download::delete(
                &super::onnx::MODEL_OPERATION_LOCK,
                &super::onnx::LOCAL_MODEL_GATE,
                &root,
                model,
                self.onnx
                    .unload_if_holding(&directory, &AtomicBool::new(false)),
            )
            .await;
        }
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
        {
            let Some(definition) = self.get_model_definition(model_name) else {
                return Err(format!("Unknown Parakeet model: {model_name}"));
            };

            let version = Self::model_version_for(definition);

            // Send delete_model command to Swift sidecar to remove FluidAudio cached files
            let command = ParakeetCommand::DeleteModel {
                model_id: Some(definition.id.to_string()),
                model_version: Some(version.to_string()),
            };

            match self.send_command(app, &command).await {
                Ok(ParakeetResponse::Ok { .. }) | Ok(ParakeetResponse::Status { .. }) => {
                    // Successfully deleted
                }
                Ok(ParakeetResponse::Error { code, message, .. }) => {
                    return Err(format!("Failed to delete model: {}: {}", code, message));
                }
                Err(e) => {
                    return Err(format!("Failed to communicate with sidecar: {}", e));
                }
                _ => {
                    // Unexpected response but continue
                }
            }

            // Remove our tracking directory if it exists (from old Python implementation)
            let model_dir = self.model_dir(definition.id);
            if model_dir.exists() {
                std::fs::remove_dir_all(&model_dir)
                    .map_err(|e| format!("Failed to delete old model directory: {}", e.kind()))?;
            }

            Ok(())
        }
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    pub async fn unload_onnx(&self) {
        self.onnx.unload().await;
    }

    #[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
    async fn lock_local_model_gate_with_cancel<'a>(
        gate: &'a tokio::sync::Mutex<()>,
        cancel: &AtomicBool,
    ) -> Result<tokio::sync::MutexGuard<'a, ()>, ParakeetError> {
        crate::transcription::engine_clock::queue(async {
            loop {
                if cancel.load(Ordering::SeqCst) {
                    return Err(ParakeetError::Unavailable("Transcription cancelled".into()));
                }
                tokio::select! {
                    guard = gate.lock() => {
                        if cancel.load(Ordering::SeqCst) {
                            return Err(ParakeetError::Unavailable("Transcription cancelled".into()));
                        }
                        return Ok(guard);
                    }
                    _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                }
            }
        })
        .await
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    fn is_selected_onnx(app: &AppHandle, model_name: &str) -> bool {
        use tauri_plugin_store::StoreExt;
        app.store("settings").ok().is_some_and(|store| {
            let engine = store
                .get("current_model_engine")
                .and_then(|v| v.as_str().map(str::to_owned));
            let model = store
                .get("current_model")
                .and_then(|v| v.as_str().map(str::to_owned));
            PreloadOutcome::for_selection(engine.as_deref(), model.as_deref(), model_name)
                == PreloadOutcome::Loaded
        })
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    async fn load_onnx_locked(
        &self,
        app: &AppHandle,
        directory: PathBuf,
        cancel: Arc<AtomicBool>,
        remote_cache: Option<Arc<std::sync::Mutex<crate::whisper::cache::TranscriberCache>>>,
    ) -> Result<(), ParakeetError> {
        // Callers hold LOCAL_MODEL_GATE. Recheck terminal exit admission after
        // that wait, before evicting caches or constructing a native model.
        self.onnx
            .ensure_not_shutdown()
            .map_err(ParakeetError::Unavailable)?;
        if cancel.load(Ordering::SeqCst) {
            return Err(ParakeetError::Unavailable("Transcription cancelled".into()));
        }
        // Already loaded: a take or reload reuses it and leaves Whisper alone
        // while the memory margin is still free.
        let cold = !self.onnx.is_loaded(&directory);
        if super::onnx::resident::parakeet_load_evicts_whisper(
            cold,
            super::onnx::resident::available_memory(),
        ) {
            if let Some(cache) = app
                .try_state::<tauri::async_runtime::Mutex<crate::whisper::cache::TranscriberCache>>()
            {
                cache.lock().await.clear();
            }
            if let Some(cache) = remote_cache {
                let _ = tokio::task::spawn_blocking(move || {
                    cache
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .clear();
                })
                .await;
            }
            if let Some(gpu) = app.try_state::<crate::whisper::gpu_sidecar::GpuSidecarClient>() {
                gpu.abort_active_process().await;
            }
        }
        use crate::utils::stop_stages::{self, Mark};
        let start = Instant::now();
        if cold {
            stop_stages::mark(Mark::ModelLoadStart);
        }
        let load = self.onnx.load(directory, cancel).await;
        if cold {
            stop_stages::mark(Mark::ModelLoadEnd);
        }
        load.map_err(ParakeetError::Unavailable)?;
        let elapsed_ms = start.elapsed().as_millis() as u64;
        self.last_model_load_ms.store(elapsed_ms, Ordering::Relaxed);
        if cold {
            super::onnx::resident::note_cold_load(super::onnx::resident::ColdLoad {
                ms: elapsed_ms,
                after_whisper: self.onnx.restore().loaded(),
            });
        }
        Ok(())
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    pub async fn preload_selected_onnx(
        &self,
        app: &AppHandle,
        model_name: &str,
    ) -> Result<PreloadOutcome, ParakeetError> {
        if Self::is_selected_onnx(app, model_name) {
            self.stage_published_pilot(app, model_name).await;
        }
        let _gate = super::onnx::LOCAL_MODEL_GATE.lock().await;
        let remote_cache = crate::remote::lifecycle::remote_whisper_cache_handle();
        if !Self::is_selected_onnx(app, model_name) {
            return Ok(PreloadOutcome::Superseded);
        }
        if Self::uses_pilot_admission(app, model_name) {
            self.onnx.reset_pilot_fallback();
        }
        let load_result = self
            .preload_windows_locked(
                app,
                model_name,
                Arc::new(AtomicBool::new(false)),
                remote_cache,
            )
            .await;
        if !Self::is_selected_onnx(app, model_name) {
            self.onnx.unload().await;
            return Ok(PreloadOutcome::Superseded);
        }
        load_result?;
        Ok(PreloadOutcome::Loaded)
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    fn onnx_model_dir(&self, model_name: &str) -> Result<PathBuf, ParakeetError> {
        let Some(model) = super::onnx::download::model(model_name) else {
            return Err(ParakeetError::Unavailable(
                "This Parakeet model is not available on Windows.".into(),
            ));
        };
        let root = self.onnx_root();
        if model.installed(&root) == super::onnx::download::Installed::Missing {
            return Err(ParakeetError::Unavailable(
                "Parakeet model files are missing or incomplete. Download the model again.".into(),
            ));
        }
        Ok(model.directory(&root))
    }

    /// True while a model load runs in the sidecar (a cold one is the Neural Engine compile).
    pub fn is_loading_model(&self) -> bool {
        self.client.is_loading_model()
    }

    pub async fn load_model(&self, app: &AppHandle, model_name: &str) -> Result<(), ParakeetError> {
        self.load_model_with_cancel(app, model_name, None).await
    }

    pub async fn load_model_with_cancel(
        &self,
        app: &AppHandle,
        model_name: &str,
        cancel_flag: Option<Arc<AtomicBool>>,
    ) -> Result<(), ParakeetError> {
        let result = self
            .load_model_with_cancel_inner(app, model_name, cancel_flag)
            .await;
        match result {
            Ok(()) => super::preload::loaded_after_failure(app, model_name),
            Err(_) => crate::telemetry::capture_model_load_failure(model_name),
        }
        result
    }

    // Windows returns early from a cfg block; other platforms fall through.
    #[cfg_attr(
        all(target_os = "windows", target_arch = "x86_64"),
        allow(clippy::needless_return)
    )]
    async fn load_model_with_cancel_inner(
        &self,
        app: &AppHandle,
        model_name: &str,
        cancel_flag: Option<Arc<AtomicBool>>,
    ) -> Result<(), ParakeetError> {
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        {
            let cancel = cancel_flag.unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
            let _gate =
                Self::lock_local_model_gate_with_cancel(&super::onnx::LOCAL_MODEL_GATE, &cancel)
                    .await?;
            let remote_cache = crate::remote::lifecycle::remote_whisper_cache_handle();
            return self
                .preload_windows_locked(app, model_name, cancel, remote_cache)
                .await;
        }
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
        {
            // One model resident: wait for any in-flight Nano Metal take, stop
            // its worker, and hold the Nano Metal session lock across Core ML's
            // LoadModel so no pilot take can spawn concurrently (lock order:
            // nano_metal.session -> sidecar slot).
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            let _nano_guard = self
                .nano_metal
                .lock_for_coreml_load(cancel_flag.as_deref())
                .await
                .ok_or_else(|| ParakeetError::Unavailable("Transcription cancelled".into()))?;
            self.load_model_coreml_inner(app, model_name, cancel_flag)
                .await
        }
    }

    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    fn load_model_command(definition: &ParakeetModelDefinition) -> ParakeetCommand {
        let version = Self::model_version_for(definition);
        ParakeetCommand::LoadModel {
            model_id: definition.id.to_string(),
            model_version: Some(version.to_string()),
            force_download: Some(false),
            local_path: None,
            cache_dir: None,
            precision: "bf16".into(),
            attention: "local".into(),
            local_attention_context: 256,
            chunk_duration: Some(120.0),
            overlap_duration: Some(15.0),
            eager_unload: Some(false),
        }
    }

    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    async fn load_model_coreml_inner(
        &self,
        app: &AppHandle,
        model_name: &str,
        cancel_flag: Option<Arc<AtomicBool>>,
    ) -> Result<(), ParakeetError> {
        let load_start = Instant::now();
        let Some(definition) = self.get_model_definition(model_name) else {
            return Err(ParakeetError::SpawnError(format!(
                "Unknown Parakeet model: {model_name}"
            )));
        };
        if !self.is_model_downloaded(definition) {
            return Err(ParakeetError::SidecarError {
                code: "model_not_downloaded".to_string(),
                message: format!("Parakeet model is not downloaded: {model_name}"),
            });
        }

        let version = Self::model_version_for(definition);
        let command = Self::load_model_command(definition);
        let response = self
            .send_command_with_progress_and_cancel(app, &command, cancel_flag, |_, _| {})
            .await?;
        let result =
            super::sidecar::validate_load_response(&response, definition.id, Some(version));
        if result.is_ok() {
            let elapsed_ms = load_start.elapsed().as_millis() as u64;
            self.last_model_load_ms.store(elapsed_ms, Ordering::Relaxed);
            log_performance(
                "PARAKEET_MODEL_LOAD",
                elapsed_ms,
                Some(&format!("model={model_name}")),
            );
            self.model_loaded_for_keep_warm(app);
        }
        result
    }

    // Windows returns early from a cfg block; other platforms fall through.
    #[cfg_attr(
        all(target_os = "windows", target_arch = "x86_64"),
        allow(clippy::needless_return)
    )]
    pub async fn warmup(&self, app: &AppHandle) -> Result<Option<u64>, ParakeetError> {
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        {
            let _ = app;
            return Ok(None);
        }
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
        {
            if self.real_transcription_busy(app) {
                log::info!("Skipping Parakeet warmup because recording/transcription is active");
                return Ok(None);
            }

            let warmup_start = Instant::now();
            match self.send_command(app, &ParakeetCommand::Warmup {}).await? {
                ParakeetResponse::Warmed { warmed, ms, error } => {
                    let elapsed_ms = if ms == 0 {
                        warmup_start.elapsed().as_millis() as u64
                    } else {
                        ms
                    };
                    log_performance(
                        "PARAKEET_WARMUP",
                        elapsed_ms,
                        Some(&format!("warmed={warmed}")),
                    );
                    if warmed {
                        self.last_warmup_ms.store(elapsed_ms, Ordering::Relaxed);
                        Ok(Some(elapsed_ms))
                    } else {
                        log::warn!(
                            "Parakeet warmup did not complete: {}",
                            error.unwrap_or_else(|| "unknown warmup error".to_string())
                        );
                        Ok(None)
                    }
                }
                ParakeetResponse::Error { code, message, .. } => {
                    log::warn!("Parakeet warmup failed: {code}: {message}");
                    Ok(None)
                }
                other => Err(ParakeetError::SidecarError {
                    code: "unexpected_response".to_string(),
                    message: format!("Unexpected warmup response: {:?}", other),
                }),
            }
        }
    }

    pub fn vocabulary_status_from_response(
        response: &ParakeetResponse,
    ) -> Option<ParakeetVocabularyStatus> {
        match response {
            ParakeetResponse::Status {
                custom_vocabulary_supported,
                custom_vocabulary_ready,
                ..
            } => Some(ParakeetVocabularyStatus {
                supported: *custom_vocabulary_supported,
                ready: *custom_vocabulary_ready,
            }),
            _ => None,
        }
    }

    pub async fn status(&self, app: &AppHandle) -> Result<ParakeetResponse, ParakeetError> {
        self.send_command(app, &ParakeetCommand::Status {}).await
    }

    // Windows returns early from a cfg block; other platforms fall through.
    #[cfg_attr(
        all(target_os = "windows", target_arch = "x86_64"),
        allow(clippy::needless_return)
    )]
    pub async fn download_ctc_models(
        &self,
        app: &AppHandle,
    ) -> Result<ParakeetResponse, ParakeetError> {
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        {
            let _ = app;
            return Err(ParakeetError::Unavailable(
                "Parakeet CTC vocabulary is unavailable on Windows.".into(),
            ));
        }
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
        self.send_command(app, &ParakeetCommand::DownloadCtcModels {})
            .await
    }

    pub async fn transcribe(
        &self,
        app: &AppHandle,
        model_name: &str,
        audio_path: PathBuf,
        language: Option<String>,
        translate: bool,
        cancel_flag: Option<Arc<AtomicBool>>,
    ) -> Result<ParakeetResponse, ParakeetError> {
        self.transcribe_with_custom_vocabulary(
            app,
            model_name,
            audio_path,
            ParakeetTranscriptionOptions::new(language, translate, cancel_flag),
        )
        .await
    }

    // Windows returns early from a cfg block; other platforms fall through.
    #[cfg_attr(
        all(target_os = "windows", target_arch = "x86_64"),
        allow(clippy::needless_return)
    )]
    pub async fn transcribe_with_custom_vocabulary(
        &self,
        app: &AppHandle,
        model_name: &str,
        audio_path: PathBuf,
        options: ParakeetTranscriptionOptions,
    ) -> Result<ParakeetResponse, ParakeetError> {
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        {
            return self
                .transcribe_windows(app, model_name, audio_path, options)
                .await;
        }
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
        {
            let Some(definition) = self.get_model_definition(model_name) else {
                return Err(ParakeetError::SpawnError(format!(
                    "Unknown Parakeet model: {model_name}"
                )));
            };
            let _active_guard = self.mark_real_transcription_active();
            let warm_wait_ms = options
                .warm_wait_ms
                .saturating_add(self.wait_for_warm_ms(options.cancel_flag.as_deref()).await);
            if let Some(generation) = options.take_generation {
                crate::commands::dictation_telemetry::stage(
                    generation,
                    crate::commands::dictation_telemetry::Stage::EngineWait,
                    warm_wait_ms,
                );
            }
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            let (result, elapsed_ms) = {
                let serving = self.nano_metal_serves(app, model_name);
                let pilot_start = Instant::now();
                let pilot = self
                    .nano_metal
                    .take_or_load(
                        serving,
                        true,
                        model_name,
                        &audio_path,
                        options.language.as_deref(),
                        options.cancel_flag.as_deref(),
                        || self.unload_coreml_before_nano_metal(options.cancel_flag.as_deref()),
                        || async { Ok(()) },
                    )
                    .await;
                if let Some(result) = pilot {
                    let elapsed_ms = pilot_start.elapsed().as_millis() as u64;
                    if let Some(generation) = options.take_generation {
                        crate::commands::dictation_telemetry::stage(
                            generation,
                            crate::commands::dictation_telemetry::Stage::Inference,
                            elapsed_ms,
                        );
                    }
                    if let Ok(ParakeetResponse::Transcription { duration, .. }) = &result {
                        if let Some(generation) = options.take_generation {
                            crate::commands::dictation_telemetry::engine_reload(
                                generation,
                                super::keep_warm::TakeReload::classify(
                                    warm_wait_ms,
                                    elapsed_ms,
                                    duration.unwrap_or(0.0),
                                ),
                            );
                        }
                        self.last_inference_ms.store(elapsed_ms, Ordering::Relaxed);
                    }
                    return result;
                }
                // Hold `nano_metal.session` across the atomic Core ML
                // check-load-transcribe slot hold (lock order: session -> sidecar)
                // so neither a pilot take nor any concurrent sidecar command can
                // unload or swap the child between load verification and transcribe.
                let _coreml_guard = self
                    .nano_metal
                    .lock_for_coreml_load(options.cancel_flag.as_deref())
                    .await
                    .ok_or_else(|| ParakeetError::Unavailable("Transcription cancelled".into()))?;
                let load_command = Self::load_model_command(definition);
                let command = Self::transcribe_command(
                    definition,
                    &audio_path,
                    options.language,
                    options.translate,
                    options.custom_vocabulary,
                );
                let ensured = self
                    .client
                    .send_transcribe_ensuring_loaded(
                        app,
                        model_name,
                        &load_command,
                        !options.coreml_preloaded,
                        || self.is_model_downloaded(definition),
                        &command,
                        options.cancel_flag,
                    )
                    .await;
                match ensured.load_phase {
                    super::sidecar::CoremlLoadPhase::Loaded(load_elapsed_ms) => {
                        if let Some(generation) = options.take_generation {
                            crate::commands::dictation_telemetry::stage(
                                generation,
                                crate::commands::dictation_telemetry::Stage::EngineLoad,
                                load_elapsed_ms,
                            );
                        }
                        self.last_model_load_ms
                            .store(load_elapsed_ms, Ordering::Relaxed);
                        log_performance(
                            "PARAKEET_MODEL_LOAD",
                            load_elapsed_ms,
                            Some(&format!("model={model_name}")),
                        );
                        let sidecar_still_loaded = ensured.response.is_ok()
                            || matches!(
                                &ensured.response,
                                Err(ParakeetError::SidecarError { code, .. })
                                    if code != "cancelled" && code != "model_not_loaded"
                            );
                        if sidecar_still_loaded {
                            self.model_loaded_for_keep_warm(app);
                        }
                        super::preload::loaded_after_failure(app, model_name);
                    }
                    super::sidecar::CoremlLoadPhase::Failed => {
                        crate::telemetry::capture_model_load_failure(model_name);
                    }
                    super::sidecar::CoremlLoadPhase::Skipped => {}
                }
                let response = Self::map_spawn_error(app, ensured.response);
                (response, ensured.inference_ms)
            };
            #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
            let (result, elapsed_ms) = {
                let inference_start = Instant::now();
                let command = Self::transcribe_command(
                    definition,
                    &audio_path,
                    options.language,
                    options.translate,
                    options.custom_vocabulary,
                );
                let response = self
                    .send_command_with_progress_and_cancel(
                        app,
                        &command,
                        options.cancel_flag,
                        |_, _| {},
                    )
                    .await;
                (response, inference_start.elapsed().as_millis() as u64)
            };
            if let Some(generation) = options.take_generation {
                crate::commands::dictation_telemetry::stage(
                    generation,
                    crate::commands::dictation_telemetry::Stage::Inference,
                    elapsed_ms,
                );
            }
            if let Ok(ParakeetResponse::Transcription { duration, .. }) = &result {
                if let Some(generation) = options.take_generation {
                    crate::commands::dictation_telemetry::engine_reload(
                        generation,
                        super::keep_warm::TakeReload::classify(
                            warm_wait_ms,
                            elapsed_ms,
                            duration.unwrap_or(0.0),
                        ),
                    );
                }
                self.last_inference_ms.store(elapsed_ms, Ordering::Relaxed);
                self.keep_warm.used();
                log_performance(
                    "PARAKEET_INFERENCE",
                    elapsed_ms,
                    Some(&format!("model={model_name}")),
                );
                Self::log_take_reload(
                    model_name,
                    warm_wait_ms,
                    elapsed_ms,
                    duration.unwrap_or(0.0),
                );
            }
            result
        }
    }

    /// Speaker labels for an upload. Setting `cancel` stops it: a wait for the
    /// engine gives up, and a running diarization stops its sidecar.
    pub async fn diarize(
        &self,
        app: &AppHandle,
        audio_path: PathBuf,
        cancel: Arc<AtomicBool>,
    ) -> Result<ParakeetResponse, ParakeetError> {
        let command = ParakeetCommand::Diarize {
            audio_path: audio_path.to_string_lossy().to_string(),
        };
        let stop = cancel.clone();
        diarize_in_turn(
            &crate::transcription::engine_priority::ENGINE,
            move || stop.load(Ordering::Relaxed),
            || self.send_command_with_progress_and_cancel(app, &command, Some(cancel), |_, _| {}),
        )
        .await
    }

    /// Best-effort Local Light unload for delivery. It never spawns the
    /// sidecar and never unloads the transcription model; a busy sidecar is
    /// left to its ordinary idle unload rather than blocking transcription.
    #[cfg(target_os = "macos")]
    pub async fn unload_light(&self) -> bool {
        match self
            .client
            .send_when_free(
                &ParakeetCommand::LightUnload {},
                std::time::Duration::from_secs(2),
                || true,
            )
            .await
        {
            super::sidecar::SlotRun::NoChild => true,
            super::sidecar::SlotRun::Ran(Ok(ParakeetResponse::Ok { .. })) => true,
            super::sidecar::SlotRun::Ran(Err(error)) => {
                !matches!(error, ParakeetError::SidecarError { .. })
            }
            super::sidecar::SlotRun::Ran(Ok(_))
            | super::sidecar::SlotRun::Busy
            | super::sidecar::SlotRun::Closed => false,
        }
    }

    /// Local Light's tagger probabilities as `(punct, case)`, row-major per
    /// token, or `None` while the sidecar loads the model in the background.
    /// Starts the sidecar whatever the selected engine, never raises the
    /// Parakeet unavailable notice, and skips a request whose take gave up
    /// while it waited for the sidecar.
    #[cfg(target_os = "macos")]
    pub async fn light_probs(
        &self,
        app: &AppHandle,
        model_path: PathBuf,
        input_ids: Vec<u32>,
        idle_seconds: u64,
        abandoned: &AtomicBool,
    ) -> Result<Option<(Vec<f32>, Vec<f32>)>, ParakeetError> {
        use base64::{engine::general_purpose, Engine as _};
        let tokens = input_ids.len();
        let command = ParakeetCommand::LightTag {
            model_path: model_path.to_string_lossy().into_owned(),
            input_ids,
            idle_seconds,
        };
        let floats = |encoded: &str| -> Result<Vec<f32>, ParakeetError> {
            let bytes = general_purpose::STANDARD
                .decode(encoded)
                .map_err(|_| ParakeetError::InvalidResponse)?;
            Ok(bytes
                .chunks_exact(4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .collect())
        };
        match self
            .client
            .send_unless_abandoned(app, &command, abandoned)
            .await?
        {
            ParakeetResponse::LightProbs {
                tokens: replied,
                punct_b64,
                case_b64,
            } if replied == tokens => Ok(Some((floats(&punct_b64)?, floats(&case_b64)?))),
            ParakeetResponse::LightWarming {} => Ok(None),
            _ => Err(ParakeetError::InvalidResponse),
        }
    }

    /// Check if the Parakeet sidecar is healthy and can respond to commands
    #[allow(dead_code)]
    pub async fn health_check(&self, app: &AppHandle) -> Result<bool, ParakeetError> {
        match self.send_command(app, &ParakeetCommand::Status {}).await {
            Ok(ParakeetResponse::Status { .. }) => Ok(true),
            Ok(_) => Ok(true), // Any successful response is good
            Err(e) => {
                warn!("Parakeet sidecar health check failed: {:?}", e);
                Err(e)
            }
        }
    }

    /// The Nano Metal pilot's worker serves this model under the current
    /// settings: Core ML is not loaded for it ahead of time, only on the
    /// pilot's first fallback. The language is the one a desktop take sends.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub(crate) fn nano_metal_serves<R: tauri::Runtime>(
        &self,
        app: &tauri::AppHandle<R>,
        model_name: &str,
    ) -> bool {
        use tauri_plugin_store::StoreExt;
        let Ok(store) = app.store("settings") else {
            return false;
        };
        let stored = store
            .get("speech_language")
            .or_else(|| store.get("language"))
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_else(|| "en".to_owned());
        // An empty choice sends no language (Core ML detects it).
        let language = (!stored.is_empty()).then(|| {
            crate::commands::speech_language::language_for_source(
                app, "parakeet", model_name, &stored,
            )
        });
        self.nano_metal.serves(
            crate::commands::settings::load_own_nano_metal(&store),
            model_name,
            language.as_deref(),
        )
    }

    /// Stops the pilot's worker on the bounded exit path; a model or setting
    /// change is not a fallback, so the worker starts again once it serves.
    /// Returns `true` if a resident worker was stopped.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub(crate) async fn release_nano_metal(&self) -> bool {
        self.nano_metal.release().await
    }

    /// Unloads any resident Core ML model while `nano_metal.session` is already
    /// held, waiting for an in-flight Core ML operation to release the sidecar
    /// slot rather than skipping when busy (lock order: session -> sidecar).
    /// Returns `Ok(true)` if Core ML was unloaded or its sidecar retired,
    /// `Ok(false)` if no Core ML sidecar was running, or `Err(())` if cancelled
    /// or still busy past the wait budget.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    async fn unload_coreml_before_nano_metal(
        &self,
        cancel: Option<&AtomicBool>,
    ) -> Result<bool, ()> {
        let active = || !cancel.is_some_and(|flag| flag.load(Ordering::SeqCst));
        match self
            .client
            .send_when_free(
                &ParakeetCommand::UnloadModel {},
                std::time::Duration::from_secs(30),
                active,
            )
            .await
        {
            super::sidecar::SlotRun::NoChild => Ok(false),
            super::sidecar::SlotRun::Ran(Ok(_)) | super::sidecar::SlotRun::Ran(Err(_)) => {
                self.keep_warm.model_unloaded();
                Ok(true)
            }
            super::sidecar::SlotRun::Busy | super::sidecar::SlotRun::Closed => Err(()),
        }
    }

    /// One model resident: a Core ML model the sidecar still holds (a download,
    /// another model's preload) goes. Never spawns the sidecar or waits on it.
    /// Acquires `nano_metal.session` non-blockingly first so an idle unload
    /// never races between a Core ML take's load check and its sidecar slot.
    /// Returns `true` if a Core ML model was actually unloaded.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub(crate) async fn unload_coreml_if_idle(&self) -> bool {
        let Some(_session) = self.nano_metal.try_lock_session() else {
            return false;
        };
        let unloaded = self
            .client
            .send_when_free(
                &ParakeetCommand::UnloadModel {},
                std::time::Duration::ZERO,
                || true,
            )
            .await;
        match unloaded {
            super::sidecar::SlotRun::NoChild => false,
            super::sidecar::SlotRun::Ran(Ok(_)) | super::sidecar::SlotRun::Ran(Err(_)) => {
                self.keep_warm.model_unloaded();
                true
            }
            super::sidecar::SlotRun::Busy | super::sidecar::SlotRun::Closed => false,
        }
    }

    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    pub(crate) fn nano_metal_serves<R: tauri::Runtime>(
        &self,
        _app: &tauri::AppHandle<R>,
        _model_name: &str,
    ) -> bool {
        false
    }

    /// Exit teardown for the Nano Metal pilot's worker; runs beside the
    /// in-process model cache clear, before analytics shut down.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub async fn shutdown_nano_metal(&self) {
        self.nano_metal.shutdown().await;
    }

    #[allow(dead_code)]
    pub async fn shutdown(&self) {
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        self.onnx.shutdown().await;
        self.client.shutdown().await;
    }

    #[cfg_attr(
        all(target_os = "windows", target_arch = "x86_64"),
        allow(clippy::needless_return)
    )]
    fn friendly_spawn_message(details: &str) -> String {
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        {
            let _ = details;
            return "Parakeet is unavailable on this Windows system. Try downloading the model again or choose another engine.".to_string();
        }
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
        {
            format!(
                "Parakeet is unavailable. Please reinstall Voicetypr or remove the quarantine flag by running `xattr -dr com.apple.quarantine /Applications/Voicetypr.app`. Details: {}",
                details
            )
        }
    }

    fn emit_unavailable(app: &AppHandle, message: &str) {
        if let Err(err) = app.emit(PARAKEET_UNAVAILABLE_EVENT, message.to_string()) {
            warn!("Failed to emit Parakeet unavailable event: {err:?}");
        }
    }

    fn map_spawn_error(
        app: &AppHandle,
        result: Result<ParakeetResponse, ParakeetError>,
    ) -> Result<ParakeetResponse, ParakeetError> {
        match result {
            Ok(response) => Ok(response),
            Err(ParakeetError::SpawnError(details)) => {
                let message = Self::friendly_spawn_message(&details);
                Self::emit_unavailable(app, &message);
                Err(ParakeetError::Unavailable(message))
            }
            Err(err) => Err(err),
        }
    }

    async fn send_command(
        &self,
        app: &AppHandle,
        command: &ParakeetCommand,
    ) -> Result<ParakeetResponse, ParakeetError> {
        Self::map_spawn_error(app, self.client.send(app, command).await)
    }

    async fn send_command_with_progress_and_cancel<F>(
        &self,
        app: &AppHandle,
        command: &ParakeetCommand,
        cancel_flag: Option<Arc<AtomicBool>>,
        progress_callback: F,
    ) -> Result<ParakeetResponse, ParakeetError>
    where
        F: FnMut(f32, Option<&str>),
    {
        Self::map_spawn_error(
            app,
            self.client
                .send_with_progress_and_cancel(app, command, cancel_flag, progress_callback)
                .await,
        )
    }
}

/// Speaker labels for an upload: whole-file work, run in the engine's turn
/// after any dictation waiting for it.
async fn diarize_in_turn<F, Fut>(
    engine: &crate::transcription::engine_priority::EnginePriority,
    should_cancel: impl Fn() -> bool,
    request: F,
) -> Result<ParakeetResponse, ParakeetError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<ParakeetResponse, ParakeetError>>,
{
    let Some(_turn) = engine
        .acquire(
            crate::transcription::engine_priority::EngineUse::UploadWindow,
            should_cancel,
        )
        .await
    else {
        return Err(diarization_cancelled());
    };
    request().await
}

fn diarization_cancelled() -> ParakeetError {
    ParakeetError::SidecarError {
        code: "cancelled".to_string(),
        message: "Cancelled by user".to_string(),
    }
}

#[cfg(test)]
mod tests {
    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    use super::{fluid_audio_model_dir, model_files_complete};
    use super::{ParakeetManager, PreloadOutcome};
    use crate::parakeet::models::AVAILABLE_MODELS;
    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    use std::fs;
    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    use tempfile::TempDir;

    /// A stand-in sidecar diarization: runs until its cancel flag is set,
    /// then stops, as the sidecar does by stopping its process.
    async fn sidecar_until_cancelled(
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<super::ParakeetResponse, super::ParakeetError> {
        while !cancel.load(std::sync::atomic::Ordering::Relaxed) {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        Err(super::diarization_cancelled())
    }

    fn test_engine() -> &'static crate::transcription::engine_priority::EnginePriority {
        Box::leak(Box::new(
            crate::transcription::engine_priority::EnginePriority::new(),
        ))
    }

    fn engine_is_free(engine: &crate::transcription::engine_priority::EnginePriority) -> bool {
        use futures_util::FutureExt;
        engine
            .acquire(
                crate::transcription::engine_priority::EngineUse::Dictation,
                || true,
            )
            .now_or_never()
            .flatten()
            .is_some()
    }

    #[tokio::test(start_paused = true)]
    async fn cancelling_a_running_diarization_stops_it_promptly_and_frees_the_engine() {
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = cancel.clone();
        let engine = test_engine();

        let diarize = super::diarize_in_turn(
            engine,
            move || flag.load(std::sync::atomic::Ordering::Relaxed),
            || sidecar_until_cancelled(cancel.clone()),
        );
        tokio::pin!(diarize);
        assert!(futures_util::poll!(&mut diarize).is_pending());
        assert!(!engine_is_free(engine));
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let result = tokio::time::timeout(std::time::Duration::from_secs(1), diarize)
            .await
            .expect("the running diarization did not stop on cancel");

        assert!(result.is_err());
        assert!(engine_is_free(engine));
    }

    #[tokio::test(start_paused = true)]
    async fn a_diarization_waiting_for_the_engine_stops_waiting_on_cancel() {
        let engine = test_engine();
        let dictation = engine
            .acquire(
                crate::transcription::engine_priority::EngineUse::Dictation,
                || false,
            )
            .await
            .unwrap();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ran = std::sync::atomic::AtomicBool::new(false);

        let diarize = super::diarize_in_turn(
            engine,
            || cancel.load(std::sync::atomic::Ordering::Relaxed),
            || async {
                ran.store(true, std::sync::atomic::Ordering::SeqCst);
                Err(super::diarization_cancelled())
            },
        );
        tokio::pin!(diarize);
        assert!(futures_util::poll!(&mut diarize).is_pending());
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let result = tokio::time::timeout(std::time::Duration::from_secs(1), diarize)
            .await
            .expect("the wait for the engine did not stop on cancel");

        assert!(result.is_err());
        assert!(!ran.load(std::sync::atomic::Ordering::SeqCst));
        drop(dictation);
    }

    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    #[test]
    fn transcribe_names_the_same_model_as_its_load() {
        for definition in AVAILABLE_MODELS.iter() {
            let command = ParakeetManager::transcribe_command(
                definition,
                std::path::Path::new("take.wav"),
                None,
                false,
                Vec::new(),
            );
            let json = serde_json::to_value(&command).unwrap();
            assert_eq!(json["type"], "transcribe");
            assert_eq!(json["model_id"], definition.id);
            assert_eq!(
                json["model_version"],
                ParakeetManager::model_version_for(definition)
            );
        }
    }

    #[test]
    fn switched_selection_skips_preload_without_a_failure() {
        let model = "parakeet-tdt-0.6b-v3";
        assert_eq!(
            PreloadOutcome::for_selection(Some("parakeet"), Some(model), model),
            PreloadOutcome::Loaded
        );
        assert_eq!(
            PreloadOutcome::for_selection(Some("whisper"), Some("base"), model),
            PreloadOutcome::Superseded
        );
        assert_eq!(
            PreloadOutcome::for_selection(Some("parakeet"), Some("other"), model),
            PreloadOutcome::Superseded
        );
    }

    #[tokio::test(start_paused = true)]
    async fn cancelled_wait_for_local_model_gate_returns_promptly() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::Duration;

        let gate = tokio::sync::Mutex::new(());
        let held = gate.lock().await;
        let cancel = AtomicBool::new(false);
        let waiter = ParakeetManager::lock_local_model_gate_with_cancel(&gate, &cancel);
        tokio::pin!(waiter);

        assert!(futures_util::poll!(&mut waiter).is_pending());
        cancel.store(true, Ordering::SeqCst);
        let result = tokio::time::timeout(Duration::from_millis(250), waiter)
            .await
            .expect("cancelled waiter must not wait for the held gate");
        assert_eq!(result.unwrap_err().to_string(), "Transcription cancelled");
        drop(held);
    }

    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    #[test]
    fn fluid_audio_model_dir_matches_fluidaudio_cache_shape() {
        let temp = TempDir::new().expect("temp dir");

        for definition in AVAILABLE_MODELS.iter() {
            assert_eq!(
                fluid_audio_model_dir(temp.path(), definition),
                temp.path()
                    .join("Library/Application Support/FluidAudio/Models")
                    .join(definition.cache_subdir)
            );
        }
    }

    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    #[test]
    fn model_files_complete_rejects_partial_cache() {
        let temp = TempDir::new().expect("temp dir");
        let definition = &AVAILABLE_MODELS[0];
        let model_dir = temp.path().join(definition.id);
        fs::create_dir_all(&model_dir).expect("model dir");
        fs::create_dir_all(model_dir.join(definition.files[0].filename)).expect("one model file");

        assert!(!model_files_complete(&model_dir, definition));
    }

    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    #[test]
    fn model_files_complete_accepts_required_files() {
        let temp = TempDir::new().expect("temp dir");
        let definition = &AVAILABLE_MODELS[0];
        let model_dir = temp.path().join(definition.id);
        fs::create_dir_all(&model_dir).expect("model dir");

        for file in definition.files {
            let path = model_dir.join(file.filename);
            if file.filename.ends_with(".mlmodelc") {
                fs::create_dir_all(path).expect("model package");
            } else {
                fs::write(path, b"{}").expect("model asset");
            }
        }

        assert!(model_files_complete(&model_dir, definition));
    }

    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    #[test]
    fn pinned_coreml_cache_waits_for_the_last_bundle_file() {
        for (id, encoder) in [
            ("cohere-transcribe-2-nano-8bit", "cohere_encoder.mlmodelc"),
            ("cohere-transcribe-2-nano-full", "cohere_encoder.mlmodelc"),
            ("parakeet-ultra", "Encoder.mlmodelc"),
        ] {
            let definition = AVAILABLE_MODELS.iter().find(|m| m.id == id).unwrap();
            let temp = TempDir::new().unwrap();
            let root = temp.path();
            for file in definition.files {
                let path = root.join(file.filename);
                if file.filename.ends_with(".mlmodelc") {
                    fs::create_dir_all(path.join("analytics")).unwrap();
                    fs::create_dir_all(path.join("weights")).unwrap();
                    for asset in [
                        "analytics/coremldata.bin",
                        "coremldata.bin",
                        "model.mil",
                        "weights/weight.bin",
                    ] {
                        fs::write(path.join(asset), b"data").unwrap();
                    }
                    if file.filename.starts_with("cohere_")
                        || file.filename == "Preprocessor.mlmodelc"
                    {
                        fs::write(path.join("metadata.json"), b"{}").unwrap();
                    }
                } else {
                    fs::write(path, b"{}").unwrap();
                }
            }
            let weights = root.join(encoder).join("weights/weight.bin");
            let partial = weights.with_extension("bin.partial");
            fs::rename(&weights, &partial).unwrap();
            assert!(!model_files_complete(root, definition), "{id} interrupted");
            fs::rename(&partial, &weights).unwrap();
            assert!(model_files_complete(root, definition), "{id} complete");
            fs::write(&weights, []).unwrap();
            assert!(!model_files_complete(root, definition), "{id} empty");
        }
    }

    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    #[test]
    fn nemotron_is_complete_with_either_encoder() {
        let definition = AVAILABLE_MODELS
            .iter()
            .find(|model| {
                model.kind == crate::parakeet::models::ParakeetModelKind::NemotronMultilingual1120
            })
            .expect("Nemotron model");

        for encoder in ["encoder.mlmodelc", "encoder_v2.mlmodelc"] {
            let temp = TempDir::new().expect("temp dir");
            let model_dir = temp.path().join(definition.id);
            fs::create_dir_all(&model_dir).expect("model dir");
            for file in definition.files {
                let name = if file.filename == "encoder.mlmodelc" {
                    encoder
                } else {
                    file.filename
                };
                let path = model_dir.join(name);
                if name.ends_with(".mlmodelc") {
                    fs::create_dir_all(path).expect("model package");
                } else {
                    fs::write(path, b"{}").expect("model asset");
                }
            }
            assert!(model_files_complete(&model_dir, definition), "{encoder}");
        }

        let temp = TempDir::new().expect("temp dir");
        let model_dir = temp.path().join(definition.id);
        fs::create_dir_all(&model_dir).expect("model dir");
        for file in definition.files {
            if file.filename != "encoder.mlmodelc" {
                fs::create_dir_all(model_dir.join(file.filename)).expect("model file");
            }
        }
        assert!(!model_files_complete(&model_dir, definition));
    }

    #[test]
    fn native_models_use_distinct_sidecar_versions() {
        let unified = AVAILABLE_MODELS
            .iter()
            .find(|model| model.id == "parakeet-unified-640ms")
            .expect("Unified model");
        assert_eq!(ParakeetManager::model_version_for(unified), "unified_640");

        let multilingual = AVAILABLE_MODELS
            .iter()
            .find(|model| model.id == "nemotron-multilingual-1120ms")
            .expect("Nemotron model");
        assert_eq!(
            ParakeetManager::model_version_for(multilingual),
            "nemotron_multilingual_1120"
        );
    }
}
