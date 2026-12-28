//! Whisper and Parakeet decoding for the remote transcription context

use crate::recording::file_jobs::TempAudio;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::transcription::engine_priority::{EnginePriority, EngineTurn, EngineUse, ENGINE};
use crate::transcription::upload_windows;
use std::time::{Duration, Instant};

use super::lan_audio::LanAudio;
use super::{RealTranscriptionContext, SharedModelState};
use crate::parakeet::messages::{ParakeetResponse, ParakeetSegment};
use crate::parakeet::ParakeetManager;
use crate::transcription::{
    TranscriptionJob, TranscriptionResult, TranscriptionSegment, TranscriptionSource,
};

/// How often a preview decode watches for cancellation or a waiting dictation.
const CANCEL_POLL: Duration = Duration::from_millis(5);

/// Makes one preview decode's cancellation flag follow both the stream's stop
/// flag and a dictation waiting for the engine. Once set, the engine's own
/// cancel-aware paths (ONNX terminate, sidecar cancel, Whisper abort) end the
/// preview promptly so it cannot hold the engine against a dictation.
struct DecodeCancel {
    flag: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    watcher: Option<std::thread::JoinHandle<()>>,
}

impl DecodeCancel {
    fn start(
        engine: &'static EnginePriority,
        external: Option<Arc<AtomicBool>>,
    ) -> Result<Self, String> {
        let initial = external
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
            || engine.dictation_pending();
        let flag = Arc::new(AtomicBool::new(initial));
        let stop = Arc::new(AtomicBool::new(false));
        let watcher_flag = Arc::clone(&flag);
        let watcher_stop = Arc::clone(&stop);
        let watcher = std::thread::Builder::new()
            .name("remote-preview-cancel".into())
            .spawn(move || {
                while !watcher_stop.load(Ordering::Relaxed) {
                    if external
                        .as_ref()
                        .is_some_and(|flag| flag.load(Ordering::Relaxed))
                        || engine.dictation_pending()
                    {
                        watcher_flag.store(true, Ordering::SeqCst);
                        return;
                    }
                    std::thread::sleep(CANCEL_POLL);
                }
            })
            .map_err(|_| "Remote preview cancellation unavailable".to_string())?;
        Ok(Self {
            flag,
            stop,
            watcher: Some(watcher),
        })
    }

    fn flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.flag)
    }
}

impl Drop for DecodeCancel {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(watcher) = self.watcher.take() {
            let _ = watcher.join();
        }
    }
}

/// The cancel flag handed to Parakeet's engine backend for a remote decode.
///
/// macOS Core ML stops a cancellation by killing and reaping its sidecar,
/// forcing a cold model reload. A preemptible preview must not pay that: it
/// finishes its own short decode and checks cancellation around it instead.
/// Windows ONNX cancels cooperatively inside its slot, so previews and every
/// dictation or upload take forward the flag on every platform.
fn parakeet_engine_cancel(
    use_case: EngineUse,
    os: &str,
    cancelled: &Arc<AtomicBool>,
) -> Option<Arc<AtomicBool>> {
    if use_case == EngineUse::Preview && os == "macos" {
        None
    } else {
        Some(Arc::clone(cancelled))
    }
}

/// Takes the engine turn for a remote decode. A preview only takes a free
/// engine and never waits; a dictation or upload window keeps its blocking
/// priority turn.
fn acquire_turn<'a>(
    engine: &'a EnginePriority,
    turn: EngineUse,
    cancel: &AtomicBool,
    decode_cancel: &AtomicBool,
) -> Result<EngineTurn<'a>, String> {
    if turn != EngineUse::Preview {
        return Ok(engine.acquire_blocking(turn));
    }
    if cancel.load(Ordering::Relaxed)
        || decode_cancel.load(Ordering::Relaxed)
        || engine.dictation_pending()
    {
        return Err("Remote preview skipped".to_string());
    }
    engine
        .try_acquire_preview()
        .ok_or_else(|| "Remote preview skipped".to_string())
}

fn parakeet_segments_to_transcription_segments(
    segments: Vec<ParakeetSegment>,
) -> Vec<TranscriptionSegment> {
    segments
        .into_iter()
        .map(|segment| TranscriptionSegment {
            text: segment.text,
            start_ms: segment.start.map(|value| (value.max(0.0) * 1000.0) as u64),
            end_ms: segment.end.map(|value| (value.max(0.0) * 1000.0) as u64),
            speaker_id: None,
        })
        .collect()
}

impl RealTranscriptionContext {
    pub(super) fn transcribe_inner(
        &self,
        audio_data: &[u8],
        spoken_language: Option<&str>,
        transcription_task: Option<&str>,
        context: Option<&str>,
        turn: EngineUse,
        cancelled: Option<Arc<AtomicBool>>,
    ) -> Result<TranscriptionResult, String> {
        let preview = turn == EngineUse::Preview;
        let fallback_cancel = AtomicBool::new(false);
        let cancel = cancelled.as_deref().unwrap_or(&fallback_cancel);
        if cancel.load(Ordering::Relaxed) {
            return Err("Remote transcription cancelled".to_string());
        }
        // A preview watches the stream's stop flag and any dictation waiting
        // for the engine; a final decode uses the stream's flag directly.
        let preview_cancel = if preview {
            Some(DecodeCancel::start(&ENGINE, cancelled.clone())?)
        } else {
            None
        };
        let decode_cancel = preview_cancel.as_ref().map_or_else(
            || {
                cancelled
                    .clone()
                    .unwrap_or_else(|| Arc::new(AtomicBool::new(false)))
            },
            DecodeCancel::flag,
        );
        if preview && decode_cancel.load(Ordering::Relaxed) {
            return Err("Remote preview skipped".to_string());
        }
        let start = Instant::now();

        // Get current engine and model info from one atomic shared-state snapshot.
        let SharedModelState {
            model_name,
            model_path,
            engine,
        } = self.shared_state.snapshot();
        let translate_to_english = transcription_task
            == Some(crate::commands::settings::TRANSCRIPTION_TASK_TRANSLATE_TO_ENGLISH);
        let job = TranscriptionJob::from_legacy_settings(
            TranscriptionSource::RemoteServer,
            engine.clone(),
            model_name.clone(),
            spoken_language.map(str::to_string),
            translate_to_english,
        );

        log::info!(
            "Starting remote transcription: {} bytes of audio, engine='{}', model='{}', context_bytes={}",
            audio_data.len(),
            engine,
            model_name,
            context.map(str::len).unwrap_or(0)
        );

        // Validate audio data is not empty
        if audio_data.is_empty() {
            return Err("Empty audio data".to_string());
        }

        // Write audio data to a temporary WAV file
        let temp_file = TempAudio::new().map_err(|_| "Failed to create temporary audio")?;

        std::fs::write(temp_file.path(), audio_data)
            .map_err(|_| "Failed to write temporary audio")?;

        let temp_path = temp_file.path().to_path_buf();

        // A LAN client's request takes the engine as a dictation does; a long
        // one (a file the client is transcribing) yields to dictations one
        // window at a time, as a local upload does. A preview only takes a free
        // engine and cancels as soon as its stream stops or a dictation waits.
        let decode = |path: &Path, context: Option<&str>| -> Result<TranscriptionResult, String> {
            Ok(match engine.as_str() {
                "parakeet" => self.transcribe_with_parakeet(
                    path,
                    &model_name,
                    &job,
                    spoken_language.map(|language| {
                        crate::commands::settings::normalize_speech_language_for_model(
                            "parakeet",
                            &model_name,
                            language,
                        )
                    }),
                    translate_to_english,
                    Arc::clone(&decode_cancel),
                    turn,
                )?,
                _ => {
                    let whisper_language = spoken_language.map(|language| {
                        crate::commands::settings::normalize_speech_language_for_model(
                            "whisper",
                            &model_name,
                            language,
                        )
                    });
                    let output = self.transcribe_with_whisper(
                        path,
                        &model_path,
                        whisper_language.as_deref(),
                        translate_to_english,
                        context,
                        Arc::clone(&decode_cancel),
                    )?;
                    TranscriptionResult::new(&job, output.raw_text)
                        .with_transcript_language(output.transcript_language)
                        .with_segments(output.segments)
                        .with_audio_duration_ms(Some(output.audio_duration_ms))
                }
            })
        };
        let LanAudio {
            windows: opened,
            normalized,
        } = LanAudio::prepare(&temp_path);
        let decode_path = normalized
            .as_ref()
            .map_or(temp_path.as_path(), TempAudio::path);
        let result = match opened {
            Ok(Some(mut windows)) => {
                let mut parts = Vec::new();
                let mut previous = String::new();
                while let Some(window) = windows.next_window(decode_cancel.as_ref())? {
                    let prompt = upload_windows::window_prompt(context, &previous);
                    let kind = if preview {
                        EngineUse::Preview
                    } else {
                        EngineUse::UploadWindow
                    };
                    let _turn = acquire_turn(&ENGINE, kind, cancel, &decode_cancel)?;
                    if cancel.load(Ordering::Relaxed) || decode_cancel.load(Ordering::Relaxed) {
                        return Err("Remote transcription cancelled".to_string());
                    }
                    let part = decode(window.audio.path(), prompt.as_deref())?;
                    previous.clone_from(&part.raw_text);
                    parts.push((window.start_ms, part));
                }
                if cancel.load(Ordering::Relaxed) || decode_cancel.load(Ordering::Relaxed) {
                    return Err("Remote transcription cancelled".to_string());
                }
                upload_windows::join(&job, parts)
            }
            Ok(None) => {
                let _turn = acquire_turn(&ENGINE, turn, cancel, &decode_cancel)?;
                if cancel.load(Ordering::Relaxed) || decode_cancel.load(Ordering::Relaxed) {
                    return Err("Remote transcription cancelled".to_string());
                }
                decode(decode_path, context)?
            }
            Err(_) => {
                let kind = if preview {
                    EngineUse::Preview
                } else {
                    upload_windows::class_of_unwindowed(decode_path)
                };
                let _turn = acquire_turn(&ENGINE, kind, cancel, &decode_cancel)?;
                if cancel.load(Ordering::Relaxed) || decode_cancel.load(Ordering::Relaxed) {
                    return Err("Remote transcription cancelled".to_string());
                }
                decode(decode_path, context)?
            }
        };

        let duration_ms = start.elapsed().as_millis() as u64;
        let result = result.with_processing_duration_ms(Some(duration_ms));

        log::info!(
            "Remote transcription completed: {} chars in {}ms using {} ({})",
            result.raw_text.len(),
            duration_ms,
            model_name,
            engine
        );

        Ok(result)
    }

    /// Transcribe using Whisper model. Call only from a blocking thread, never
    /// from an async task: Windows takes a blocking model gate and may unload ONNX.
    fn transcribe_with_whisper(
        &self,
        audio_path: &Path,
        model_path: &Path,
        spoken_language: Option<&str>,
        translate_to_english: bool,
        context: Option<&str>,
        cancelled: Arc<AtomicBool>,
    ) -> Result<crate::whisper::transcriber::WhisperTranscriptionOutput, String> {
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        let _local_model_gate = crate::parakeet::onnx::LOCAL_MODEL_GATE.blocking_lock();
        let speed_mode = self
            .app_handle
            .as_ref()
            .map(crate::commands::settings::read_whisper_speed_mode)
            .unwrap_or(crate::commands::settings::DEFAULT_WHISPER_SPEED_MODE);
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        let _reload_parakeet = self.app_handle.as_ref().and_then(|app| {
            use tauri::Manager;
            let whisper_loaded = self
                .cache
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .get_loaded(model_path, speed_mode)
                .is_some();
            app.state::<ParakeetManager>()
                .make_room_for_whisper_blocking(app, model_path, whisper_loaded)
        });
        // Get transcriber from cache (blocking lock - serializes all transcriptions)
        let transcriber = {
            let mut cache = self
                .cache
                .lock()
                .map_err(|e| format!("Failed to acquire cache lock: {}", e))?;

            cache
                .get_or_create(model_path, speed_mode)
                .map_err(|e| format!("Failed to load Whisper model: {}", e))?
        };

        log::info!("Whisper model loaded, starting transcription...");

        // Perform transcription (this can take a while)
        let cancel = Arc::clone(&cancelled);
        transcriber
            .transcribe_with_metadata_with_prompt(
                audio_path,
                spoken_language,
                translate_to_english,
                context,
                None,
                move || cancel.load(Ordering::Relaxed),
            )
            .map_err(|e| format!("Whisper transcription failed: {}", e))
    }

    /// Transcribe using Parakeet sidecar
    #[allow(clippy::too_many_arguments)]
    fn transcribe_with_parakeet(
        &self,
        audio_path: &Path,
        model_name: &str,
        job: &TranscriptionJob,
        spoken_language: Option<String>,
        translate_to_english: bool,
        cancelled: Arc<AtomicBool>,
        use_case: EngineUse,
    ) -> Result<TranscriptionResult, String> {
        if cancelled.load(Ordering::Relaxed) {
            return Err("Parakeet transcription cancelled".to_string());
        }
        let app_handle = self.app_handle.as_ref().ok_or_else(|| {
            "Parakeet transcription requires AppHandle but none was provided".to_string()
        })?;
        let engine_cancel = parakeet_engine_cancel(use_case, std::env::consts::OS, &cancelled);

        log::info!(
            "Using Parakeet engine for transcription with model '{}'",
            model_name
        );

        // Get the ParakeetManager from app state
        use tauri::Manager;
        let parakeet_manager = app_handle.state::<ParakeetManager>();

        // Clone what we need for the async block
        let app_handle_clone = app_handle.clone();
        let model_name_owned = model_name.to_string();
        let audio_path_clone = audio_path.to_path_buf();

        // Run the async Parakeet transcription in a blocking context
        // Since we're already in a sync context (ServerContext::transcribe), use block_on
        let result = tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async {
                // First, ensure the model is loaded
                let admission_loads_model = {
                    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
                    {
                        ParakeetManager::uses_pilot_admission(&app_handle_clone, &model_name_owned)
                    }
                    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
                    {
                        parakeet_manager.nano_metal_serves(&app_handle_clone, &model_name_owned)
                    }
                };
                let warm_wait_ms = parakeet_manager
                    .wait_for_warm_ms(Some(cancelled.as_ref()))
                    .await;
                if cancelled.load(Ordering::Relaxed) {
                    return Err("Parakeet transcription cancelled".to_string());
                }
                if !admission_loads_model {
                    parakeet_manager
                        .load_model_with_cancel(
                            &app_handle_clone,
                            &model_name_owned,
                            engine_cancel.clone(),
                        )
                        .await
                        .map_err(|e| format!("Failed to load Parakeet model: {}", e))?;
                }
                if cancelled.load(Ordering::Relaxed) {
                    return Err("Parakeet transcription cancelled".to_string());
                }

                // Perform transcription
                let mut options = crate::parakeet::manager::ParakeetTranscriptionOptions::new(
                    spoken_language.clone(),
                    translate_to_english,
                    engine_cancel,
                );
                options.warm_wait_ms = warm_wait_ms;
                options.coreml_preloaded = !admission_loads_model;
                let response = parakeet_manager
                    .transcribe_with_custom_vocabulary(
                        &app_handle_clone,
                        &model_name_owned,
                        audio_path_clone,
                        options,
                    )
                    .await
                    .map_err(|e| format!("Parakeet transcription failed: {}", e))?;
                if cancelled.load(Ordering::Relaxed) {
                    return Err("Parakeet transcription cancelled".to_string());
                }

                match response {
                    ParakeetResponse::Transcription {
                        text,
                        segments,
                        language,
                        duration,
                    } => Ok::<TranscriptionResult, String>(
                        TranscriptionResult::new(job, text)
                            .with_transcript_language(language)
                            .with_segments(parakeet_segments_to_transcription_segments(segments))
                            .with_audio_duration_ms(
                                duration.map(|value| (value.max(0.0) * 1000.0) as u64),
                            ),
                    ),
                    ParakeetResponse::Error { code, message, .. } => {
                        Err(format!("Parakeet error {}: {}", code, message))
                    }
                    other => Err(format!("Unexpected Parakeet response: {:?}", other)),
                }
            })
        });

        result
    }
}

#[cfg(test)]
#[path = "engines_tests.rs"]
mod tests;
