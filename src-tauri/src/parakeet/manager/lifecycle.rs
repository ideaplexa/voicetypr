#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
#[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
use std::time::Duration;
use std::time::Instant;

use tauri::{AppHandle, Manager};

use crate::parakeet::error::ParakeetError;
#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
use crate::parakeet::messages::{ParakeetCommand, ParakeetResponse};
#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
use crate::utils::logger::log_performance;

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
use super::PreloadOutcome;
#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
use super::TranscriptionActiveGuard;
use super::{ParakeetManager, ParakeetTimingSnapshot};

impl ParakeetManager {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    pub(crate) fn uses_pilot_admission(app: &AppHandle, model_name: &str) -> bool {
        crate::parakeet::onnx::own_v3::enabled(app, model_name)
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
    pub(super) fn real_transcription_busy(&self, app: &AppHandle) -> bool {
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
    pub(super) fn mark_real_transcription_active(&self) -> TranscriptionActiveGuard<'_> {
        self.real_transcription_active.store(true, Ordering::SeqCst);
        TranscriptionActiveGuard(&self.real_transcription_active)
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    pub async fn unload_onnx(&self) {
        self.onnx.unload().await;
    }

    #[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
    pub(super) async fn lock_local_model_gate_with_cancel<'a>(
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
    pub(super) async fn load_onnx_locked(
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
        // One model resident: an idle Nano worker goes before ONNX loads. The
        // gate keeps a Nano take from running meanwhile.
        if cold {
            self.nano_metal.release().await;
        }
        if crate::parakeet::onnx::resident::parakeet_load_evicts_whisper(
            cold,
            crate::parakeet::onnx::resident::available_memory(),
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
            crate::parakeet::onnx::resident::note_cold_load(
                crate::parakeet::onnx::resident::ColdLoad {
                    ms: elapsed_ms,
                    after_whisper: self.onnx.restore().loaded(),
                },
            );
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
        let _gate = crate::parakeet::onnx::LOCAL_MODEL_GATE.lock().await;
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
    pub(super) fn onnx_model_dir(&self, model_name: &str) -> Result<PathBuf, ParakeetError> {
        let Some(model) = crate::parakeet::onnx::download::model(model_name) else {
            return Err(ParakeetError::Unavailable(
                "This Parakeet model is not available on Windows.".into(),
            ));
        };
        let root = self.onnx_root();
        if model.installed(&root) == crate::parakeet::onnx::download::Installed::Missing {
            return Err(ParakeetError::Unavailable(
                "Parakeet model files are missing or incomplete. Download the model again.".into(),
            ));
        }
        Ok(model.directory(&root))
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub(crate) fn needs_recording_load(&self, model: &str) -> bool {
        self.get_model_definition(model).is_some_and(|definition| {
            !self.is_loading_model()
                && self
                    .client
                    .needs_recording_load(definition.id, Self::model_version_for(definition))
                && self.is_model_downloaded(definition)
        })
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
            Ok(()) => crate::parakeet::preload::loaded_after_failure(app, model_name),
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
            let _gate = Self::lock_local_model_gate_with_cancel(
                &crate::parakeet::onnx::LOCAL_MODEL_GATE,
                &cancel,
            )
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
        let result = crate::parakeet::sidecar::validate_load_response(
            &response,
            definition.id,
            Some(version),
        );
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
}
