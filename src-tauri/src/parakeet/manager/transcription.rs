#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
use std::time::Instant;

use tauri::AppHandle;

use crate::parakeet::error::ParakeetError;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
use crate::parakeet::messages::ParakeetVocabularyTerm;
use crate::parakeet::messages::{ParakeetCommand, ParakeetResponse};
#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
use crate::utils::logger::log_performance;

use super::{ParakeetManager, ParakeetTranscriptionOptions};

impl ParakeetManager {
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
            crate::parakeet::sidecar::SlotRun::Ran(result) => result.map(Some),
            _ => Ok(None),
        }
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
            let low = crate::parakeet::models::is_v3_family(model_name)
                && low_speech_probability(&audio_path).await;
            let make_command = |language, translate, terms| {
                let mut command =
                    Self::transcribe_command(definition, &audio_path, language, translate, terms);
                if let ParakeetCommand::Transcribe {
                    low_speech_probability,
                    ..
                } = &mut command
                {
                    *low_speech_probability = low;
                }
                command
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
                                crate::parakeet::keep_warm::TakeReload::classify(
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
                let command = make_command(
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
                    crate::parakeet::sidecar::CoremlLoadPhase::Loaded(load_elapsed_ms) => {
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
                        crate::parakeet::preload::loaded_after_failure(app, model_name);
                    }
                    crate::parakeet::sidecar::CoremlLoadPhase::Failed => {
                        crate::telemetry::capture_model_load_failure(model_name);
                    }
                    crate::parakeet::sidecar::CoremlLoadPhase::Skipped => {}
                }
                let response = Self::map_spawn_error(app, ensured.response);
                (response, ensured.inference_ms)
            };
            #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
            let (result, elapsed_ms) = {
                let inference_start = Instant::now();
                let command = make_command(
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
                        crate::parakeet::keep_warm::TakeReload::classify(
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
}

/// Speaker labels for an upload: whole-file work, run in the engine's turn
/// after any dictation waiting for it.
pub(super) async fn diarize_in_turn<F, Fut>(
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

pub(super) fn diarization_cancelled() -> ParakeetError {
    ParakeetError::SidecarError {
        code: "cancelled".to_string(),
        message: "Cancelled by user".to_string(),
    }
}

/// Reuse pre-gain evidence for a take. File and CLI requests have no recording
/// preparation, so measure their WAV once off the async runtime.
#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
async fn low_speech_probability(path: &std::path::Path) -> bool {
    if let Ok(low) = crate::audio::normalizer::TAKE_LOW_SPEECH.try_with(|low| *low) {
        return low;
    }
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || {
        use crate::audio::silero_vad::{analyze, BUDGET};
        let _lease = crate::audio::vad_shadow::admit_native()?;
        let file = std::fs::File::open(path).ok()?;
        analyze(file, BUDGET).low_speech_probability()
    })
    .await
    .ok()
    .flatten()
    .unwrap_or(false)
}
