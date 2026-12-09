use super::file_transcription_cancel::FILE_TRANSCRIPTION_CANCELLED;
use super::normalized_audio::{normalize_upload_audio, NormalizedTempFile};
use crate::recording::island::{
    self, plan_translation_failure, polish_was_guarded, recovery_for_failure,
    validate_recording_license, DesktopWritingSuccessPlan, Note, PolishReason, RecoveryKind,
};
use crate::recording::queue::{
    keep_in_order, keep_silent_in_order, refuse_missing_engine, settle_in_order,
};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as AtomicOrdering};
use tauri::{AppHandle, Emitter, Manager, Runtime, State};

use super::recording_runtime::RecordingRuntime;
use crate::ai::error::{user_facing_message, AiProviderError};
use crate::audio::recorder::{AudioRecorder, RecordingReadiness, STOP_POST_ROLL};
use crate::audio::silence_detector::SilenceDetectorEvent;
use crate::audio::speech_evidence::{
    classify_speech_evidence, SpeechEvidenceAttempt, SpeechEvidenceOutcome,
};
use crate::audio::stream_tap::{StreamTapSink, StreamTapSinkFactory};
use crate::cloud_stt::common::SttError;
use crate::commands::dictation_telemetry::{
    dictation_engine_from_id, dictation_transport, DictationCompletionGuard,
};
use crate::commands::settings::{
    get_settings, normalize_final_text_language, normalize_transcription_task,
    resolve_pill_indicator_mode, task_uses_translate_to_english, Settings,
    TRANSCRIPTION_TASK_TRANSCRIBE,
};
use crate::license::LicenseState;
use crate::media::MediaPauseController;
use crate::parakeet::messages::{ParakeetResponse, ParakeetStreamConfig, ParakeetStreamEngine};
use crate::parakeet::sidecar::ParakeetStreamHandle;
use crate::parakeet::ParakeetManager;
use crate::provider_capabilities::ProviderEngine;
use crate::recording::finalizer::TakeFinalizer;
use crate::recording::take::TakeId;
use crate::remote::client::{
    self, timeout_ms_for_wav_file, RemoteClientError, RemoteServerConnection,
    TranscriptionRequest as RemoteTranscriptionRequest, TranscriptionSource as RemoteTimeoutSource,
};
use crate::remote::settings::RemoteSettings;
use crate::state::app_state::update_recording_state_for;
use crate::transcription::error::{TranscriptionError, TranscriptionErrorCode};
use crate::transcription::executor::{
    ensure_cloud_task_supported, transcribe_with_app, watchdog_budget_for,
};
use crate::transcription::request::{
    AudioFormatHint, CancellationToken, CleanupPolicy, EngineSelection, QueueWait, RequestContext,
    TimeoutPolicy, TranscriptionAudio, TranscriptionRequest,
};
use crate::transcription::stream::{
    StreamSessionGate, TranscriptionStreamEvent, TRANSCRIPTION_STREAM_EVENT,
};
use crate::transcription::{
    TranscriptionJob, TranscriptionResult, TranscriptionSource, TranscriptionWord,
};
use crate::utils::logger::*;
#[cfg(debug_assertions)]
use crate::utils::system_monitor;
use crate::whisper::manager::WhisperManager;
use crate::{emit_to_window, update_recording_state, AppState, RecordingMode, RecordingState};
use cpal::traits::{DeviceTrait, HostTrait};
use once_cell::sync::Lazy;
use serde_json;
use std::panic::{RefUnwindSafe, UnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::async_runtime::{Mutex as AsyncMutex, RwLock as AsyncRwLock};
use tauri_plugin_store::StoreExt;
use uuid::Uuid;

pub(crate) use crate::transcription::engines::*;

/// Global media pause controller for pausing/resuming system media during recording
static MEDIA_CONTROLLER: Lazy<MediaPauseController> = Lazy::new(MediaPauseController::new);

/// Restore any output device the media pause controller muted before the
/// application exits (macOS mute layer). Player pause state is untouched.
#[cfg(target_os = "macos")]
pub fn cleanup_media_pause_on_exit() {
    MEDIA_CONTROLLER.cleanup_on_exit();
}

/// Monotonically increasing recording-generation counter. `start_recording`
/// bumps it to open a new generation; a transcription task captures the value
/// at spawn time and rejects its own result when the generation has advanced
/// beneath it (a newer recording started). This is the backbone that prevents
/// a prior generation's cancelled/stale transcription from being delivered
/// under a newer recording, even after `start_recording` clears the global
/// cancellation flag for its own attempt. SeqCst keeps the bump (start),
/// capture (stop/spawn) and check (deliver) linearizable.
static RECORDING_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Generation-keyed handoff of the cloud WS-final text from the (detached)
/// stream-tap worker to the transcription task. The tap worker resolves the oneshot
/// when its WS finalize completes; the transcription task awaits it
/// ([`take_cloud_ws_final`]) to take WS authority before falling back to REST-on-WAV.
/// A map, NOT a single slot (Codex 043b finding): a delayed older task must only ever
/// remove ITS OWN generation's entry — never consume-and-discard a newer recording's
/// receiver. Older entries are pruned when a new recording registers (generations are
/// monotonic, so anything older is stale and its delivery is discarded anyway).
/// Each entry records the provider that streamed it, so a mid-recording provider
/// switch can never hand one provider's text to another provider's task.
type CloudWsFinalMap = std::collections::HashMap<
    u64,
    (
        crate::cloud_stt::CloudProvider,
        tokio::sync::oneshot::Receiver<Result<String, SttError>>,
    ),
>;
static CLOUD_WS_FINAL: Lazy<Mutex<CloudWsFinalMap>> =
    Lazy::new(|| Mutex::new(std::collections::HashMap::new()));

struct ParakeetPreviewStreamSink {
    app: AppHandle,
    handle: ParakeetStreamHandle,
    session_id: u64,
    revision: Arc<AtomicU64>,
    gate: Arc<Mutex<StreamSessionGate>>,
    started: Instant,
}

impl ParakeetPreviewStreamSink {
    fn next_revision(&self) -> u64 {
        self.revision.fetch_add(1, AtomicOrdering::SeqCst) + 1
    }

    fn emit(&self, event: TranscriptionStreamEvent) {
        emit_stream_event(&self.app, &self.gate, event);
    }
}

impl StreamTapSink for ParakeetPreviewStreamSink {
    fn send_frame(&mut self, samples: &[i16]) {
        if let Err(error) = self.handle.send_chunk(samples) {
            log::warn!("Failed to enqueue Parakeet stream audio chunk: {}", error);
        }
    }

    // Preview only (batch is authoritative), so RT frame drops don't matter here.
    fn finalize(&mut self, _dropped_frames: u64) -> Option<String> {
        match tauri::async_runtime::block_on(self.handle.finalize()) {
            Ok(text) => {
                log_performance(
                    "PARAKEET_STREAM_FINAL",
                    self.started.elapsed().as_millis() as u64,
                    Some("source=preview"),
                );
                self.emit(TranscriptionStreamEvent::Final {
                    session_id: self.session_id,
                    revision: self.next_revision(),
                    text: text.clone(),
                });
                Some(text)
            }
            Err(error) => {
                self.emit(TranscriptionStreamEvent::Error {
                    session_id: self.session_id,
                    revision: self.next_revision(),
                    error: error.to_string(),
                });
                log::warn!("Parakeet stream finalization failed: {}", error);
                None
            }
        }
    }

    fn cancel(&mut self) {
        self.handle.cancel();
        self.emit(TranscriptionStreamEvent::Cancelled {
            session_id: self.session_id,
            revision: self.next_revision(),
        });
    }
}

fn emit_stream_event(
    app: &AppHandle,
    gate: &Arc<Mutex<StreamSessionGate>>,
    event: TranscriptionStreamEvent,
) {
    let admitted = gate
        .lock()
        .map(|mut gate| gate.admit(&event))
        .unwrap_or(crate::transcription::stream::Admit::StaleSession);
    if !matches!(admitted, crate::transcription::stream::Admit::Accept) {
        log::debug!("Dropping stale Parakeet stream event: {:?}", admitted);
        return;
    }
    if let Err(error) = emit_to_window(app, "pill", TRANSCRIPTION_STREAM_EVENT, event) {
        log::warn!("Failed to emit Parakeet stream event: {}", error);
    }
}

/// Pure eligibility gate for [`build_parakeet_stream_sink_factory`], extracted so
/// the regular-mode-with-dev-flags regression — the missing `!live_preview_mode`
/// guard that let SlidingWindow produce a garbled preview — is unit-testable
/// without an `AppHandle<Wry>`. Mirrors the inline guards on the Whisper/Soniox/
/// Deepgram factories (all include `live_preview_mode`).
fn parakeet_preview_sink_eligible(
    streaming_tap_enabled: bool,
    streaming_engine_enabled: bool,
    live_preview_mode: bool,
    config: &RecordingConfig,
) -> bool {
    streaming_tap_enabled
        && streaming_engine_enabled
        && live_preview_mode
        && cfg!(target_os = "macos")
        && config.current_engine == "parakeet"
        && !config.current_model.is_empty()
}

/// The live-preview engine for a sidecar model; `None` for a model that has
/// no streaming decode (Cohere Transcribe 2), which then dictates without one.
/// TDT uses decode-ahead because FluidAudio's EOU path is still unreliable.
/// Native streaming models use their own stateful managers and built-in
/// punctuation/capitalization.
fn parakeet_stream_engine_for_model(model_name: &str) -> Option<ParakeetStreamEngine> {
    if !crate::parakeet::models::model_streams(model_name) {
        return None;
    }
    Some(match model_name {
        "parakeet-unified-640ms" => ParakeetStreamEngine::UnifiedEnglish,
        "nemotron-multilingual-1120ms" => ParakeetStreamEngine::NemotronMultilingual,
        _ => ParakeetStreamEngine::DecodeAhead,
    })
}

fn build_parakeet_stream_sink_factory(
    app: &AppHandle,
    config: &RecordingConfig,
    streaming_tap_enabled: bool,
    streaming_engine_enabled: bool,
    live_preview_mode: bool,
    recording_generation: u64,
) -> Option<StreamTapSinkFactory> {
    if !parakeet_preview_sink_eligible(
        streaming_tap_enabled,
        streaming_engine_enabled,
        live_preview_mode,
        config,
    ) {
        return None;
    }
    let stream_engine = parakeet_stream_engine_for_model(&config.current_model)?;

    let app = app.clone();
    let model_name = config.current_model.clone();
    let language = (!config.speech_language.is_empty()).then(|| {
        super::speech_language::language_for_source(
            &app,
            &config.current_engine,
            &config.current_model,
            &config.speech_language,
        )
    });
    Some(Arc::new(move |sample_rate, channels| {
        let app_for_stream = app.clone();
        let model_name_for_stream = model_name.clone();
        let language_for_stream = language.clone();
        let gate = Arc::new(Mutex::new(StreamSessionGate::new(recording_generation)));
        let revision = Arc::new(AtomicU64::new(0));
        let committed = Arc::new(Mutex::new(String::new()));
        let first_partial_logged = Arc::new(AtomicBool::new(false));
        let first_confirmed_logged = Arc::new(AtomicBool::new(false));
        let started = Instant::now();

        let callback_app = app_for_stream.clone();
        let callback_gate = gate.clone();
        let callback_revision = revision.clone();
        let callback_committed = committed.clone();
        let callback_first_partial_logged = first_partial_logged.clone();
        let callback_first_confirmed_logged = first_confirmed_logged.clone();

        let opened = tauri::async_runtime::block_on(async move {
            let parakeet_manager = app_for_stream.state::<ParakeetManager>();
            parakeet_manager
                .load_model(&app_for_stream, &model_name_for_stream)
                .await
                .map_err(|error| error.to_string())?;
            parakeet_manager
                .open_stream(
                    crate::parakeet::manager::ParakeetStreamRequest {
                        app: app_for_stream.clone(),
                        model_name: &model_name_for_stream,
                        language: if matches!(stream_engine, ParakeetStreamEngine::DecodeAhead) {
                            language_for_stream
                        } else {
                            None
                        },
                        sample_rate,
                        channels,
                        engine: stream_engine,
                        chunk_ms: matches!(stream_engine, ParakeetStreamEngine::Eou).then_some(320),
                        config: matches!(stream_engine, ParakeetStreamEngine::SlidingWindow)
                            .then_some(ParakeetStreamConfig::streaming()),
                    },
                    move |partial| {
                        if !callback_first_partial_logged.swap(true, AtomicOrdering::SeqCst) {
                            log_performance(
                                "PARAKEET_STREAM_FIRST_PARTIAL",
                                started.elapsed().as_millis() as u64,
                                Some("source=preview"),
                            );
                        }

                        let mut committed_guard = match callback_committed.lock() {
                            Ok(guard) => guard,
                            Err(_) => {
                                log::warn!("Parakeet stream committed guard poisoned");
                                return;
                            }
                        };

                        let (committed_text, tentative_text) = if partial.is_confirmed {
                            if !callback_first_confirmed_logged.swap(true, AtomicOrdering::SeqCst) {
                                log_performance(
                                    "PARAKEET_STREAM_FIRST_CONFIRMED",
                                    started.elapsed().as_millis() as u64,
                                    Some("source=preview"),
                                );
                            }
                            if !StreamSessionGate::assert_committed_monotonic(
                                &committed_guard,
                                &partial.text,
                            ) {
                                log::warn!("Rejected non-monotonic Parakeet committed stream text");
                                return;
                            }
                            *committed_guard = partial.text.clone();
                            (committed_guard.clone(), String::new())
                        } else {
                            (committed_guard.clone(), partial.text)
                        };
                        drop(committed_guard);

                        let event = TranscriptionStreamEvent::Partial {
                            session_id: recording_generation,
                            revision: callback_revision.fetch_add(1, AtomicOrdering::SeqCst) + 1,
                            committed: committed_text,
                            tentative: tentative_text,
                        };
                        emit_stream_event(&callback_app, &callback_gate, event);
                    },
                )
                .await
        });

        match opened {
            Ok(handle) => {
                emit_stream_event(
                    &app,
                    &gate,
                    TranscriptionStreamEvent::Started {
                        session_id: recording_generation,
                        engine: "parakeet".to_string(),
                        revision: 0,
                    },
                );
                Some(Box::new(ParakeetPreviewStreamSink {
                    app: app.clone(),
                    handle,
                    session_id: recording_generation,
                    revision,
                    gate,
                    started,
                }) as Box<dyn StreamTapSink>)
            }
            Err(error) => {
                log::warn!("Failed to open Parakeet preview stream: {}", error);
                None
            }
        }
    }))
}

/// Live-preview sink for local Whisper via decode-ahead (plan 032). Mirrors
/// `ParakeetPreviewStreamSink`, but the streaming `Partial` events are emitted from the
/// decode thread's callback (Whisper isn't final-only); this sink handles Final/Cancel.
struct WhisperPreviewStreamSink {
    app: AppHandle,
    handle: crate::whisper::decode_stream::WhisperDecodeStreamHandle,
    session_id: u64,
    revision: Arc<AtomicU64>,
    gate: Arc<Mutex<StreamSessionGate>>,
}

impl WhisperPreviewStreamSink {
    fn next_revision(&self) -> u64 {
        self.revision.fetch_add(1, AtomicOrdering::SeqCst) + 1
    }

    fn emit(&self, event: TranscriptionStreamEvent) {
        emit_stream_event(&self.app, &self.gate, event);
    }
}

impl StreamTapSink for WhisperPreviewStreamSink {
    fn send_frame(&mut self, samples: &[i16]) {
        self.handle.send_chunk(samples);
    }

    // Preview only: the authoritative pasted text stays the batch decode at stop,
    // so RT frame drops don't matter here.
    fn finalize(&mut self, _dropped_frames: u64) -> Option<String> {
        match self.handle.finalize() {
            Some(text) => {
                self.emit(TranscriptionStreamEvent::Final {
                    session_id: self.session_id,
                    revision: self.next_revision(),
                    text: text.clone(),
                });
                Some(text)
            }
            None => None,
        }
    }

    fn cancel(&mut self) {
        self.handle.cancel();
        self.emit(TranscriptionStreamEvent::Cancelled {
            session_id: self.session_id,
            revision: self.next_revision(),
        });
    }
}

/// Build a Whisper decode-ahead preview sink factory (mirror of the Parakeet one).
/// Returns None unless the engine is Whisper in live-preview mode with a loaded model.
fn build_whisper_stream_sink_factory(
    app: &AppHandle,
    config: &RecordingConfig,
    streaming_tap_enabled: bool,
    streaming_engine_enabled: bool,
    live_preview_mode: bool,
    recording_generation: u64,
) -> Option<StreamTapSinkFactory> {
    if !streaming_tap_enabled
        || !streaming_engine_enabled
        || !live_preview_mode
        || config.current_engine != "whisper"
        || config.current_model.is_empty()
    {
        return None;
    }

    let app = app.clone();
    let model_name = config.current_model.clone();
    let language = {
        let trimmed = config.speech_language.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    };

    Some(Arc::new(move |sample_rate, channels| {
        let app_for_stream = app.clone();
        let model_name = model_name.clone();
        let language = language.clone();
        let gate = Arc::new(Mutex::new(StreamSessionGate::new(recording_generation)));
        let revision = Arc::new(AtomicU64::new(0));

        // Resolve the already-loaded model from the shared cache (Arc clone — no second
        // model load). If it isn't loaded, get_or_create loads it here; preview is best
        // effort, so any failure just yields no sink (falls back to non-preview).
        let transcriber = tauri::async_runtime::block_on(async {
            let model_path = app_for_stream
                .state::<AsyncRwLock<WhisperManager>>()
                .read()
                .await
                .get_model_path(&model_name)?;
            let speed_mode = crate::commands::settings::read_whisper_speed_mode(&app_for_stream);
            let cache_state =
                app_for_stream.state::<AsyncMutex<crate::whisper::cache::TranscriberCache>>();
            let mut cache = cache_state.lock().await;
            // Peek only — NEVER load the model on the recorder thread. A miss means the
            // model isn't warm yet, so we skip preview this recording (best effort).
            cache.get_loaded(&model_path, speed_mode)
        })?;

        let callback_app = app_for_stream.clone();
        let callback_gate = gate.clone();
        let callback_revision = revision.clone();
        let on_partial = move |partial: crate::whisper::decode_ahead::DecodeAheadPartial| {
            let event = TranscriptionStreamEvent::Partial {
                session_id: recording_generation,
                revision: callback_revision.fetch_add(1, AtomicOrdering::SeqCst) + 1,
                committed: partial.committed,
                tentative: partial.tentative,
            };
            emit_stream_event(&callback_app, &callback_gate, event);
        };

        let handle = crate::whisper::decode_stream::open(
            crate::whisper::decode_stream::WhisperStreamConfig {
                transcriber,
                input_sample_rate: sample_rate,
                channels,
                language,
            },
            on_partial,
        );

        emit_stream_event(
            &app,
            &gate,
            TranscriptionStreamEvent::Started {
                session_id: recording_generation,
                engine: "whisper".to_string(),
                revision: 0,
            },
        );

        Some(Box::new(WhisperPreviewStreamSink {
            app: app.clone(),
            handle,
            session_id: recording_generation,
            revision,
            gate,
        }) as Box<dyn StreamTapSink>)
    }))
}

/// Soniox realtime WebSocket sink (plans 043 and 073). `Partial`s come from the
/// WS task's callback; this handles Final/Cancel, with preview events optional.
/// The WS final is the AUTHORITATIVE pasted result (plan 043b): `finalize()` resolves a
/// oneshot ([`CLOUD_WS_FINAL`]) that the transcription task awaits
/// ([`take_cloud_ws_final`]) before falling back to REST-on-WAV. REST runs only on WS
/// failure/empty/gap — so the happy path bills a single stream, not a double bill.
struct SonioxStreamSink {
    app: AppHandle,
    handle: crate::cloud_stt::soniox_ws::SonioxStreamHandle,
    gate: Arc<Mutex<StreamSessionGate>>,
    outcome: SonioxStreamOutcome,
}

struct SonioxStreamOutcome {
    session_id: u64,
    revision: Arc<AtomicU64>,
    show_preview: bool,
    /// Resolved when the WS finalize completes (on the detached tap worker); the
    /// transcription task awaits it ([`take_cloud_ws_final`]) to take WS authority.
    final_tx: Option<tokio::sync::oneshot::Sender<Result<String, SttError>>>,
}

impl SonioxStreamOutcome {
    fn next_revision(&self) -> u64 {
        self.revision.fetch_add(1, AtomicOrdering::SeqCst) + 1
    }

    fn emit(
        &self,
        event: TranscriptionStreamEvent,
        emit: &mut impl FnMut(TranscriptionStreamEvent),
    ) {
        if self.show_preview {
            emit(event);
        }
    }

    fn finalize_result(
        &mut self,
        result: Result<String, SttError>,
        dropped_frames: u64,
        mut emit: impl FnMut(TranscriptionStreamEvent),
    ) -> Option<String> {
        match result {
            Ok(text) => {
                self.emit(
                    TranscriptionStreamEvent::Final {
                        session_id: self.session_id,
                        revision: self.next_revision(),
                        text: text.clone(),
                    },
                    &mut emit,
                );
                // Hand WS authority to the transcription task. The receiver is
                // single-use; resolving after it was already consumed is a no-op.
                // Dropped RT frames invalidate authority (Codex 043b finding): the
                // stream saw incomplete audio, so the complete-WAV REST fallback owns
                // the pasted result. The Final above stays — it's cosmetic preview,
                // same stance as Whisper's decode-ahead final vs its batch decode.
                if let Some(tx) = self.final_tx.take() {
                    if dropped_frames > 0 {
                        log::warn!(
                            "Soniox WS authority invalidated: {dropped_frames} RT frames dropped; falling back to REST-on-WAV"
                        );
                        let _ = tx.send(Err(SttError::Network));
                    } else {
                        let _ = tx.send(Ok(text.clone()));
                    }
                }
                Some(text)
            }
            Err(error) => {
                // WS failed: emit Error; the transcription task falls back to REST-on-WAV.
                self.emit(
                    TranscriptionStreamEvent::Error {
                        session_id: self.session_id,
                        revision: self.next_revision(),
                        error: format!("{error:?}"),
                    },
                    &mut emit,
                );
                log::warn!("Soniox stream finalize failed: {error:?}");
                if let Some(tx) = self.final_tx.take() {
                    let _ = tx.send(Err(error));
                }
                None
            }
        }
    }

    fn cancel(&mut self, mut emit: impl FnMut(TranscriptionStreamEvent)) {
        // Drop the sender so a waiting receiver resolves immediately (oneshot close)
        // instead of waiting for the finalize/timeout path.
        self.final_tx.take();
        self.emit(
            TranscriptionStreamEvent::Cancelled {
                session_id: self.session_id,
                revision: self.next_revision(),
            },
            &mut emit,
        );
    }
}

impl StreamTapSink for SonioxStreamSink {
    fn send_frame(&mut self, samples: &[i16]) {
        if let Err(error) = self.handle.send_chunk(samples) {
            log::warn!("Failed to enqueue Soniox stream audio chunk: {error:?}");
        }
    }

    fn finalize(&mut self, dropped_frames: u64) -> Option<String> {
        let result = tauri::async_runtime::block_on(self.handle.finalize());
        self.outcome
            .finalize_result(result, dropped_frames, |event| {
                emit_stream_event(&self.app, &self.gate, event);
            })
    }

    fn cancel(&mut self) {
        self.handle.cancel();
        self.outcome.cancel(|event| {
            emit_stream_event(&self.app, &self.gate, event);
        });
    }
}

/// Pure eligibility gate for Soniox realtime WS, including regular dictation.
fn soniox_stream_sink_eligible(
    streaming_tap_enabled: bool,
    streaming_engine_enabled: bool,
    config: &RecordingConfig,
    has_key: bool,
) -> bool {
    streaming_tap_enabled
        && streaming_engine_enabled
        && config.current_engine == "soniox"
        && config.transcription_task == TRANSCRIPTION_TASK_TRANSCRIBE
        && has_key
}

/// Build a Soniox realtime WS sink factory. None unless Soniox is selected for
/// transcription with an API key in secure storage. The WS final is authoritative;
/// REST-on-WAV runs only as fallback (plan 043b).
fn build_soniox_stream_sink_factory(
    app: &AppHandle,
    config: &RecordingConfig,
    streaming_tap_enabled: bool,
    streaming_engine_enabled: bool,
    live_preview_mode: bool,
    recording_generation: u64,
) -> Option<StreamTapSinkFactory> {
    // No key -> no stream (the REST path surfaces the missing-key error).
    let api_key =
        crate::secure_store::secure_get(app, crate::cloud_stt::CloudProvider::Soniox.key_name())
            .ok()
            .flatten();
    if !soniox_stream_sink_eligible(
        streaming_tap_enabled,
        streaming_engine_enabled,
        config,
        api_key.as_ref().is_some_and(|key| !key.is_empty()),
    ) {
        return None;
    }
    let api_key = api_key?;

    // Register the WS-final side-channel: the (detached) tap worker resolves this
    // oneshot when the WS finalize completes, and the transcription task awaits it
    // ([`take_cloud_ws_final`]) to take WS authority before falling back to REST.
    let (final_tx, final_rx) = tokio::sync::oneshot::channel();
    {
        let mut map = CLOUD_WS_FINAL.lock().unwrap();
        // Prune stale generations (strictly older — their tasks fall back to REST,
        // whose delivery is generation-gated anyway) so the map stays bounded.
        map.retain(|&generation, _| {
            generation >= recording_generation || !crate::recording::take::abandoned(generation)
        });
        map.insert(
            recording_generation,
            (crate::cloud_stt::CloudProvider::Soniox, final_rx),
        );
    }
    // The factory is `Fn` (callable per-recording), so wrap the single-use sender in
    // a Mutex<Option> — taken once when the sink is built.
    let final_tx = Mutex::new(Some(final_tx));

    let app = app.clone();
    let language = {
        let trimmed = config.speech_language.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    };

    Some(Arc::new(move |sample_rate, channels| {
        let app_for_stream = app.clone();
        let api_key = api_key.clone();
        let language = language.clone();
        let gate = Arc::new(Mutex::new(StreamSessionGate::new(recording_generation)));
        let revision = Arc::new(AtomicU64::new(0));

        // Soniox biasing context (custom vocab etc.) from writing settings — best effort.
        let context = match crate::writing::load_writing_settings(&app_for_stream) {
            Ok(settings) => crate::writing::compile_soniox_context(&settings, language.as_deref()),
            Err(_) => None,
        };
        let language_hints = language.clone().map(|lang| vec![lang]).unwrap_or_default();

        let callback_app = app_for_stream.clone();
        let callback_gate = gate.clone();
        let callback_revision = revision.clone();
        let on_partial = move |partial: crate::cloud_stt::soniox_rt::SonioxRtPartial| {
            if !live_preview_mode {
                return;
            }
            let event = TranscriptionStreamEvent::Partial {
                session_id: recording_generation,
                revision: callback_revision.fetch_add(1, AtomicOrdering::SeqCst) + 1,
                committed: partial.committed,
                tentative: partial.tentative,
            };
            emit_stream_event(&callback_app, &callback_gate, event);
        };

        let handle = crate::cloud_stt::soniox_ws::open(
            crate::cloud_stt::soniox_ws::SonioxStreamConfig {
                api_key,
                sample_rate,
                channels,
                language_hints,
                context,
            },
            on_partial,
        );

        if live_preview_mode {
            emit_stream_event(
                &app,
                &gate,
                TranscriptionStreamEvent::Started {
                    session_id: recording_generation,
                    engine: "soniox".to_string(),
                    revision: 0,
                },
            );
        }

        Some(Box::new(SonioxStreamSink {
            app: app.clone(),
            handle,
            gate,
            outcome: SonioxStreamOutcome {
                session_id: recording_generation,
                revision,
                show_preview: live_preview_mode,
                final_tx: final_tx.lock().unwrap().take(),
            },
        }) as Box<dyn StreamTapSink>)
    }))
}

/// Live-preview sink for Deepgram realtime WebSocket streaming (plan 044). Mirrors
/// the Soniox sink byte-for-byte in shape — Partials from the WS callback; this
/// handles Final/Cancel. The WS final is the AUTHORITATIVE pasted result: `finalize()`
/// resolves a oneshot ([`CLOUD_WS_FINAL`]) that the transcription task awaits
/// ([`take_cloud_ws_final`]) before falling back to REST-on-WAV.
struct DeepgramPreviewStreamSink {
    app: AppHandle,
    handle: crate::cloud_stt::deepgram_ws::DeepgramStreamHandle,
    session_id: u64,
    revision: Arc<AtomicU64>,
    gate: Arc<Mutex<StreamSessionGate>>,
    /// Resolved when the WS finalize completes (on the detached tap worker); the
    /// transcription task awaits it ([`take_cloud_ws_final`]) to take WS authority.
    final_tx: Option<tokio::sync::oneshot::Sender<Result<String, SttError>>>,
}

impl DeepgramPreviewStreamSink {
    fn next_revision(&self) -> u64 {
        self.revision.fetch_add(1, AtomicOrdering::SeqCst) + 1
    }

    fn emit(&self, event: TranscriptionStreamEvent) {
        emit_stream_event(&self.app, &self.gate, event);
    }
}

impl StreamTapSink for DeepgramPreviewStreamSink {
    fn send_frame(&mut self, samples: &[i16]) {
        if let Err(error) = self.handle.send_chunk(samples) {
            log::warn!("Failed to enqueue Deepgram stream audio chunk: {error:?}");
        }
    }

    fn finalize(&mut self, dropped_frames: u64) -> Option<String> {
        match tauri::async_runtime::block_on(self.handle.finalize()) {
            Ok(text) => {
                self.emit(TranscriptionStreamEvent::Final {
                    session_id: self.session_id,
                    revision: self.next_revision(),
                    text: text.clone(),
                });
                // Hand WS authority to the transcription task. Dropped RT frames
                // invalidate authority (same stance as Soniox): the stream saw
                // incomplete audio, so the complete-WAV REST fallback owns the result.
                if let Some(tx) = self.final_tx.take() {
                    if dropped_frames > 0 {
                        log::warn!(
                            "Deepgram WS authority invalidated: {dropped_frames} RT frames dropped; falling back to REST-on-WAV"
                        );
                        let _ = tx.send(Err(SttError::Network));
                    } else {
                        let _ = tx.send(Ok(text.clone()));
                    }
                }
                Some(text)
            }
            Err(error) => {
                self.emit(TranscriptionStreamEvent::Error {
                    session_id: self.session_id,
                    revision: self.next_revision(),
                    error: format!("{error:?}"),
                });
                log::warn!("Deepgram stream finalize failed: {error:?}");
                if let Some(tx) = self.final_tx.take() {
                    let _ = tx.send(Err(error));
                }
                None
            }
        }
    }

    fn cancel(&mut self) {
        self.handle.cancel();
        self.final_tx.take();
        self.emit(TranscriptionStreamEvent::Cancelled {
            session_id: self.session_id,
            revision: self.next_revision(),
        });
    }
}

/// Build a Deepgram realtime WS sink factory. None unless the engine is Deepgram in
/// live-preview mode with an API key in secure storage. The WS final is
/// authoritative; REST-on-WAV runs only as fallback (plan 044).
fn build_deepgram_stream_sink_factory(
    app: &AppHandle,
    config: &RecordingConfig,
    streaming_tap_enabled: bool,
    streaming_engine_enabled: bool,
    live_preview_mode: bool,
    recording_generation: u64,
) -> Option<StreamTapSinkFactory> {
    if !streaming_tap_enabled
        || !streaming_engine_enabled
        || !live_preview_mode
        || config.current_engine != "deepgram"
    {
        return None;
    }

    // No key -> no streaming preview (the REST path surfaces the missing-key error).
    let api_key =
        crate::secure_store::secure_get(app, crate::cloud_stt::CloudProvider::Deepgram.key_name())
            .ok()
            .flatten()?;

    // Register the WS-final side-channel (same engine-agnostic mechanism as Soniox).
    let (final_tx, final_rx) = tokio::sync::oneshot::channel();
    {
        let mut map = CLOUD_WS_FINAL.lock().unwrap();
        map.retain(|&generation, _| {
            generation >= recording_generation || !crate::recording::take::abandoned(generation)
        });
        map.insert(
            recording_generation,
            (crate::cloud_stt::CloudProvider::Deepgram, final_rx),
        );
    }
    let final_tx = Mutex::new(Some(final_tx));

    let app = app.clone();
    let language = {
        let trimmed = config.speech_language.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    };

    Some(Arc::new(move |sample_rate, channels| {
        let app_for_stream = app.clone();
        let api_key = api_key.clone();
        let language = language.clone();
        let gate = Arc::new(Mutex::new(StreamSessionGate::new(recording_generation)));
        let revision = Arc::new(AtomicU64::new(0));

        // Deepgram keyterms (custom vocab) from writing settings — best effort,
        // same load-settings pattern the Soniox factory uses for its context.
        let keyterms = match crate::writing::load_writing_settings(&app_for_stream) {
            Ok(settings) => {
                crate::writing::compile_deepgram_keyterms(&settings, language.as_deref())
            }
            Err(_) => Vec::new(),
        };

        let callback_app = app_for_stream.clone();
        let callback_gate = gate.clone();
        let callback_revision = revision.clone();
        let on_partial = move |partial: crate::cloud_stt::deepgram_rt::DeepgramRtPartial| {
            let event = TranscriptionStreamEvent::Partial {
                session_id: recording_generation,
                revision: callback_revision.fetch_add(1, AtomicOrdering::SeqCst) + 1,
                committed: partial.committed,
                tentative: partial.tentative,
            };
            emit_stream_event(&callback_app, &callback_gate, event);
        };

        let handle = crate::cloud_stt::deepgram_ws::open(
            crate::cloud_stt::deepgram_ws::DeepgramStreamConfig {
                api_key,
                model: crate::cloud_stt::CloudProvider::Deepgram
                    .selected_model(&app_for_stream)
                    .id
                    .to_string(),
                sample_rate,
                channels,
                language,
                keyterms,
            },
            on_partial,
        );

        emit_stream_event(
            &app,
            &gate,
            TranscriptionStreamEvent::Started {
                session_id: recording_generation,
                engine: "deepgram".to_string(),
                revision: 0,
            },
        );

        Some(Box::new(DeepgramPreviewStreamSink {
            app: app.clone(),
            handle,
            session_id: recording_generation,
            revision,
            gate,
            final_tx: final_tx.lock().unwrap().take(),
        }) as Box<dyn StreamTapSink>)
    }))
}

/// Open a new recording generation. Called at the top of `start_recording`
/// before `Starting` is published, so every stop/cancel and spawned
/// transcription task within this attempt observes the same generation.
pub(crate) fn begin_take() -> TakeId {
    let generation =
        crate::commands::pill_feedback::advance_recording_generation(&RECORDING_GENERATION);
    crate::observability::begin(generation);
    crate::recording::queue::begin(generation);
    super::ai_lifecycle::begin_recording(generation);
    crate::context_capture::reset(generation);
    crate::transcription::spans_shadow::begin_take(generation);
    TakeId::new(generation)
}

pub(crate) fn begin_recording_generation() -> u64 {
    begin_take().generation()
}

/// The most recently begun take.
pub(crate) fn current_take() -> TakeId {
    TakeId::new(RECORDING_GENERATION.load(AtomicOrdering::SeqCst))
}

/// The generation of the most recently begun recording.
pub(crate) fn current_recording_generation() -> u64 {
    current_take().generation()
}

/// True when `captured` belongs to a recording generation that is no longer
/// current — i.e. a newer recording started while this result was in flight.
pub(crate) fn recording_generation_is_stale(captured: u64) -> bool {
    start_continuation_is_stale(captured, current_recording_generation())
}

fn start_continuation_is_stale(captured: u64, current: u64) -> bool {
    captured != current
}

/// Take the cloud WS-final receiver for `generation` (if one was registered) and
/// await it, bounded by 4s (covers the sink's 3s WS drain + scheduling slack). Returns
/// the authoritative text only when the WS path produced non-empty text; every other
/// outcome (no entry, WS error, empty text, timeout) returns `None` so the caller
/// falls back to REST-on-WAV. Engine-agnostic: Soniox and Deepgram both register
/// their WS-final here (at most ONE cloud WS factory registers per recording).
///
/// Removes ONLY this generation's entry — a delayed older task can never
/// consume-and-discard a newer recording's receiver (Codex 043b finding); pruning of
/// stale generations happens at registration instead.
async fn take_cloud_ws_final(
    generation: u64,
    provider: crate::cloud_stt::CloudProvider,
) -> Option<String> {
    let (streamed_by, rx) = CLOUD_WS_FINAL.lock().unwrap().remove(&generation)?;
    if streamed_by != provider {
        log::info!(
            "Cloud WS final came from {streamed_by:?} but {provider:?} is transcribing; falling back to REST-on-WAV"
        );
        return None;
    }
    match tokio::time::timeout(std::time::Duration::from_secs(4), rx).await {
        Ok(Ok(Ok(text))) if !text.trim().is_empty() => Some(text),
        Ok(Ok(Ok(_))) => {
            log::info!("Cloud WS final was empty; falling back to REST-on-WAV");
            None
        }
        Ok(Ok(Err(error))) => {
            log::info!("Cloud WS final errored ({error:?}); falling back to REST-on-WAV");
            None
        }
        Ok(Err(_)) => {
            // Sender dropped (cancel path) — resolves immediately, no 4s wait.
            log::info!("Cloud WS final sender dropped; falling back to REST-on-WAV");
            None
        }
        Err(_) => {
            log::warn!("Cloud WS final timed out (4s); falling back to REST-on-WAV");
            None
        }
    }
}

/// Audio file owned by the currently in-flight transcription task, keyed by
/// the recording generation that owns it. `cancel_recording` takes the current
/// slot and deletes that file; a task's own cleanup only clears the slot when
/// its captured generation still owns it, so a stale task can never erase a
/// newer recording's tracker.
static IN_FLIGHT_TRANSCRIPTION_AUDIO: Lazy<Mutex<Option<(u64, PathBuf)>>> =
    Lazy::new(|| Mutex::new(None));

/// Record the audio path the in-flight transcription task owns for this
/// generation, so a `cancel_recording` that aborts that task can still delete
/// the file.
/// A stop claims the transcription slots only while its take is current and
/// uncancelled. A current take that cannot claim is published Idle here, so it
/// is never stranded in Stopping whatever set the cancel flag.
pub(crate) fn claim_transcription<R: crate::commands::recording_runtime::RecordingRuntime>(
    app: &AppHandle<R>,
    generation: u64,
    audio_path: &Path,
) -> bool {
    let app_state = app.state::<AppState>();
    let claimed = app_state
        .pending_start
        .with_live(generation, || {
            let owned = !app_state.is_take_cancelled(generation);
            if owned {
                set_in_flight_transcription_audio(generation, audio_path.to_path_buf());
            }
            owned
        })
        .unwrap_or(false);
    if !claimed {
        update_recording_state_for(
            app,
            Some(TakeId::new(generation)),
            RecordingState::Idle,
            None,
        );
    }
    claimed
}

pub(crate) fn set_in_flight_transcription_audio(generation: u64, path: PathBuf) {
    crate::recording::queue::set_audio(generation, path.clone());
    if let Ok(mut guard) = IN_FLIGHT_TRANSCRIPTION_AUDIO.lock() {
        *guard = Some((generation, path));
    }
}

/// Remove and return the currently tracked in-flight transcription path. Used
/// by `cancel_recording`, which always cancels the current recording attempt.
/// Never an older take's audio while it is still in the queue: cancelling the
/// take on the mic must not delete the audio of the take before it.
pub(crate) fn take_in_flight_transcription_audio() -> Option<PathBuf> {
    let mut guard = IN_FLIGHT_TRANSCRIPTION_AUDIO.lock().ok()?;
    let (generation, _) = guard.as_ref()?;
    if recording_generation_is_stale(*generation) && crate::recording::queue::is_alive(*generation)
    {
        return None;
    }
    guard.take().map(|(_, path)| path)
}

pub(crate) fn clear_in_flight_transcription_audio_for_generation(generation: u64) {
    if let Ok(mut guard) = IN_FLIGHT_TRANSCRIPTION_AUDIO.lock() {
        if guard
            .as_ref()
            .map(|(tracked_generation, _)| *tracked_generation == generation)
            .unwrap_or(false)
        {
            *guard = None;
        }
    }
}

/// Remove the task-owned temp recording and release the in-flight tracker slot
/// only if this task's generation still owns that slot. The file removal is
/// path-specific, but the tracker clear is generation-checked so a stale task
/// cannot clear a newer recording's cancellation handle.
pub(crate) fn finalize_in_flight_audio(generation: u64, audio_path: &Path) {
    if let Err(e) = std::fs::remove_file(audio_path) {
        log::warn!("Failed to remove temporary audio file: {}", e);
    }
    clear_in_flight_transcription_audio_for_generation(generation);
}

/// Single post-transcription side-effect chokepoint. The generation/cancel
/// snapshot and the synchronous irreversible commit happen in one call with no
/// `.await` between them. Any post-transcription audio persistence, text
/// delivery, or history write must enter here at its true write/call site.
pub(crate) fn persist_if_current<R>(
    app_state: &AppState,
    generation: u64,
    commit: impl FnOnce() -> R,
) -> Option<R> {
    if delivery_aborted(app_state.is_take_cancelled(generation), generation) {
        None
    } else {
        Some(commit())
    }
}

/// True when delivery of a `captured_generation` result must be aborted: the
/// user cancelled, or a newer recording started beneath this task (its
/// generation advanced). The generation arm is load-bearing because
/// `start_recording` clears the cancellation flag for its own attempt, so the
/// flag alone would let a stale prior-generation result be delivered during a
/// newer recording. Used at every delivery checkpoint so a cancel/stale that
/// arrives AFTER the outer task's pre-delivery gate is still caught.
pub(crate) fn delivery_aborted(cancelled: bool, captured_generation: u64) -> bool {
    cancelled || crate::recording::take::abandoned(captured_generation)
}

/// Delete a recording file previously persisted into `recordings_dir`. Used to
/// REVOKE a save that a cancel/staleness arriving during (or just after) the
/// synchronous copy turned into a privacy leak: the pre-copy snapshot let the
/// copy through, but the dictation is now cancelled/stale and must not persist.
/// A NotFound result means the file was never saved (or already revoked).
pub(crate) fn delete_persisted_recording(recordings_dir: &Path, filename: &str) {
    let target = recordings_dir.join(filename);
    match std::fs::remove_file(&target) {
        Ok(()) => log::info!("Revoked saved recording after late cancel/stale"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => log::warn!("Failed to revoke saved recording"),
    }
}

/// Resolve the app's recordings directory and delete a previously-saved
/// recording there. Thin AppHandle-backed wrapper over
/// `delete_persisted_recording` for the spawn-internal recheck sites, where
/// only the saved filename (not the dir) is in scope.
/// A take's copy under `recordings/` until History records it. Dropping it
/// unrecorded (task abort, discard, failed or skipped save) deletes the file,
/// so a copy can never outlive its take without a History row.
pub(crate) struct UnrecordedCopy {
    recordings_dir: PathBuf,
    filename: Option<String>,
}

impl UnrecordedCopy {
    fn new(app: &AppHandle, filename: Option<String>) -> Self {
        let recordings_dir = app
            .path()
            .app_data_dir()
            .map(|dir| dir.join("recordings"))
            .unwrap_or_default();
        Self::in_dir(recordings_dir, filename)
    }

    /// No copy: a History write that records no recording.
    pub(crate) fn none() -> Self {
        Self::in_dir(PathBuf::new(), None)
    }

    pub(crate) fn in_dir(recordings_dir: PathBuf, filename: Option<String>) -> Self {
        Self {
            recordings_dir,
            filename,
        }
    }

    /// History committed a row that names this copy; it is no longer ours.
    /// Call with no await between the commit and this.
    pub(crate) fn recorded(&mut self) {
        self.filename = None;
    }
}

impl Drop for UnrecordedCopy {
    fn drop(&mut self) {
        if let Some(filename) = self.filename.take() {
            delete_persisted_recording(&self.recordings_dir, &filename);
        }
    }
}

async fn revoke_saved_recording(app: &AppHandle, filename: &str) {
    let Ok(dir) = app.path().app_data_dir() else {
        return;
    };
    delete_persisted_recording(&dir.join("recordings"), filename);
}
/// One stop in flight, owned by the take it stops. The flag holds that take's
/// generation, or [`StopInFlightGuard::FREE`].
pub(crate) struct StopInFlightGuard {
    flag: Arc<AtomicU64>,
    generation: u64,
}

impl StopInFlightGuard {
    pub(crate) const FREE: u64 = u64::MAX;
    /// Held by a kept retry's setup, which no stop may take over.
    const RETRY_SETUP: u64 = u64::MAX - 1;

    pub(crate) fn flag() -> Arc<AtomicU64> {
        Arc::new(AtomicU64::new(Self::FREE))
    }

    #[cfg(test)]
    pub(crate) fn is_held(flag: &AtomicU64) -> bool {
        flag.load(AtomicOrdering::SeqCst) != Self::FREE
    }

    /// A stop is a duplicate while the guard is held by the same take, or by the
    /// current take when this one is older. A guard still held by an older take
    /// (its kept handoff outliving a Cancel) is taken over by the current take.
    pub(crate) fn try_acquire(flag: Arc<AtomicU64>, generation: u64) -> Option<Self> {
        let mut held = flag.load(AtomicOrdering::SeqCst);
        loop {
            if held != Self::FREE
                && (held == generation
                    || held == Self::RETRY_SETUP
                    || !recording_generation_is_stale(held))
            {
                return None;
            }
            match flag.compare_exchange(
                held,
                generation,
                AtomicOrdering::SeqCst,
                AtomicOrdering::SeqCst,
            ) {
                Ok(_) => return Some(Self { flag, generation }),
                Err(now) => held = now,
            }
        }
    }
}

impl StopInFlightGuard {
    /// Retry setup runs only while no stop at all is in flight.
    pub(crate) fn try_acquire_for_retry(flag: Arc<AtomicU64>) -> Option<Self> {
        flag.compare_exchange(
            Self::FREE,
            Self::RETRY_SETUP,
            AtomicOrdering::SeqCst,
            AtomicOrdering::SeqCst,
        )
        .ok()
        .map(|_| Self {
            flag,
            generation: Self::RETRY_SETUP,
        })
    }
}

impl Drop for StopInFlightGuard {
    fn drop(&mut self) {
        // A newer take that took the guard over keeps it.
        let _ = self.flag.compare_exchange(
            self.generation,
            Self::FREE,
            AtomicOrdering::SeqCst,
            AtomicOrdering::SeqCst,
        );
    }
}
/// Decode journey (PostHog) + terminal outcome. The PostHog log-funnel
/// transaction/span plumbing was removed (plan 060 pivot: logs never alerted);
/// failure events now go through `telemetry::capture_transcription_failure`.
/// Cancellation (None) is the default so aborting the Tokio task during an
/// await still emits a terminal journey event.
struct DecodeJourneyGuard {
    generation: u64,
    started: Instant,
    /// None = cancelled/aborted before a terminal outcome was recorded.
    succeeded: Option<bool>,
    analytics_engine: crate::product_analytics::EngineKind,
}

impl DecodeJourneyGuard {
    fn new(analytics_engine: crate::product_analytics::EngineKind, generation: u64) -> Self {
        Self {
            generation,
            started: Instant::now(),
            succeeded: None,
            analytics_engine,
        }
    }

    fn set_outcome(&mut self, succeeded: bool) {
        self.succeeded = Some(succeeded);
    }
}

impl Drop for DecodeJourneyGuard {
    fn drop(&mut self) {
        let duration_ms = self.started.elapsed().as_millis() as u64;
        let outcome = match self.succeeded {
            Some(true) => crate::product_analytics::JourneyOutcome::Succeeded,
            Some(false) => crate::product_analytics::JourneyOutcome::Failed,
            None => crate::product_analytics::JourneyOutcome::Cancelled,
        };
        crate::product_analytics::capture_at(
            crate::product_analytics::ProductEvent::StageFinished {
                stage: crate::product_analytics::JourneyStage::Decode,
                outcome,
                duration_ms,
                engine: Some(self.analytics_engine),
            },
            self.generation,
        );
    }
}

/// Delivery journey (PostHog). A task abandoned before delivery is cancelled;
/// only an attempted paste or clipboard operation can succeed or fail.
struct DeliveryJourneyGuard {
    generation: u64,
    started: Instant,
    succeeded: Option<bool>,
}

impl DeliveryJourneyGuard {
    fn new(generation: u64) -> Self {
        Self {
            generation,
            started: Instant::now(),
            succeeded: None,
        }
    }

    fn mark_succeeded(&mut self) {
        self.succeeded = Some(true);
    }

    fn mark_failed(&mut self) {
        self.succeeded = Some(false);
    }

    fn outcome(&self) -> crate::product_analytics::JourneyOutcome {
        match self.succeeded {
            Some(true) => crate::product_analytics::JourneyOutcome::Succeeded,
            Some(false) => crate::product_analytics::JourneyOutcome::Failed,
            None => crate::product_analytics::JourneyOutcome::Cancelled,
        }
    }
}

impl Drop for DeliveryJourneyGuard {
    fn drop(&mut self) {
        let duration_ms = self.started.elapsed().as_millis() as u64;
        crate::product_analytics::capture_at(
            crate::product_analytics::ProductEvent::StageFinished {
                stage: crate::product_analytics::JourneyStage::Delivery,
                outcome: self.outcome(),
                duration_ms,
                engine: None,
            },
            self.generation,
        );
    }
}

#[cfg(test)]
mod delivery_journey_tests {
    use super::DeliveryJourneyGuard;
    use crate::product_analytics::JourneyOutcome;

    #[test]
    fn late_cancelled_stages_keep_the_captured_take_after_next_start() {
        use super::{begin_recording_generation, DecodeJourneyGuard};
        let a = begin_recording_generation();
        crate::observability::begin(a);
        let _lease = crate::observability::pin(a);
        let id = crate::observability::trace_id(a).unwrap();
        let decode = DecodeJourneyGuard::new(crate::product_analytics::EngineKind::Cloud, a);
        let delivery = DeliveryJourneyGuard::new(a);
        let b = begin_recording_generation();
        crate::observability::begin(b);
        crate::product_analytics::take_test_captures();
        drop(decode);
        drop(delivery);
        let events = crate::product_analytics::take_test_captures();
        assert_eq!(events.len(), 2);
        for (name, generation, trace) in events {
            assert_eq!(name, "transcription.stage_finished");
            assert_eq!(generation, a);
            assert_eq!(trace.as_deref(), Some(id.as_str()));
        }
    }
    #[test]
    fn cancelled_or_stale_task_before_delivery_is_not_a_failure() {
        assert_eq!(
            DeliveryJourneyGuard::new(1).outcome(),
            JourneyOutcome::Cancelled
        );
    }

    #[test]
    fn attempted_delivery_records_its_result_even_if_history_is_cancelled() {
        let mut delivered = DeliveryJourneyGuard::new(1);
        delivered.mark_succeeded();
        assert_eq!(delivered.outcome(), JourneyOutcome::Succeeded);
        let mut failed = DeliveryJourneyGuard::new(1);
        failed.mark_failed();
        assert_eq!(failed.outcome(), JourneyOutcome::Failed);
    }
}

/// If `stop_recording` finds no active recorder, only force Idle when the
/// caller entered from a state that is not already owned by stop/transcribe.
fn stop_should_reset_to_idle(current: RecordingState) -> bool {
    !matches!(
        current,
        RecordingState::Stopping | RecordingState::Transcribing
    )
}
/// Whether a transcription task is currently running (spawned and not yet
/// finished). Used to distinguish a genuinely stuck `Stopping` state (no work
/// will ever advance it) from a `Stopping` state that is merely waiting for a
/// just-spawned transcription task to flip to `Transcribing`.
fn transcription_task_in_flight(generation: u64) -> bool {
    crate::recording::queue::task_in_flight(generation)
}

fn should_hide_pill_when_idle(mode: &str) -> bool {
    mode != "always"
}

fn emit_recording_too_short_feedback<R: Runtime>(
    app: &AppHandle<R>,
    _min_duration_label: &str,
    generation: u64,
) -> u64 {
    let hold = if app.try_state::<AppState>().is_some() {
        app.store("settings")
            .ok()
            .and_then(|s| s.get("recording_mode"))
            .and_then(|v| v.as_str().map(str::to_owned))
            .as_deref()
            == Some("push_to_talk")
    } else {
        false
    };
    crate::outcome::present(
        app,
        crate::outcome::Scope::take(generation),
        crate::outcome::Outcome::NothingHeard(crate::outcome::NothingHeard::TooShort { hold }),
    );
    0
}

/// Check if pill should be hidden based on pill_indicator_mode setting.
/// Returns true if pill should be hidden, false if it should stay visible.
/// Called when transitioning to idle state (after recording ends).
/// - "never" → always hide (return true)
/// - "always" → never hide (return false)
/// - "when_recording" → hide when idle (return true)
///   Fails open: on error, returns true (default to when_recording behavior).
pub async fn should_hide_pill(app: &AppHandle) -> bool {
    let store = match app.store("settings") {
        Ok(s) => s,
        Err(e) => {
            log::warn!("Failed to load settings for pill visibility: {}", e);
            return true; // Default to when_recording behavior (hide when idle)
        }
    };

    let stored_mode = store
        .get("pill_indicator_mode")
        .and_then(|v| v.as_str().map(|s| s.to_string()));
    let legacy_show = store.get("show_pill_indicator").and_then(|v| v.as_bool());
    let pill_indicator_mode = resolve_pill_indicator_mode(
        stored_mode.clone(),
        legacy_show,
        Settings::default().pill_indicator_mode,
    );
    let caller = std::panic::Location::caller();
    log::debug!(
        "pill_visibility: should_hide_pill caller={} stored={:?} legacy_show={:?} resolved='{}'",
        caller,
        stored_mode,
        legacy_show,
        pill_indicator_mode
    );

    let result = should_hide_pill_when_idle(&pill_indicator_mode);
    log::debug!(
        "should_hide_pill: pill_indicator_mode='{}', should_hide={}",
        pill_indicator_mode,
        result
    );

    result
}

const RETRANSCRIPTION_SESSION_MARKER_FIELD: &str = "retranscription_session_marker";

const RETRANSCRIPTION_FAILURE_DETAIL_FIELD: &str = "failure_detail";

const STALE_RETRANSCRIPTION_FAILURE_TEXT: &str = "Retranscription interrupted before completion";

static RETRANSCRIPTION_SESSION_MARKER: Lazy<Uuid> = Lazy::new(Uuid::new_v4);

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptionStatus {
    InProgress,
    Completed,
    Failed,
}

impl TranscriptionStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }

    fn from_str(value: &str) -> Option<Self> {
        match value {
            "in_progress" => Some(Self::InProgress),
            "completed" => Some(Self::Completed),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

fn current_retranscription_session_marker() -> String {
    RETRANSCRIPTION_SESSION_MARKER.to_string()
}

fn transcription_status_value(status: TranscriptionStatus) -> serde_json::Value {
    serde_json::Value::String(status.as_str().to_string())
}

fn normalize_transcription_status(status: Option<TranscriptionStatus>) -> TranscriptionStatus {
    status.unwrap_or(TranscriptionStatus::Completed)
}

fn parse_transcription_status(value: Option<&serde_json::Value>) -> Option<TranscriptionStatus> {
    value
        .and_then(serde_json::Value::as_str)
        .and_then(TranscriptionStatus::from_str)
}

fn should_replace_placeholder_text(text: Option<&str>) -> bool {
    text.map(|text| text.is_empty() || text == "In progress...")
        .unwrap_or(true)
}

fn apply_retranscription_status(
    map: &mut serde_json::Map<String, serde_json::Value>,
    status: Option<TranscriptionStatus>,
) -> TranscriptionStatus {
    let effective_status = normalize_transcription_status(status);
    map.insert(
        "status".to_string(),
        transcription_status_value(effective_status),
    );
    map.insert(
        "is_retranscription".to_string(),
        serde_json::Value::Bool(true),
    );

    match effective_status {
        TranscriptionStatus::InProgress => {
            map.insert(
                RETRANSCRIPTION_SESSION_MARKER_FIELD.to_string(),
                serde_json::Value::String(current_retranscription_session_marker()),
            );
        }
        TranscriptionStatus::Completed | TranscriptionStatus::Failed => {
            map.remove(RETRANSCRIPTION_SESSION_MARKER_FIELD);
        }
    }

    effective_status
}

fn sync_retranscription_failure_metadata(
    map: &mut serde_json::Map<String, serde_json::Value>,
    status: TranscriptionStatus,
    text: &str,
) {
    match status {
        TranscriptionStatus::Completed | TranscriptionStatus::InProgress => {
            map.remove("error_kind");
            map.remove("error_detail");
            map.remove("error_body");
            map.remove("can_retry_from_history");
        }
        TranscriptionStatus::Failed => {
            map.remove("error_kind");
            map.remove("error_body");
            map.insert(
                "error_detail".to_string(),
                serde_json::Value::String(text.to_string()),
            );
            if map.contains_key("recording_file") {
                map.insert(
                    "can_retry_from_history".to_string(),
                    serde_json::Value::Bool(true),
                );
            } else {
                map.remove("can_retry_from_history");
            }
        }
    }
}

pub(crate) fn reconcile_transcription_history_entry(
    entry: serde_json::Value,
    current_session_marker: &str,
) -> serde_json::Value {
    let Some(original) = entry.as_object() else {
        return entry;
    };

    let status = match original.get("status") {
        Some(status_value) => parse_transcription_status(Some(status_value)),
        None => None,
    };

    match status {
        None => {
            if original.contains_key("status") {
                return entry;
            }

            let mut reconciled = entry.clone();
            if let Some(map) = reconciled.as_object_mut() {
                map.insert(
                    "status".to_string(),
                    transcription_status_value(TranscriptionStatus::Completed),
                );
                map.remove(RETRANSCRIPTION_SESSION_MARKER_FIELD);
            }
            reconciled
        }
        Some(TranscriptionStatus::InProgress) => {
            let is_retranscription = original
                .get("is_retranscription")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
                || original
                    .get("source_recording_id")
                    .and_then(serde_json::Value::as_str)
                    .is_some();

            if !is_retranscription {
                return entry;
            }

            let stored_marker = original
                .get(RETRANSCRIPTION_SESSION_MARKER_FIELD)
                .and_then(serde_json::Value::as_str);

            if stored_marker == Some(current_session_marker) {
                return entry;
            }

            let mut reconciled = entry.clone();
            if let Some(map) = reconciled.as_object_mut() {
                if should_replace_placeholder_text(
                    map.get("text").and_then(serde_json::Value::as_str),
                ) {
                    map.insert(
                        "text".to_string(),
                        serde_json::Value::String(STALE_RETRANSCRIPTION_FAILURE_TEXT.to_string()),
                    );
                }
                map.insert(
                    "status".to_string(),
                    transcription_status_value(TranscriptionStatus::Failed),
                );
                map.remove(RETRANSCRIPTION_SESSION_MARKER_FIELD);
                map.insert(
                    RETRANSCRIPTION_FAILURE_DETAIL_FIELD.to_string(),
                    serde_json::json!({
                        "kind": "stale_retranscription_session",
                        "current_session_marker": current_session_marker,
                        "stale_session_marker": stored_marker,
                    }),
                );
            }
            reconciled
        }
        Some(TranscriptionStatus::Completed) | Some(TranscriptionStatus::Failed) => entry,
    }
}

pub(crate) fn page_history_keys(mut keys: Vec<String>, limit: usize) -> Vec<String> {
    keys.sort_unstable_by(|a, b| crate::commands::history_index::compare_history_keys(a, b));
    keys.truncate(limit);
    keys
}

pub(crate) fn is_duplicate_transcription(
    latest_key: &str,
    latest: &serde_json::Value,
    text: &str,
    model: &str,
    now: chrono::DateTime<chrono::Utc>,
) -> bool {
    let same_text = latest
        .get("text")
        .and_then(|x| x.as_str())
        .map(|s| s == text)
        .unwrap_or(false);
    let same_model = latest
        .get("model")
        .and_then(|x| x.as_str())
        .map(|s| s == model)
        .unwrap_or(false);
    let within_window = chrono::DateTime::parse_from_rfc3339(latest_key)
        .ok()
        .and_then(|t| {
            t.with_timezone(&chrono::Utc)
                .signed_duration_since(now)
                .num_seconds()
                .checked_abs()
        })
        .map(|secs| secs <= 2)
        .unwrap_or(false);

    same_text && same_model && within_window
}
/// Closed-vocabulary engine label for failure-event tags (plan 060).
fn engine_kind_label(selection: &ActiveEngineSelection) -> &'static str {
    match selection {
        ActiveEngineSelection::Whisper { .. } => "whisper",
        ActiveEngineSelection::Parakeet { .. } => "parakeet",
        ActiveEngineSelection::Cloud { provider, .. } => provider.id(),
        ActiveEngineSelection::Remote { .. } => "remote",
    }
}

/// Model name for failure-event tags; empty for engines without one
/// (remote servers carry user-chosen names — never sent).
fn engine_model_label(selection: &ActiveEngineSelection) -> String {
    match selection {
        ActiveEngineSelection::Whisper { model_name, .. }
        | ActiveEngineSelection::Parakeet { model_name, .. }
        | ActiveEngineSelection::Cloud { model_name, .. } => model_name.clone(),
        ActiveEngineSelection::Remote { .. } => String::new(),
    }
}

/// Closed failure-class vocabulary driving `flow.transcription.failed.*`
/// event names. Executor failures retain their typed code; legacy desktop
/// failures still use the string marker fallback.
fn transcription_failure_class(failure: &TranscriptionFailure) -> String {
    let class = match failure {
        TranscriptionFailure::Local {
            code: Some(code), ..
        } => match code {
            TranscriptionErrorCode::Timeout => "timeout",
            TranscriptionErrorCode::StorageLimitExceeded => "cloud_storage_limit",
            TranscriptionErrorCode::TransportFailed => "transport",
            TranscriptionErrorCode::Unauthorized => "auth",
            TranscriptionErrorCode::ModelUnavailable
            | TranscriptionErrorCode::EngineUnavailable => "model_unavailable",
            _ => "engine_failed",
        },
        TranscriptionFailure::Local {
            message,
            code: None,
        } => {
            let lower = message.to_ascii_lowercase();
            if lower.contains("timed out") {
                "timeout"
            } else if lower.contains("storage limit") {
                "cloud_storage_limit"
            } else if lower.contains("could not reach")
                || lower.contains("rate limit")
                || lower.contains("network")
            {
                "transport"
            } else if lower.contains("invalid api key") || lower.contains("authentication") {
                "auth"
            } else if lower.contains("model") {
                "model_unavailable"
            } else {
                "engine_failed"
            }
        }
        TranscriptionFailure::Remote(err) => match err {
            RemoteClientError::AuthFailed { .. } | RemoteClientError::HostLicense { .. } => {
                "remote_auth"
            }
            RemoteClientError::Timeout { .. } => "remote_timeout",
            RemoteClientError::ConnectFailed { .. } => "remote_connect",
            RemoteClientError::HttpStatus { .. } => "remote_http",
            RemoteClientError::ResponseDecode { .. } | RemoteClientError::ResponseSchema { .. } => {
                "remote_response"
            }
            RemoteClientError::RequestBuild { .. } | RemoteClientError::JoinFailed { .. } => {
                "remote_internal"
            }
        },
    };
    class.to_string()
}

#[derive(Debug, Clone)]
pub(crate) enum TranscriptionFailure {
    Local {
        message: String,
        code: Option<TranscriptionErrorCode>,
    },
    Remote(RemoteClientError),
}

impl TranscriptionFailure {
    fn local(message: String) -> Self {
        Self::Local {
            message,
            code: None,
        }
    }

    fn message(&self) -> String {
        match self {
            Self::Local { message, .. } => message.clone(),
            Self::Remote(error) => error.to_string(),
        }
    }

    fn error_kind(&self) -> &'static str {
        match self {
            Self::Local { .. } => "local",
            Self::Remote(error) => remote_client_error_kind(error),
        }
    }

    fn server_error_body(&self) -> Option<&str> {
        match self {
            Self::Local { .. } => None,
            Self::Remote(error) => error.server_error_body(),
        }
    }

    /// Whether a failed attempt's recording should be preserved for retry: genuine
    /// engine/network failures, not user cancellation or a too-short clip.
    pub(crate) fn is_retryable_failure(&self) -> bool {
        match self {
            Self::Remote(_) => true,
            Self::Local { message, .. } => {
                !message.contains("cancelled")
                    && !message.contains("Cancelled")
                    && !message.contains("too short")
            }
        }
    }
}

fn remote_client_error_kind(error: &RemoteClientError) -> &'static str {
    match error {
        RemoteClientError::AuthFailed { .. } => "remote_auth_failed",
        RemoteClientError::HostLicense { .. } => "remote_host_license",
        RemoteClientError::Timeout { .. } => "remote_timeout",
        RemoteClientError::ConnectFailed { .. } => "remote_connect_failed",
        RemoteClientError::HttpStatus { .. } => "remote_http_status",
        RemoteClientError::ResponseDecode { .. } => "remote_response_decode",
        RemoteClientError::ResponseSchema { .. } => "remote_response_schema",
        RemoteClientError::RequestBuild { .. } => "remote_request_build",
        RemoteClientError::JoinFailed { .. } => "remote_join_failed",
    }
}

pub(crate) fn build_failed_transcription_row(
    failure: &TranscriptionFailure,
    model: &str,
    recording_file: &str,
) -> serde_json::Value {
    serde_json::json!({
        "text": "Transcription failed - re-transcribe after resolving the issue",
        "model": model,
        "timestamp": chrono::Utc::now().to_rfc3339(),
        "recording_file": recording_file,
        "status": "failed",
        "error_kind": failure.error_kind(),
        "error_detail": failure.message(),
        "error_body": failure.server_error_body(),
        "can_retry_from_history": true,
    })
}

fn build_transcription_job(
    source: TranscriptionSource,
    engine: impl Into<String>,
    model: impl Into<String>,
    spoken_language: Option<String>,
    translate_to_english: bool,
) -> TranscriptionJob {
    TranscriptionJob::from_legacy_settings(
        source,
        engine,
        model,
        spoken_language,
        translate_to_english,
    )
}

fn upload_error_to_string(error: TranscriptionError) -> String {
    if error.code == TranscriptionErrorCode::Timeout {
        return error.user_message;
    }
    error.detail.unwrap_or(error.user_message)
}

/// Build a [`TranscriptionRequest`] for the desktop record→insert hot path from an
/// already-resolved [`ActiveEngineSelection`]. The desktop owns recording history
/// and cleanup, so it passes `CleanupPolicy::CallerOwns`; the executor enforces the
/// interactive timeout/watchdog, Whisper retry, and (idempotent) normalization.
fn build_desktop_transcription_request(
    app: &AppHandle,
    active: &ActiveEngineSelection,
    job: &TranscriptionJob,
    spoken_language: Option<String>,
    audio_path: PathBuf,
    generation: u64,
) -> Result<TranscriptionRequest, TranscriptionFailure> {
    let engine = ProviderEngine::from_engine_str(active.engine_name()).ok_or_else(|| {
        TranscriptionFailure::local(format!(
            "Unknown transcription engine: {}",
            active.engine_name()
        ))
    })?;
    let initial_prompt = if matches!(active, ActiveEngineSelection::Whisper { .. }) {
        compile_whisper_initial_prompt(app, spoken_language.as_deref())
    } else {
        None
    };
    let cancellation = app.state::<AppState>().cancellation_for(generation);

    Ok(TranscriptionRequest {
        source: TranscriptionSource::DesktopRecording,
        audio: TranscriptionAudio::Path {
            path: audio_path,
            format_hint: Some(AudioFormatHint::Wav),
            cleanup: CleanupPolicy::CallerOwns,
        },
        engine: EngineSelection::Explicit {
            engine,
            model: active.model_name().to_string(),
        },
        spoken_language,
        task: job.task,
        context: RequestContext::default(),
        timeout: TimeoutPolicy::Interactive,
        cancellation,
        initial_prompt,
        audio_ctx: None,
        speed_mode_override: None,
        queue_wait: QueueWait::Take(generation),
    })
}

/// Map the executor's typed [`TranscriptionError`] back onto the desktop's
/// `TranscriptionFailure`, preserving the existing failure dispatch (cancel /
/// timeout / generic). Translation failures never reach here — they are a
/// writing-stage outcome, not a transcription failure.
pub(crate) fn desktop_failure_from_transcription_error(
    error: crate::transcription::error::TranscriptionError,
) -> TranscriptionFailure {
    let message = match error.code {
        TranscriptionErrorCode::Cancelled => "Transcription cancelled".to_string(),
        TranscriptionErrorCode::Timeout => "Transcription timed out".to_string(),
        _ => match error.detail {
            Some(detail) if !detail.is_empty() => format!("{}: {}", error.user_message, detail),
            _ => error.user_message,
        },
    };
    TranscriptionFailure::Local {
        message,
        code: Some(error.code),
    }
}

pub(crate) fn is_non_speech_transcript(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "" | "[blank_audio]"
            | "[sound]"
            | "[music]"
            | "[noise]"
            | "[inaudible]"
            | "(silence)"
            | "(music)"
            | "(noise)"
    )
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct UploadDiarizationSegment {
    pub speaker_id: String,
    pub start_ms: u64,
    pub end_ms: u64,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct UploadTranscription {
    pub text: String,
    pub words: Option<Vec<TranscriptionWord>>,
    pub metadata: Option<serde_json::Value>,
}

/// Group diarized words into speaker-attributed paragraphs.
///
/// Words with the same `speaker_id` are joined into a single paragraph prefixed
/// with `"Speaker N: "`. Words without a `speaker_id` continue the current run.
/// Paragraphs are separated by `"\n\n"`.
///
/// Token spacing is handled by [`join_tokens`]: Deepgram bare words get a space
/// inserted between them; Soniox tokens that already carry leading whitespace or
/// start with punctuation are appended as-is.
pub(crate) fn group_words_into_speaker_text(words: &[TranscriptionWord]) -> String {
    if words.is_empty() {
        return String::new();
    }

    let mut paragraphs: Vec<(Option<String>, Vec<String>)> = Vec::new();
    let mut current_speaker: Option<String> = None;
    let mut current_words: Vec<String> = Vec::new();

    for word in words {
        match &word.speaker_id {
            Some(spk) => {
                if Some(spk) != current_speaker.as_ref() && !current_words.is_empty() {
                    paragraphs.push((current_speaker.clone(), std::mem::take(&mut current_words)));
                    current_speaker = Some(spk.clone());
                } else if current_words.is_empty() {
                    current_speaker = Some(spk.clone());
                }
            }
            None => {
                // No speaker tag — treat as continuation of the current run.
            }
        }
        current_words.push(word.text.clone());
    }
    if !current_words.is_empty() {
        paragraphs.push((current_speaker, current_words));
    }

    paragraphs
        .into_iter()
        .map(|(speaker, tokens)| {
            let prefix = match speaker {
                Some(s) => format!("{s}: "),
                None => String::new(),
            };
            format!("{}{}", prefix, join_tokens(&tokens))
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Join transcript tokens with spacing awareness.
///
/// - First token: leading whitespace stripped (handles Soniox leading spaces).
/// - Subsequent tokens: appended as-is if the token starts with whitespace or
///   a punctuation character; otherwise a single space is prepended.
///
/// This keeps Deepgram bare words (`"Hello"`, `"world"`) space-joined while
/// rendering Soniox pre-spaced tokens (`"How"`, `" are"`, `" you"`, `"?"`)
/// correctly without double spaces or stray spaces before punctuation.
fn join_tokens(tokens: &[String]) -> String {
    const PUNCT: &[char] = &[
        '.', ',', '!', '?', ';', ':', ')', ']', '}', '\'', '"', '\u{2026}',
    ];
    let mut out = String::new();
    for (i, token) in tokens.iter().enumerate() {
        if i == 0 {
            out.push_str(token.trim_start());
        } else if token.starts_with(|c: char| c.is_whitespace()) || token.starts_with(PUNCT) {
            out.push_str(token);
        } else {
            out.push(' ');
            out.push_str(token);
        }
    }
    out
}

fn build_remote_transcription_result(
    job: &TranscriptionJob,
    response: crate::remote::server::TranscribeResponse,
) -> TranscriptionResult {
    let mut result = TranscriptionResult::new(job, response.text)
        .with_processing_duration_ms(Some(response.duration_ms));
    result.model = response.model;
    result.transcript_language = response.transcript_language;
    result
}

fn build_writing_history_metadata(
    transcription: &TranscriptionResult,
    writing: Option<&crate::writing::WritingResult>,
) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    map.insert(
        "source".into(),
        serde_json::to_value(transcription.source).unwrap_or(serde_json::Value::Null),
    );
    map.insert("engine".into(), transcription.engine.clone().into());
    if let Some(v) = transcription.timings.audio_duration_ms {
        map.insert("audio_duration_ms".into(), v.into());
    }
    if let Some(v) = transcription.timings.processing_duration_ms {
        map.insert("processing_duration_ms".into(), v.into());
    }
    if let Some(v) = transcription.timings.spans_ms.as_ref() {
        map.insert("timings_ms".into(), v.clone());
    }
    map.insert("diarized".into(), transcription.words.is_some().into());
    if let Some(wr) = writing {
        map.insert(
            "mode".into(),
            serde_json::to_value(wr.mode).unwrap_or(serde_json::Value::Null),
        );
        map.insert("output_language".into(), wr.output_language.clone().into());
        map.insert(
            "transcript_language".into(),
            serde_json::json!(transcription.transcript_language),
        );
        map.insert(
            "spoken_language".into(),
            serde_json::json!(transcription.spoken_language),
        );
        map.insert("ai_applied".into(), wr.ai_applied.into());
        map.insert(
            "applied_operations".into(),
            serde_json::to_value(&wr.applied_operations)
                .unwrap_or(serde_json::Value::Array(vec![])),
        );
        map.insert(
            "warnings".into(),
            serde_json::to_value(&wr.warnings).unwrap_or(serde_json::Value::Array(vec![])),
        );
        map.insert(
            "context_hint".into(),
            serde_json::to_value(&wr.context_hint).unwrap_or(serde_json::Value::Null),
        );
        map.insert(
            "stage_timings".into(),
            serde_json::to_value(&wr.stage_timings).unwrap_or(serde_json::Value::Null),
        );
        if wr.ai_applied && wr.raw_text != wr.final_text {
            map.insert("original_text".into(), wr.raw_text.clone().into());
        }
        if let Some(execution) = wr.ai_execution.as_ref() {
            if !execution.provider_id.is_empty() {
                map.insert("ai_provider".into(), execution.provider_id.clone().into());
            }
            if !execution.model_id.is_empty() {
                map.insert("ai_model".into(), execution.model_id.clone().into());
            }
        }
    }
    serde_json::Value::Object(map)
}

fn record_insertion_timing(metadata: &mut Option<serde_json::Value>, insertion_ms: u64) {
    let Some(serde_json::Value::Object(map)) = metadata.as_mut() else {
        return;
    };
    let stage_timings = map
        .entry("stage_timings".to_string())
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    if let serde_json::Value::Object(stage_map) = stage_timings {
        stage_map.insert("insertion_ms".to_string(), insertion_ms.into());
    }
}

/// Metadata marking a history row whose required AI translation failed: the saved
/// `text` is the raw, untranslated transcript (kept so the user does not lose
/// their words). The frontend surfaces this as a "translation failed" badge so the
/// untranslated row is not mistaken for a successful translation.
pub(crate) fn build_translation_failed_history_metadata(
    target_language: &str,
) -> serde_json::Value {
    serde_json::json!({
        "translation_failed": true,
        "target_language": target_language,
    })
}
fn ai_failure_category(error: &AiProviderError) -> &'static str {
    match error {
        AiProviderError::AgentCli(_) => "cli_error",
        _ => crate::ai::polish::error_category(error),
    }
}

#[cfg(test)]
fn ai_failure_notice(error: &AiProviderError) -> &'static str {
    match error {
        AiProviderError::MissingApiKey => "AI key missing — check Settings",
        AiProviderError::InvalidApiKey => "AI key invalid — check Settings",
        AiProviderError::InvalidModel => "AI model unavailable",
        AiProviderError::UnsupportedProvider => "AI provider not supported",
        AiProviderError::Timeout => "AI service timed out",
        AiProviderError::Canceled => "AI formatting cancelled",
        AiProviderError::RateLimited => "AI rate limited",
        AiProviderError::ServiceUnavailable => "AI service unavailable",
        AiProviderError::Network => "Couldn't reach the AI service",
        AiProviderError::BadResponse => "AI service error",
        AiProviderError::Internal => "AI formatting failed",
        AiProviderError::OutputGuard(_) => "Polish skipped — raw text pasted",
        AiProviderError::AgentCli(_) => "Polish failed",
    }
}

fn ai_failure_payload(error: &AiProviderError) -> serde_json::Value {
    serde_json::json!({
        "category": ai_failure_category(error),
        "message": user_facing_message(error),
    })
}

fn is_ai_auth_error(error: &AiProviderError) -> bool {
    matches!(
        error,
        AiProviderError::MissingApiKey | AiProviderError::InvalidApiKey
    )
}

fn emit_enhancing_failed(app: &AppHandle, error: &AiProviderError) {
    if app.webview_windows().is_empty() {
        return;
    }
    let _ = app.emit("enhancing-failed", ai_failure_payload(error));
}

fn notify_ai_polish_failure(app: &AppHandle, error: &AiProviderError) {
    emit_enhancing_failed(app, error);
    crate::outcome::present(
        app,
        crate::outcome::Scope::take(current_recording_generation()),
        crate::outcome::Outcome::Note(Note::PolishSkipped {
            reason: island::polish_reason(error),
        }),
    );

    if is_ai_auth_error(error) {
        let _ = emit_to_window(
            app,
            "main",
            "ai-enhancement-auth-error",
            "Please check your AI API key in settings.",
        );
    }
}

fn plan_desktop_writing_success(
    transcription: &TranscriptionResult,
    writing_result: &crate::writing::WritingResult,
) -> DesktopWritingSuccessPlan {
    DesktopWritingSuccessPlan {
        final_text: writing_result.final_text.clone(),
        writing_metadata: Some(build_writing_history_metadata(
            transcription,
            Some(writing_result),
        )),
        should_deliver: true,
        save_history_entries: 1,
    }
}

fn resolve_transcription_task_for_audio(
    uses_personal_dictation: bool,
    legacy_translate_to_english: bool,
    stored_transcription_task: Option<&str>,
) -> Result<String, String> {
    if uses_personal_dictation {
        Ok(TRANSCRIPTION_TASK_TRANSCRIBE.to_string())
    } else {
        Ok(normalize_transcription_task(
            stored_transcription_task,
            legacy_translate_to_english,
        ))
    }
}

pub fn compile_remote_request_context(
    app: &tauri::AppHandle,
    transcript_language: Option<&str>,
) -> Option<String> {
    let settings = crate::writing::load_writing_settings(app).ok()?;
    crate::writing::compile_context_for_target(
        &settings,
        transcript_language,
        crate::writing::ProviderContextTarget::WhisperInitialPrompt,
    )
}

pub(crate) fn compile_whisper_initial_prompt(
    app: &AppHandle,
    language: Option<&str>,
) -> Option<String> {
    crate::writing::with_whisper_style_hint(
        compile_remote_request_context(app, language),
        language,
        crate::writing::ProviderContextTarget::WhisperInitialPrompt
            .capabilities()
            .max_bytes,
    )
}

fn build_remote_upload_transcription_request(
    audio_path: &Path,
    audio_data: Vec<u8>,
    job: Option<&TranscriptionJob>,
    request_context: Option<String>,
) -> (RemoteTranscriptionRequest, u64) {
    let audio_path = audio_path.to_string_lossy();
    let timeout_ms = timeout_ms_for_wav_file(audio_path.as_ref(), RemoteTimeoutSource::Upload);
    let request = RemoteTranscriptionRequest::new(audio_data, RemoteTimeoutSource::Upload)
        .with_language_and_task(
            job.and_then(|job| job.spoken_language.clone()),
            job.map(|job| transcription_task_header_value(job.task)),
        )
        .with_context(request_context);

    (request, timeout_ms)
}

fn transcription_task_header_value(task: crate::transcription::TranscriptionTask) -> String {
    match task {
        crate::transcription::TranscriptionTask::Transcribe => "transcribe".to_string(),
        crate::transcription::TranscriptionTask::TranslateToEnglish => {
            "translate_to_english".to_string()
        }
    }
}

fn classify_polish_outcome(
    polish_enabled: bool,
    ai_failed: bool,
    ai_applied: bool,
    preset: crate::ai::prompts::EnhancementPreset,
    ai_execution_recorded: bool,
) -> crate::product_analytics::PolishOutcome {
    if !polish_enabled {
        crate::product_analytics::PolishOutcome::Disabled
    } else if ai_failed {
        crate::product_analytics::PolishOutcome::Fallback
    } else if ai_applied {
        crate::product_analytics::PolishOutcome::Applied
    } else if preset == crate::ai::prompts::EnhancementPreset::PersonalDictation
        || !ai_execution_recorded
    {
        crate::product_analytics::PolishOutcome::Skipped
    } else {
        crate::product_analytics::PolishOutcome::Unchanged
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ai_failure_category, ai_failure_notice, ai_failure_payload, begin_recording_generation,
        build_failed_transcription_row, build_remote_transcription_result,
        build_remote_upload_transcription_request, build_transcription_job,
        build_translation_failed_history_metadata, build_writing_history_metadata,
        classify_polish_outcome, consume_pending_stop_after_start, decide_start_readiness,
        emit_recording_too_short_feedback, finalize_in_flight_audio, is_ai_auth_error,
        is_non_speech_transcript, parakeet_preview_sink_eligible, parakeet_stream_engine_for_model,
        persist_if_current, plan_desktop_writing_success, queue_stop_during_start,
        recording_generation_is_stale, recording_license_state, recording_started_cue_eligible,
        set_in_flight_transcription_audio, should_hide_pill_when_idle, silence_event_runs_in_state,
        silence_timeout_disposition, stop_should_reset_to_idle,
        sync_retranscription_failure_metadata, take_in_flight_transcription_audio,
        transcript_ready_cue_eligible, NormalizedTempFile, RecordingConfig, RecordingLicenseState,
        SilenceDetectorEvent, SilenceTimeoutDisposition, StartReadinessDecision, StopInFlightGuard,
        TranscriptionFailure, TranscriptionStatus,
    };
    use crate::audio::recorder::RecordingReadiness;
    use crate::cloud_stt::CloudProvider;
    use crate::commands::license::{CachedLicense, RuntimeLicenseCache};
    use crate::license::{LicenseState, LicenseStatus};
    use crate::remote::client::{
        calculate_timeout_ms, RemoteClientError, RemoteEndpoint, TranscriptionSource,
    };
    use crate::transcription::error::TranscriptionErrorCode;
    use crate::transcription::executor::ensure_cloud_task_supported;
    use crate::{AppState, RecordingState};
    use reqwest::StatusCode;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use tauri::{Listener, Manager};

    fn cached_license(status: LicenseState) -> CachedLicense {
        CachedLicense::new(LicenseStatus {
            status,
            trial_days_left: None,
            license_type: None,
            expires_at: Some((chrono::Utc::now() + chrono::Duration::days(3)).to_rfc3339()),
            verification_state: None,
            verification_expires_at: None,
        })
    }

    /// A take that owns a saved copy, awaits the kept-audio handoff, then
    /// records History and disarms the copy, as the transcription task does.
    async fn take_with_saved_copy(
        dir: std::path::PathBuf,
        handoff: tokio::sync::oneshot::Receiver<()>,
        history: Arc<Mutex<Vec<String>>>,
    ) {
        let filename = "take.wav".to_string();
        let mut saved_copy = super::UnrecordedCopy::in_dir(dir, Some(filename.clone()));
        let _ = handoff.await;
        history.lock().unwrap().push(filename);
        saved_copy.recorded();
    }

    #[tokio::test]
    async fn an_abort_inside_the_handoff_leaves_no_saved_copy_and_no_history() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("take.wav"), b"audio").unwrap();
        let history = Arc::new(Mutex::new(Vec::new()));
        let (_handoff_done, handoff) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(take_with_saved_copy(
            dir.path().to_path_buf(),
            handoff,
            history.clone(),
        ));
        tokio::task::yield_now().await;

        // Cancel aborts the transcription task while it waits in the handoff.
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());

        assert!(!dir.path().join("take.wav").exists());
        assert!(history.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_completed_handoff_keeps_the_saved_copy_and_its_history_row() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("take.wav"), b"audio").unwrap();
        let history = Arc::new(Mutex::new(Vec::new()));
        let (handoff_done, handoff) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(take_with_saved_copy(
            dir.path().to_path_buf(),
            handoff,
            history.clone(),
        ));
        handoff_done.send(()).unwrap();
        task.await.unwrap();

        assert!(dir.path().join("take.wav").exists());
        assert_eq!(*history.lock().unwrap(), vec!["take.wav".to_string()]);
    }

    fn history_store(
        data_dir: &std::path::Path,
    ) -> (
        tauri::App<tauri::test::MockRuntime>,
        std::sync::Arc<tauri_plugin_store::Store<tauri::test::MockRuntime>>,
    ) {
        use tauri_plugin_store::StoreExt;
        let mut context = tauri::test::mock_context(tauri::test::noop_assets());
        context.config_mut().identifier = data_dir.to_str().unwrap().into();
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .build(context)
            .unwrap();
        let store = app.store("transcriptions.json").unwrap();
        (app, store)
    }

    #[test]
    fn a_committed_history_row_takes_its_copy_in_the_same_step() {
        let root = tempfile::tempdir().unwrap();
        let (_app, store) = history_store(root.path());
        let mut taken = false;

        super::commit_history_row(
            &store,
            "t1",
            serde_json::json!({"recording_file": "take.wav"}),
            || taken = true,
        )
        .unwrap();

        assert!(taken);
        assert_eq!(store.get("t1").unwrap()["recording_file"], "take.wav");
    }

    #[test]
    fn a_history_row_that_fails_to_save_is_taken_back_and_keeps_no_copy() {
        let root = tempfile::tempdir().unwrap();
        let blocker = root.path().join("not-a-dir");
        fs::write(&blocker, b"").unwrap();
        let (_app, store) = history_store(&blocker.join("data"));
        let mut taken = false;

        let saved = super::commit_history_row(
            &store,
            "t1",
            serde_json::json!({"recording_file": "take.wav"}),
            || taken = true,
        );

        assert!(saved.is_err());
        assert!(!taken, "the copy stays owned by the take, which deletes it");
        assert!(store.get("t1").is_none(), "no row names the deleted copy");
    }

    #[test]
    fn an_unrecorded_copy_is_deleted_and_a_recorded_one_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["skipped.wav", "recorded.wav"] {
            fs::write(dir.path().join(name), b"audio").unwrap();
        }
        drop(super::UnrecordedCopy::in_dir(
            dir.path().to_path_buf(),
            Some("skipped.wav".into()),
        ));
        let mut recorded =
            super::UnrecordedCopy::in_dir(dir.path().to_path_buf(), Some("recorded.wav".into()));
        recorded.recorded();
        drop(recorded);
        drop(super::UnrecordedCopy::in_dir(
            dir.path().to_path_buf(),
            None,
        ));

        assert!(!dir.path().join("skipped.wav").exists());
        assert!(dir.path().join("recorded.wav").exists());
    }

    #[test]
    fn recording_started_cue_requires_current_recording_without_pending_stop() {
        assert!(recording_started_cue_eligible(
            false,
            RecordingState::Recording,
            false
        ));
        assert!(!recording_started_cue_eligible(
            true,
            RecordingState::Recording,
            false
        ));
        assert!(!recording_started_cue_eligible(
            false,
            RecordingState::Stopping,
            false
        ));
        assert!(!recording_started_cue_eligible(
            false,
            RecordingState::Recording,
            true
        ));
    }

    #[test]
    fn stale_generation_after_pill_await_aborts_start_continuation() {
        assert!(!super::start_continuation_is_stale(7, 7));
        assert!(super::start_continuation_is_stale(7, 8));
    }

    #[test]
    fn recording_readiness_orders_state_and_cue() {
        assert_eq!(
            decide_start_readiness(
                Some(RecordingReadiness::Ready { first_audio_ms: 42 }),
                false
            ),
            StartReadinessDecision::Ready(42)
        );
        assert_eq!(
            decide_start_readiness(
                Some(RecordingReadiness::Failed("device failed".into())),
                false
            ),
            StartReadinessDecision::Failed("device failed".into())
        );
        assert_eq!(
            decide_start_readiness(None, false),
            StartReadinessDecision::TimedOut
        );
    }

    #[test]
    fn stale_readiness_never_selects_cleanup_or_cue() {
        let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let stale_generation = begin_recording_generation();
        begin_recording_generation();
        for readiness in [
            RecordingReadiness::Ready { first_audio_ms: 42 },
            RecordingReadiness::Failed("old recorder failed".into()),
        ] {
            assert_eq!(
                decide_start_readiness(
                    Some(readiness),
                    recording_generation_is_stale(stale_generation)
                ),
                StartReadinessDecision::Stale
            );
        }
    }

    #[test]
    fn pending_stop_during_readiness_wait_is_consumed_once_without_cue() {
        let requested = std::sync::Mutex::new(None);
        let first_requested = std::time::Instant::now();
        assert!(!queue_stop_during_start(
            crate::RecordingState::Idle,
            &requested,
            7,
            first_requested,
            || crate::RecordingState::Idle,
        ));
        assert!(queue_stop_during_start(
            crate::RecordingState::Starting,
            &requested,
            7,
            first_requested,
            || crate::RecordingState::Starting,
        ));
        let first_stop = consume_pending_stop_after_start(&requested, 7);
        assert_eq!(first_stop, Some(first_requested));
        assert!(!recording_started_cue_eligible(
            first_stop.is_some(),
            RecordingState::Recording,
            false
        ));
        assert!(consume_pending_stop_after_start(&requested, 7).is_none());
        assert!(requested.lock().unwrap().is_none());
    }

    #[test]
    fn queued_stop_keeps_first_request_timestamp() {
        let requested = std::sync::Mutex::new(None);
        let first = std::time::Instant::now();
        let second = first + std::time::Duration::from_millis(20);
        assert!(queue_stop_during_start(
            RecordingState::Starting,
            &requested,
            7,
            first,
            || RecordingState::Starting
        ));
        assert!(queue_stop_during_start(
            RecordingState::Starting,
            &requested,
            7,
            second,
            || RecordingState::Starting
        ));
        assert_eq!(consume_pending_stop_after_start(&requested, 7), Some(first));
    }

    #[test]
    fn stop_reclaims_flag_when_start_consumed_before_stop_queued() {
        let requested = std::sync::Mutex::new(None);
        // Start transitions and consumes an empty flag after stop's first read.
        let initial_state = RecordingState::Starting;
        assert!(consume_pending_stop_after_start(&requested, 7).is_none());
        assert!(!queue_stop_during_start(
            initial_state,
            &requested,
            7,
            std::time::Instant::now(),
            || { RecordingState::Recording }
        ));
        assert!(requested.lock().unwrap().is_none());
    }

    #[test]
    fn stop_returns_when_start_consumes_queued_flag() {
        let requested = std::sync::Mutex::new(None);
        let mut consumed = false;
        assert!(queue_stop_during_start(
            RecordingState::Starting,
            &requested,
            7,
            std::time::Instant::now(),
            || {
                // Start transitions, then consumes the flag before stop's reread.
                consumed = consume_pending_stop_after_start(&requested, 7).is_some();
                RecordingState::Recording
            },
        ));
        assert!(consumed);
        assert!(!recording_started_cue_eligible(
            consumed,
            RecordingState::Recording,
            false
        ));
        assert!(requested.lock().unwrap().is_none());
    }

    #[test]
    fn a_stale_queued_stop_is_never_consumed_by_the_next_take() {
        let requested = std::sync::Mutex::new(None);
        // B published and cleared; A's late stop still saw Starting and queues.
        assert!(queue_stop_during_start(
            RecordingState::Starting,
            &requested,
            7,
            std::time::Instant::now(),
            || RecordingState::Starting,
        ));
        assert!(consume_pending_stop_after_start(&requested, 8).is_none());
        assert!(requested.lock().unwrap().is_none());

        // A's stop cannot replace B's own queued stop either.
        let b_stop = std::time::Instant::now();
        assert!(queue_stop_during_start(
            RecordingState::Starting,
            &requested,
            8,
            b_stop,
            || RecordingState::Starting,
        ));
        assert!(queue_stop_during_start(
            RecordingState::Starting,
            &requested,
            7,
            std::time::Instant::now(),
            || RecordingState::Recording,
        ));
        assert_eq!(
            consume_pending_stop_after_start(&requested, 8),
            Some(b_stop)
        );
    }

    #[test]
    fn transcript_ready_cue_requires_successful_writing_and_delivery() {
        assert!(transcript_ready_cue_eligible(true, true));
        assert!(!transcript_ready_cue_eligible(false, true));
        assert!(!transcript_ready_cue_eligible(true, false));
        assert!(!transcript_ready_cue_eligible(false, false));
    }

    #[test]
    fn polish_attempt_analytics_exclude_literal_preservation() {
        use crate::ai::prompts::EnhancementPreset;
        use crate::product_analytics::PolishOutcome;

        assert_eq!(
            classify_polish_outcome(true, false, false, EnhancementPreset::CleanDictation, false,),
            PolishOutcome::Skipped
        );
        assert_eq!(
            classify_polish_outcome(true, false, false, EnhancementPreset::CleanDictation, true,),
            PolishOutcome::Unchanged
        );
    }

    #[test]
    fn remote_upload_transcription_request_uses_upload_timeout_policy() {
        let audio_path = std::path::Path::new("missing-remote-upload.wav");
        let audio_data = vec![0x12, 0x34, 0x56];

        let (request, timeout_ms) =
            build_remote_upload_transcription_request(audio_path, audio_data.clone(), None, None);

        assert_eq!(request.audio_data, audio_data);
        assert_eq!(request.source, TranscriptionSource::Upload);
        assert_eq!(
            timeout_ms,
            calculate_timeout_ms(0, TranscriptionSource::Upload)
        );
    }

    #[test]
    fn remote_clipboard_transcription_request_uses_upload_timeout_policy() {
        let audio_path = std::path::Path::new("missing-remote-clipboard.wav");
        let audio_data = vec![0x9a, 0xbc, 0xde];

        let (request, timeout_ms) =
            build_remote_upload_transcription_request(audio_path, audio_data.clone(), None, None);

        assert_eq!(request.audio_data, audio_data);
        assert_eq!(request.source, TranscriptionSource::Upload);
        assert_eq!(
            timeout_ms,
            calculate_timeout_ms(0, TranscriptionSource::Upload)
        );
    }

    #[test]
    fn remote_upload_transcription_request_includes_language_and_task() {
        let audio_path = std::path::Path::new("sample.wav");
        let audio_data = vec![1, 2, 3];
        let job = build_transcription_job(
            crate::transcription::TranscriptionSource::AudioFile,
            "whisper",
            "base",
            Some("es".to_string()),
            true,
        );

        let (request, _) =
            build_remote_upload_transcription_request(audio_path, audio_data, Some(&job), None);

        assert_eq!(request.spoken_language.as_deref(), Some("es"));
        assert_eq!(
            request.transcription_task.as_deref(),
            Some("translate_to_english")
        );
    }

    #[test]
    fn remote_upload_transcription_request_attaches_provided_context() {
        let audio_path = std::path::Path::new("sample.wav");

        let (with_context, _) = build_remote_upload_transcription_request(
            audio_path,
            vec![1, 2, 3],
            None,
            Some("Preferred spellings: Voicetypr.".to_string()),
        );
        assert_eq!(
            with_context.context.as_deref(),
            Some("Preferred spellings: Voicetypr.")
        );

        let (without_context, _) =
            build_remote_upload_transcription_request(audio_path, vec![1, 2, 3], None, None);
        assert!(without_context.context.is_none());
    }

    #[test]
    fn recording_too_short_feedback_emits_island_event_without_pill_window() {
        let app = tauri::test::mock_app();
        let short_events = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
        let short_events_for_listener = short_events.clone();
        app.listen_any("recording-too-short", move |event| {
            short_events_for_listener
                .lock()
                .unwrap()
                .push(serde_json::from_str(event.payload()).unwrap());
        });
        assert!(app.get_webview_window("pill").is_none());
        emit_recording_too_short_feedback(app.handle(), "0.5", 42);
        assert_eq!(
            short_events.lock().unwrap().as_slice(),
            &[serde_json::json!({"generation":42,"mode":"toggle","renderer_epoch":0})]
        );
    }

    #[test]
    fn upload_cloud_translate_guard_rejects_unsupported_providers() {
        for provider in CloudProvider::ALL {
            let error = ensure_cloud_task_supported(
                *provider,
                true,
                crate::transcription::TranscriptionSource::AudioFile,
            )
            .expect_err("translate-to-English must be rejected");

            assert_eq!(error.code, TranscriptionErrorCode::EngineUnavailable);
            assert!(error.user_message.contains("translate to English"));
        }
    }

    #[test]
    fn is_non_speech_transcript_matches_blank_and_noise_tokens() {
        assert!(is_non_speech_transcript("[SOUND]"));
        assert!(is_non_speech_transcript("(silence)"));
        assert!(is_non_speech_transcript("[music]"));
        assert!(is_non_speech_transcript("  [NOISE]\n"));
        assert!(is_non_speech_transcript("[InAuDiBlE]"));
    }

    #[test]
    fn is_non_speech_transcript_rejects_prose_and_embedded_tokens() {
        assert!(!is_non_speech_transcript("Please write this down."));
        assert!(!is_non_speech_transcript(
            "The intro has [MUSIC] before speech."
        ));
    }

    #[test]
    fn is_non_speech_transcript_preserves_deliberate_punctuation_and_symbols() {
        for transcript in [".", ". ", "-", "...", "?,", "@", "#", "✅", "42", "....."] {
            assert!(!is_non_speech_transcript(transcript));
        }
    }
    #[test]
    fn remote_transcription_result_preserves_server_metadata() {
        let job = build_transcription_job(
            crate::transcription::TranscriptionSource::DesktopRecording,
            "remote",
            "remote-placeholder",
            Some("en".to_string()),
            false,
        );
        let result = build_remote_transcription_result(
            &job,
            crate::remote::server::TranscribeResponse {
                text: "hello world".to_string(),
                duration_ms: 1234,
                model: "base.en".to_string(),
                transcript_language: Some("en".to_string()),
            },
        );

        assert_eq!(result.raw_text, "hello world");
        assert_eq!(result.model, "base.en");
        assert_eq!(result.transcript_language.as_deref(), Some("en"));
        assert_eq!(result.timings.processing_duration_ms, Some(1234));
    }

    #[test]
    fn build_writing_history_metadata_uses_safe_fields_only() {
        let transcription = crate::transcription::TranscriptionResult::new(
            &build_transcription_job(
                crate::transcription::TranscriptionSource::DesktopRecording,
                "whisper",
                "base",
                Some("en".to_string()),
                false,
            ),
            "raw transcript",
        )
        .with_transcript_language(Some("en".to_string()));
        let writing_result = crate::writing::WritingResult {
            raw_text: "raw transcript".to_string(),
            final_text: "final transcript".to_string(),
            output_language: "en".to_string(),
            mode: crate::ai::prompts::EnhancementPreset::CleanDictation,
            ai_applied: true,
            applied_operations: vec![crate::writing::AppliedWritingOperation {
                kind: crate::writing::WritingOperationKind::AiCleanup,
                detail: "Applied cleanup".to_string(),
            }],
            warnings: vec![],
            context_hint: Some(crate::writing::ContextHint {
                app_name: Some("Slack".to_string()),
                window_title: Some("Secret DM subject line".to_string()),
                process_path: Some("/Applications/Slack.app".to_string()),
                category: Some(crate::writing::AppCategory::Chat),
            }),
            stage_timings: crate::writing::WritingStageTimings {
                deterministic_ms: 12,
                ai_polish_ms: Some(34),
                insertion_ms: None,
            },
            polish_enabled: true,
            ai_execution: Some(crate::writing::AiExecutionMetadata {
                provider_id: "pi".to_string(),
                model_id: "gpt-5.6-luna".to_string(),
            }),
            ai_error: None,
        };

        let metadata = build_writing_history_metadata(&transcription, Some(&writing_result));
        assert_eq!(metadata["output_language"], "en");
        assert!(metadata.get("raw_text").is_none());
        assert!(metadata.get("final_text").is_none());
        assert_eq!(metadata["original_text"], "raw transcript");
        assert_eq!(metadata["stage_timings"]["deterministic_ms"], 12);
        assert_eq!(metadata["stage_timings"]["ai_polish_ms"], 34);

        // Privacy: window_title must NEVER be serialized into history.
        let hint = &metadata["context_hint"];
        assert_eq!(hint["app_name"].as_str().unwrap(), "Slack");
        assert_eq!(hint["category"].as_str().unwrap(), "chat");
        assert!(
            hint.get("window_title").is_none(),
            "window_title must NOT be serialized into history"
        );
        assert_eq!(metadata["ai_provider"].as_str(), Some("pi"));
        assert_eq!(metadata["ai_model"].as_str(), Some("gpt-5.6-luna"));
    }

    #[test]
    fn build_writing_history_metadata_omits_original_text_when_ai_not_applied() {
        let transcription = crate::transcription::TranscriptionResult::new(
            &build_transcription_job(
                crate::transcription::TranscriptionSource::DesktopRecording,
                "whisper",
                "base",
                Some("en".to_string()),
                false,
            ),
            "raw transcript",
        )
        .with_transcript_language(Some("en".to_string()));
        let writing_result = crate::writing::WritingResult {
            raw_text: "raw transcript".to_string(),
            final_text: "deterministic transcript".to_string(),
            output_language: "en".to_string(),
            mode: crate::ai::prompts::EnhancementPreset::CleanDictation,
            ai_applied: false,
            applied_operations: vec![],
            warnings: vec![],
            context_hint: None,
            stage_timings: crate::writing::WritingStageTimings::default(),
            polish_enabled: true,
            ai_execution: None,
            ai_error: None,
        };

        let metadata = build_writing_history_metadata(&transcription, Some(&writing_result));
        assert!(metadata.get("original_text").is_none());
    }

    #[test]
    fn build_writing_history_metadata_omits_original_text_when_raw_equals_final() {
        let transcription = crate::transcription::TranscriptionResult::new(
            &build_transcription_job(
                crate::transcription::TranscriptionSource::DesktopRecording,
                "whisper",
                "base",
                Some("en".to_string()),
                false,
            ),
            "same text",
        )
        .with_transcript_language(Some("en".to_string()));
        let writing_result = crate::writing::WritingResult {
            raw_text: "same text".to_string(),
            final_text: "same text".to_string(),
            output_language: "en".to_string(),
            mode: crate::ai::prompts::EnhancementPreset::CleanDictation,
            ai_applied: true,
            applied_operations: vec![],
            warnings: vec![],
            context_hint: None,
            stage_timings: crate::writing::WritingStageTimings::default(),
            polish_enabled: true,
            ai_execution: None,
            ai_error: None,
        };

        let metadata = build_writing_history_metadata(&transcription, Some(&writing_result));
        assert!(metadata.get("original_text").is_none());
    }

    #[test]
    fn build_translation_failed_history_metadata_marks_untranslated_row() {
        let metadata = build_translation_failed_history_metadata("es");
        assert_eq!(metadata["translation_failed"].as_bool(), Some(true));
        assert_eq!(metadata["target_language"].as_str(), Some("es"));
    }

    #[test]
    fn desktop_ai_polish_failure_delivers_saves_once_and_emits_failure() {
        let transcription = crate::transcription::TranscriptionResult::new(
            &build_transcription_job(
                crate::transcription::TranscriptionSource::DesktopRecording,
                "whisper",
                "base",
                Some("en".to_string()),
                false,
            ),
            "raw transcript",
        )
        .with_transcript_language(Some("en".to_string()));
        let writing_result = crate::writing::WritingResult {
            raw_text: "raw transcript".to_string(),
            final_text: "deterministic transcript".to_string(),
            output_language: "en".to_string(),
            mode: crate::ai::prompts::EnhancementPreset::CleanDictation,
            ai_applied: false,
            applied_operations: vec![crate::writing::AppliedWritingOperation {
                kind: crate::writing::WritingOperationKind::Replacement,
                detail: "Applied replacement".to_string(),
            }],
            warnings: vec![crate::writing::WritingWarning {
                code: "ai_formatting_failed".to_string(),
                message: "AI formatting failed (timed out); used deterministic text instead"
                    .to_string(),
            }],
            context_hint: None,
            stage_timings: crate::writing::WritingStageTimings::default(),
            polish_enabled: true,
            ai_execution: None,
            ai_error: Some(crate::ai::error::AiProviderError::Timeout),
        };

        let plan = plan_desktop_writing_success(&transcription, &writing_result);

        assert!(plan.should_deliver);
        assert_eq!(plan.final_text, "deterministic transcript");
        assert_eq!(plan.save_history_entries, 1);
        assert_eq!(
            writing_result.ai_error,
            Some(crate::ai::error::AiProviderError::Timeout)
        );
        assert_eq!(
            ai_failure_payload(writing_result.ai_error.as_ref().unwrap())["category"].as_str(),
            Some("timeout")
        );
        let metadata = plan.writing_metadata.unwrap();
        assert_eq!(metadata["ai_applied"].as_bool(), Some(false));
        assert_eq!(
            metadata["warnings"][0]["code"].as_str(),
            Some("ai_formatting_failed")
        );
    }

    #[test]
    fn ai_polish_failure_payload_keeps_enhancing_failed_compatible() {
        let payload = ai_failure_payload(&crate::ai::error::AiProviderError::RateLimited);

        assert_eq!(payload["category"], "rate_limited");
        assert_eq!(payload["message"], "rate limited");
    }

    #[test]
    fn ai_polish_failure_notice_returns_short_human_message() {
        let notice = ai_failure_notice(&crate::ai::error::AiProviderError::BadResponse);
        assert_eq!(notice, "AI service error");
        assert!(!notice.contains("unpolished"), "must not say 'unpolished'");
        assert!(
            !notice.contains("bad response"),
            "must not leak raw variant label"
        );
    }

    #[test]
    fn ai_polish_auth_errors_are_detected_for_settings_notice() {
        assert!(is_ai_auth_error(
            &crate::ai::error::AiProviderError::MissingApiKey
        ));
        assert!(is_ai_auth_error(
            &crate::ai::error::AiProviderError::InvalidApiKey
        ));
        assert!(!is_ai_auth_error(
            &crate::ai::error::AiProviderError::Timeout
        ));
    }

    #[test]
    fn ai_polish_failure_categories_cover_empty_and_timeout_fallbacks() {
        assert_eq!(
            ai_failure_category(&crate::ai::error::AiProviderError::BadResponse),
            "bad_response"
        );
        assert_eq!(
            ai_failure_category(&crate::ai::error::AiProviderError::Timeout),
            "timeout"
        );
    }

    #[test]
    fn completed_retranscription_clears_stale_failure_metadata() {
        let mut map = serde_json::Map::new();
        map.insert(
            "recording_file".to_string(),
            serde_json::Value::String("sample.wav".to_string()),
        );
        map.insert(
            "error_kind".to_string(),
            serde_json::Value::String("remote_timeout".to_string()),
        );
        map.insert(
            "error_detail".to_string(),
            serde_json::Value::String("timed out".to_string()),
        );
        map.insert(
            "error_body".to_string(),
            serde_json::Value::String("body".to_string()),
        );
        map.insert(
            "can_retry_from_history".to_string(),
            serde_json::Value::Bool(true),
        );

        sync_retranscription_failure_metadata(&mut map, TranscriptionStatus::Completed, "done");

        assert!(!map.contains_key("error_kind"));
        assert!(!map.contains_key("error_detail"));
        assert!(!map.contains_key("error_body"));
        assert!(!map.contains_key("can_retry_from_history"));
    }

    #[test]
    fn failed_retranscription_rewrites_failure_metadata() {
        let mut map = serde_json::Map::new();
        map.insert(
            "recording_file".to_string(),
            serde_json::Value::String("sample.wav".to_string()),
        );
        map.insert(
            "error_kind".to_string(),
            serde_json::Value::String("remote_timeout".to_string()),
        );
        map.insert(
            "error_detail".to_string(),
            serde_json::Value::String("timed out".to_string()),
        );
        map.insert(
            "error_body".to_string(),
            serde_json::Value::String("body".to_string()),
        );

        sync_retranscription_failure_metadata(
            &mut map,
            TranscriptionStatus::Failed,
            "Re-transcription failed: Error: remote offline",
        );

        assert!(!map.contains_key("error_kind"));
        assert!(!map.contains_key("error_body"));
        assert_eq!(
            map.get("error_detail").and_then(serde_json::Value::as_str),
            Some("Re-transcription failed: Error: remote offline")
        );
        assert_eq!(
            map.get("can_retry_from_history")
                .and_then(serde_json::Value::as_bool),
            Some(true)
        );
    }

    #[test]
    fn stop_in_flight_guard_blocks_duplicates_and_resets_on_drop() {
        let flag = StopInFlightGuard::flag();
        let take = super::current_recording_generation();

        {
            let _guard = StopInFlightGuard::try_acquire(flag.clone(), take)
                .expect("first stop owner should acquire guard");
            assert!(
                StopInFlightGuard::try_acquire(flag.clone(), take).is_none(),
                "duplicate stop owner must be rejected"
            );
        }

        assert!(
            StopInFlightGuard::try_acquire(flag, take).is_some(),
            "dropping the guard should release the stop owner flag"
        );
    }

    #[test]
    fn a_stop_never_takes_over_a_kept_retry_setup() {
        let flag = StopInFlightGuard::flag();
        let take = super::current_recording_generation();

        let setup = StopInFlightGuard::try_acquire_for_retry(flag.clone()).unwrap();
        assert!(StopInFlightGuard::try_acquire(flag.clone(), take).is_none());
        assert!(StopInFlightGuard::try_acquire(flag.clone(), take.wrapping_add(1)).is_none());
        drop(setup);

        let stop = StopInFlightGuard::try_acquire(flag.clone(), take).unwrap();
        assert!(StopInFlightGuard::try_acquire_for_retry(flag.clone()).is_none());
        drop(stop);
        assert!(!StopInFlightGuard::is_held(&flag));
    }

    #[test]
    fn duplicate_stop_no_recorder_does_not_reset_idle_over_owned_flow() {
        assert!(stop_should_reset_to_idle(RecordingState::Recording));
        assert!(stop_should_reset_to_idle(RecordingState::Idle));
        assert!(stop_should_reset_to_idle(RecordingState::Starting));
        assert!(stop_should_reset_to_idle(RecordingState::Error));
        assert!(!stop_should_reset_to_idle(RecordingState::Stopping));
        assert!(!stop_should_reset_to_idle(RecordingState::Transcribing));
    }

    #[test]
    fn silence_terminal_events_are_ignored_outside_recording() {
        assert!(silence_event_runs_in_state(RecordingState::Recording));
        assert!(!silence_event_runs_in_state(RecordingState::Starting));
        assert!(!silence_event_runs_in_state(RecordingState::Stopping));
        assert!(!silence_event_runs_in_state(RecordingState::Transcribing));
        assert!(!silence_event_runs_in_state(RecordingState::Idle));
        assert!(!silence_event_runs_in_state(RecordingState::Error));
    }

    #[test]
    fn silence_timeout_with_speech_transcribes_and_no_speech_discards() {
        // Never-lose-speech: a timeout AFTER captured speech must stop+transcribe,
        // never discard.
        assert_eq!(
            silence_timeout_disposition(SilenceDetectorEvent::TimeoutWithSpeech),
            Some(SilenceTimeoutDisposition::StopAndTranscribe)
        );
        // A timeout with no speech for the whole window discards.
        assert_eq!(
            silence_timeout_disposition(SilenceDetectorEvent::TimeoutNoSpeech),
            Some(SilenceTimeoutDisposition::CancelAndDiscard)
        );
        // Non-terminal events carry no terminal disposition.
        for event in [
            SilenceDetectorEvent::Clear,
            SilenceDetectorEvent::DeadMicWarn,
            SilenceDetectorEvent::LongSilenceWarn,
        ] {
            assert_eq!(silence_timeout_disposition(event), None);
        }
    }

    #[test]
    fn early_pill_is_hidden_only_when_nothing_needs_it() {
        use super::early_pill_unneeded;
        assert!(early_pill_unneeded(
            "when_recording",
            RecordingState::Idle,
            false
        ));
        assert!(early_pill_unneeded(
            "when_recording",
            RecordingState::Error,
            false
        ));
        // A card owns the window, or a newer take is already starting or recording.
        assert!(!early_pill_unneeded(
            "when_recording",
            RecordingState::Idle,
            true
        ));
        assert!(!early_pill_unneeded(
            "when_recording",
            RecordingState::Starting,
            false
        ));
        assert!(!early_pill_unneeded(
            "when_recording",
            RecordingState::Recording,
            false
        ));
        // `always` keeps the window; `never` never showed it early.
        assert!(!early_pill_unneeded("always", RecordingState::Idle, false));
        assert!(!early_pill_unneeded("never", RecordingState::Idle, false));
    }

    #[test]
    fn should_hide_pill_when_idle_for_never() {
        assert!(should_hide_pill_when_idle("never"));
    }

    #[test]
    fn should_hide_pill_when_idle_for_when_recording() {
        assert!(should_hide_pill_when_idle("when_recording"));
    }

    #[test]
    fn should_hide_pill_when_idle_for_always() {
        assert!(!should_hide_pill_when_idle("always"));
    }

    #[test]
    fn recording_license_state_is_loading_when_cache_absent() {
        assert_eq!(
            recording_license_state(&RuntimeLicenseCache::Loading),
            RecordingLicenseState::Loading
        );
    }

    #[test]
    fn recording_license_state_requires_recovery_after_failed_check() {
        assert_eq!(
            recording_license_state(&RuntimeLicenseCache::Failed),
            RecordingLicenseState::CheckFailed
        );
    }

    #[test]
    fn recording_license_state_blocks_expired_license() {
        let cached = cached_license(LicenseState::Expired);
        assert_eq!(
            recording_license_state(&RuntimeLicenseCache::Ready(cached)),
            RecordingLicenseState::Blocked
        );
    }

    #[test]
    fn recording_license_state_requires_verification_after_offline_deadline() {
        let mut cached = cached_license(LicenseState::Licensed);
        cached.status.verification_state = Some(crate::license::LicenseVerificationState::Verified);
        cached.status.verification_expires_at =
            Some(chrono::Utc::now() - chrono::Duration::seconds(1));
        assert_eq!(
            recording_license_state(&RuntimeLicenseCache::Ready(cached)),
            RecordingLicenseState::VerificationRequired
        );
    }

    #[test]
    fn recording_license_state_blocks_missing_license() {
        let cached = cached_license(LicenseState::None);
        assert_eq!(
            recording_license_state(&RuntimeLicenseCache::Ready(cached)),
            RecordingLicenseState::Blocked
        );
    }

    #[test]
    fn recording_license_state_allows_trial_and_licensed() {
        let trial = cached_license(LicenseState::Trial);
        let licensed = cached_license(LicenseState::Licensed);
        assert_eq!(
            recording_license_state(&RuntimeLicenseCache::Ready(trial)),
            RecordingLicenseState::Ready
        );
        assert_eq!(
            recording_license_state(&RuntimeLicenseCache::Ready(licensed)),
            RecordingLicenseState::Ready
        );
    }

    #[test]
    fn normalized_temp_file_removes_file_on_drop() {
        let path =
            std::env::temp_dir().join(format!("voicetypr-normalized-{}.wav", std::process::id()));
        fs::write(&path, b"temp audio").unwrap();

        {
            let temp_file = NormalizedTempFile::new(path.clone());
            assert!(temp_file.path().exists());
        }

        assert!(!path.exists());
    }

    #[test]
    fn failed_history_row_content_is_truthful_and_structured() {
        let row = build_failed_transcription_row(
            &TranscriptionFailure::Remote(RemoteClientError::HttpStatus {
                endpoint: RemoteEndpoint::Transcribe,
                status: StatusCode::BAD_GATEWAY,
                body: Some("upstream unavailable".to_string()),
            }),
            "base.en",
            "recordings/failure.wav",
        );

        assert_eq!(row["status"].as_str().unwrap(), "failed");
        assert_eq!(row["error_kind"].as_str().unwrap(), "remote_http_status");
        assert_eq!(
            row["error_detail"].as_str().unwrap(),
            "Server error: 502 Bad Gateway"
        );
        assert_eq!(
            row["recording_file"].as_str().unwrap(),
            "recordings/failure.wav"
        );
        assert_eq!(row["model"].as_str().unwrap(), "base.en");
        assert!(row["can_retry_from_history"].as_bool().unwrap());
        assert_ne!(
            row["text"].as_str().unwrap(),
            "Remote server unreachable - re-transcribe to get text"
        );
    }

    #[test]
    fn failed_history_row_supports_local_engine_failures() {
        let row = build_failed_transcription_row(
            &TranscriptionFailure::local("Transcription timed out".to_string()),
            "base.en",
            "recordings/failure.wav",
        );
        assert_eq!(row["status"].as_str().unwrap(), "failed");
        assert_eq!(row["error_kind"].as_str().unwrap(), "local");
        assert_eq!(
            row["error_detail"].as_str().unwrap(),
            "Transcription timed out"
        );
        assert!(row["can_retry_from_history"].as_bool().unwrap());
        assert!(row["error_body"].is_null());
    }

    #[test]
    fn an_engine_timeout_is_kept_and_offered_for_retry() {
        let timeout = super::desktop_failure_from_transcription_error(
            crate::transcription::error::TranscriptionError::new(
                TranscriptionErrorCode::Timeout,
                crate::transcription::TranscriptionSource::DesktopRecording,
                "Transcription timed out",
            ),
        );
        for engine in [
            crate::transcription::engines::ActiveEngineSelection::Whisper {
                model_name: "base".into(),
                model_path: std::path::PathBuf::new(),
            },
            crate::transcription::engines::ActiveEngineSelection::Parakeet {
                model_name: "parakeet-tdt-0.6b-v3".into(),
            },
        ] {
            assert!(crate::recording::island::recovery_for_failure(&timeout, &engine).is_some());
        }
        assert!(super::should_save_recording_audio(false, Some(&timeout)));
        assert!(!timeout.message().to_ascii_lowercase().contains("cancelled"));
    }

    #[test]
    fn is_retryable_failure_excludes_cancellation_and_too_short() {
        assert!(
            TranscriptionFailure::local("Transcription timed out".to_string())
                .is_retryable_failure()
        );
        assert!(TranscriptionFailure::local("OpenAI error: 500".to_string()).is_retryable_failure());
        assert!(
            !TranscriptionFailure::local("Transcription cancelled".to_string())
                .is_retryable_failure()
        );
        assert!(
            !TranscriptionFailure::local("Recording too short".to_string()).is_retryable_failure()
        );
    }

    // --- build_writing_history_metadata tests ---

    fn minimal_transcription_result() -> crate::transcription::TranscriptionResult {
        use crate::transcription::{TranscriptionSource, TranscriptionTask, TranscriptionTimings};
        crate::transcription::TranscriptionResult {
            raw_text: "hello world".into(),
            whisper_style_hint_sent: false,
            engine: "whisper".into(),
            model: "base.en".into(),
            spoken_language: Some("en".into()),
            transcript_language: Some("en".into()),
            task: TranscriptionTask::Transcribe,
            source: TranscriptionSource::AudioFile,
            segments: None,
            words: None,
            timings: TranscriptionTimings {
                audio_duration_ms: Some(5000),
                processing_duration_ms: Some(1200),
                spans_ms: None,
            },
        }
    }

    fn minimal_writing_result_with_hint() -> crate::writing::WritingResult {
        crate::writing::WritingResult {
            raw_text: "hello world".into(),
            final_text: "hello world".into(),
            output_language: "en".into(),
            mode: crate::ai::prompts::EnhancementPreset::PersonalDictation,
            ai_applied: true,
            applied_operations: vec![],
            warnings: vec![],
            context_hint: Some(crate::writing::ContextHint {
                app_name: Some("Finder".into()),
                ..Default::default()
            }),
            stage_timings: crate::writing::WritingStageTimings::default(),
            polish_enabled: true,
            ai_execution: None,
            ai_error: None,
        }
    }

    #[test]
    fn writing_metadata_without_writing_has_base_fields_only() {
        let tr = minimal_transcription_result();
        let meta = build_writing_history_metadata(&tr, None);
        let obj = meta.as_object().unwrap();

        // Always-present fields
        assert_eq!(obj["source"].as_str().unwrap(), "audio_file");
        assert_eq!(obj["engine"].as_str().unwrap(), "whisper");
        assert!(!obj["diarized"].as_bool().unwrap());
        assert_eq!(obj["audio_duration_ms"].as_u64().unwrap(), 5000);
        assert_eq!(obj["processing_duration_ms"].as_u64().unwrap(), 1200);

        // Writing-specific fields must be ABSENT
        assert!(
            !obj.contains_key("context_hint"),
            "context_hint must be absent"
        );
        assert!(!obj.contains_key("mode"), "mode must be absent");
        assert!(!obj.contains_key("ai_applied"), "ai_applied must be absent");
        assert!(
            !obj.contains_key("output_language"),
            "output_language must be absent"
        );
        assert!(
            !obj.contains_key("applied_operations"),
            "applied_operations must be absent"
        );
        assert!(!obj.contains_key("warnings"), "warnings must be absent");
    }

    #[test]
    fn writing_metadata_diarized_true_when_words_present() {
        let mut tr = minimal_transcription_result();
        tr.words = Some(vec![]);
        let meta = build_writing_history_metadata(&tr, None);
        assert!(meta["diarized"].as_bool().unwrap());
    }

    #[test]
    fn writing_metadata_timings_omitted_when_none() {
        let mut tr = minimal_transcription_result();
        tr.timings.audio_duration_ms = None;
        tr.timings.processing_duration_ms = None;
        let meta = build_writing_history_metadata(&tr, None);
        let obj = meta.as_object().unwrap();
        assert!(!obj.contains_key("audio_duration_ms"));
        assert!(!obj.contains_key("processing_duration_ms"));
    }

    #[test]
    fn writing_metadata_with_writing_result_includes_all_fields() {
        let tr = minimal_transcription_result();
        let wr = minimal_writing_result_with_hint();
        let meta = build_writing_history_metadata(&tr, Some(&wr));
        let obj = meta.as_object().unwrap();

        // Base fields still present
        assert_eq!(obj["source"].as_str().unwrap(), "audio_file");
        assert_eq!(obj["engine"].as_str().unwrap(), "whisper");
        assert!(!obj["diarized"].as_bool().unwrap());

        // Writing fields present
        assert_eq!(obj["mode"].as_str().unwrap(), "PersonalDictation");
        assert_eq!(obj["output_language"].as_str().unwrap(), "en");
        assert!(obj["ai_applied"].as_bool().unwrap());
        assert!(obj.contains_key("applied_operations"));
        assert!(obj.contains_key("warnings"));

        // context_hint present with expected values
        let hint = &obj["context_hint"];
        assert_eq!(hint["app_name"].as_str().unwrap(), "Finder");
    }

    // --- save_transcription metadata persistence ---

    #[test]
    fn save_transcription_with_metadata_sets_writing_key() {
        // Verify the JSON assembly logic: Some(metadata) → data["writing"] is populated.
        let metadata =
            serde_json::json!({ "source": "audio_file", "engine": "whisper", "diarized": false });
        let mut data = serde_json::json!({ "text": "hi", "model": "base.en", "timestamp": "t" });
        if let Some(m) = Some(metadata.clone()) {
            data["writing"] = m;
        }
        assert_eq!(data["writing"]["source"].as_str().unwrap(), "audio_file");
        assert!(!data["writing"]["diarized"].as_bool().unwrap());
    }

    #[test]
    fn save_transcription_without_metadata_no_writing_key() {
        // Verify the JSON assembly logic: None → data["writing"] is absent.
        let mut data = serde_json::json!({ "text": "hi", "model": "base.en", "timestamp": "t" });
        let writing_metadata: Option<serde_json::Value> = None;
        if let Some(m) = writing_metadata {
            data["writing"] = m;
        }
        assert!(!data.as_object().unwrap().contains_key("writing"));
    }

    #[test]
    fn ai_failure_notice_network_returns_short_human_message() {
        use crate::ai::error::AiProviderError;
        let notice = ai_failure_notice(&AiProviderError::Network);
        assert_eq!(notice, "Couldn't reach the AI service");
        // Must not expose internal error jargon or the old "unpolished text" phrasing
        assert!(!notice.contains("unpolished"));
        assert!(!notice.contains("inserted"));
        assert!(notice.len() < 60);
    }

    #[test]
    fn ai_failure_notice_auth_errors_stay_short_and_calm() {
        use crate::ai::error::AiProviderError;
        for variant in [
            AiProviderError::MissingApiKey,
            AiProviderError::InvalidApiKey,
        ] {
            let notice = ai_failure_notice(&variant);
            assert!(
                !notice.contains("unpolished"),
                "must not say 'unpolished': {notice}"
            );
            assert!(
                !notice.contains("AI polish failed"),
                "must not expose internal prefix: {notice}"
            );
            assert!(notice.len() < 60, "must be short: {notice}");
        }
    }

    #[test]
    fn ai_failure_notice_covers_all_variants_without_internal_strings() {
        use crate::ai::error::AiProviderError;
        let variants = [
            AiProviderError::MissingApiKey,
            AiProviderError::InvalidApiKey,
            AiProviderError::InvalidModel,
            AiProviderError::UnsupportedProvider,
            AiProviderError::Timeout,
            AiProviderError::Canceled,
            AiProviderError::RateLimited,
            AiProviderError::ServiceUnavailable,
            AiProviderError::Network,
            AiProviderError::BadResponse,
            AiProviderError::Internal,
        ];
        for variant in variants {
            let notice = ai_failure_notice(&variant);
            assert!(
                !notice.contains("unpolished"),
                "internal phrasing in: {notice}"
            );
            assert!(
                !notice.contains("AI polish failed"),
                "internal prefix in: {notice}"
            );
            assert!(notice.len() < 60, "too long: {notice}");
            // Must start with something legible (not lowercase "ai" etc.)
            assert!(
                notice.starts_with(|c: char| c.is_uppercase() || c == '\''),
                "should start with uppercase or apostrophe: {notice}"
            );
        }
    }

    fn unique_side_effect_path(label: &str) -> std::path::PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!("voicetypr-{label}-{}-{n}.json", std::process::id()))
    }

    #[test]
    fn persist_if_current_skips_stale_generation_and_cancel() {
        let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let app_state = AppState::new();
        let generation = begin_recording_generation();
        let mut commits = 0;

        let committed = persist_if_current(&app_state, generation, || {
            commits += 1;
            "committed"
        });
        assert_eq!(committed, Some("committed"));
        assert_eq!(commits, 1);

        let stale_generation = generation;
        let _new_generation = begin_recording_generation();
        let skipped_stale = persist_if_current(&app_state, stale_generation, || {
            commits += 1;
            "stale"
        });
        assert_eq!(skipped_stale, None);
        assert_eq!(commits, 1, "stale generation must not run commit");

        let current_generation = begin_recording_generation();
        app_state.request_cancellation();
        let skipped_cancel = persist_if_current(&app_state, current_generation, || {
            commits += 1;
            "cancelled"
        });
        assert_eq!(skipped_cancel, None);
        assert_eq!(commits, 1, "cancelled generation must not run commit");
    }

    #[tokio::test(flavor = "current_thread")]
    #[allow(clippy::await_holding_lock)] // process-wide test serialization lock; current-thread runtime
    async fn stale_task_cannot_clear_newer_in_flight_tracker() {
        let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let stale_generation = begin_recording_generation();
        let stale_path = unique_side_effect_path("stale-audio");
        fs::write(&stale_path, b"stale audio").unwrap();
        set_in_flight_transcription_audio(stale_generation, stale_path.clone());

        let newer_generation = begin_recording_generation();
        let newer_path = unique_side_effect_path("newer-audio");
        fs::write(&newer_path, b"newer audio").unwrap();
        set_in_flight_transcription_audio(newer_generation, newer_path.clone());

        let stale_path_for_task = stale_path.clone();
        tokio::spawn(async move {
            finalize_in_flight_audio(stale_generation, &stale_path_for_task);
        })
        .await
        .unwrap();

        assert!(
            !stale_path.exists(),
            "stale task still removes its own temp file"
        );
        let tracked = take_in_flight_transcription_audio();
        assert_eq!(
            tracked.as_ref(),
            Some(&newer_path),
            "stale finalization must not clear the newer generation tracker"
        );
        if let Some(path) = tracked {
            let _ = fs::remove_file(path);
        }
    }

    #[tokio::test(flavor = "current_thread")]
    #[allow(clippy::await_holding_lock)] // process-wide test serialization lock; current-thread runtime
    async fn failed_history_after_late_cancel_is_skipped_at_commit_site() {
        let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let generation = begin_recording_generation();
        let app_state = Arc::new(AppState::new());
        let history_path = unique_side_effect_path("failed-history");
        let row = build_failed_transcription_row(
            &TranscriptionFailure::local("Transcription timed out".to_string()),
            "base.en",
            "recording.wav",
        );
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let (go_tx, go_rx) = tokio::sync::oneshot::channel();
        let state_for_task = app_state.clone();
        let path_for_task = history_path.clone();

        let task = tokio::spawn(async move {
            ready_tx.send(()).unwrap();
            go_rx.await.unwrap();
            persist_if_current(state_for_task.as_ref(), generation, || {
                fs::write(&path_for_task, row.to_string()).unwrap();
            })
        });

        ready_rx.await.unwrap();
        app_state.request_cancellation();
        go_tx.send(()).unwrap();

        assert_eq!(task.await.unwrap(), None);
        assert!(
            !history_path.exists(),
            "late cancel must skip the failed-history write"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    #[allow(clippy::await_holding_lock)] // process-wide test serialization lock; current-thread runtime
    async fn translation_failed_history_after_late_cancel_is_skipped_at_commit_site() {
        let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let generation = begin_recording_generation();
        let app_state = Arc::new(AppState::new());
        let history_path = unique_side_effect_path("translation-history");
        let row = serde_json::json!({
            "text": "raw transcript",
            "model": "base.en",
            "timestamp": chrono::Utc::now().to_rfc3339(),
            "writing": build_translation_failed_history_metadata("es"),
        });
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let (go_tx, go_rx) = tokio::sync::oneshot::channel();
        let state_for_task = app_state.clone();
        let path_for_task = history_path.clone();

        let task = tokio::spawn(async move {
            ready_tx.send(()).unwrap();
            go_rx.await.unwrap();
            persist_if_current(state_for_task.as_ref(), generation, || {
                fs::write(&path_for_task, row.to_string()).unwrap();
            })
        });

        ready_rx.await.unwrap();
        app_state.request_cancellation();
        go_tx.send(()).unwrap();

        assert_eq!(task.await.unwrap(), None);
        assert!(
            !history_path.exists(),
            "late cancel must skip the translation-failed history write"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    #[allow(clippy::await_holding_lock)] // process-wide test serialization lock; current-thread runtime
    async fn cancel_between_gate_and_spawned_history_save_is_rechecked_inside_task() {
        let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let generation = begin_recording_generation();
        let app_state = Arc::new(AppState::new());
        let history_path = unique_side_effect_path("spawned-history");
        assert!(
            !super::delivery_aborted(app_state.is_cancellation_requested(), generation),
            "outer delivery gate passes before the spawned save is queued"
        );

        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let (go_tx, go_rx) = tokio::sync::oneshot::channel();
        let state_for_task = app_state.clone();
        let path_for_task = history_path.clone();

        let save_task = tokio::spawn(async move {
            ready_tx.send(()).unwrap();
            go_rx.await.unwrap();
            persist_if_current(state_for_task.as_ref(), generation, || {
                fs::write(&path_for_task, "history row").unwrap();
            })
        });

        ready_rx.await.unwrap();
        app_state.request_cancellation();
        go_tx.send(()).unwrap();

        assert_eq!(save_task.await.unwrap(), None);
        assert!(
            !history_path.exists(),
            "spawned history task must recheck cancellation at the write site"
        );
    }
    // ── Cloud WS-final authority (plans 043b + 044) ──────────────────────
    // All tests below touch the global CLOUD_WS_FINAL map, so they serialize and
    // use disjoint generation keys as belt-and-braces.
    static CLOUD_WS_FINAL_GUARD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    fn insert_ws_final(
        generation: u64,
        rx: tokio::sync::oneshot::Receiver<Result<String, crate::cloud_stt::common::SttError>>,
    ) {
        super::CLOUD_WS_FINAL
            .lock()
            .unwrap()
            .insert(generation, (crate::cloud_stt::CloudProvider::Soniox, rx));
    }

    #[tokio::test]
    async fn ws_final_returns_text_on_matching_generation() {
        let _guard = CLOUD_WS_FINAL_GUARD.lock().await;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let _ = tx.send(Ok("hello".to_string()));
        insert_ws_final(42, rx);
        let result = super::take_cloud_ws_final(42, crate::cloud_stt::CloudProvider::Soniox).await;
        assert_eq!(result.as_deref(), Some("hello"));
        // Entry consumed by take.
        assert!(!super::CLOUD_WS_FINAL.lock().unwrap().contains_key(&42));
    }

    #[tokio::test]
    async fn ws_final_mismatched_take_never_consumes_another_generations_entry() {
        // Codex 043b finding: a delayed OLDER task must not consume-and-discard a
        // NEWER recording's receiver. take(200) leaves generation 100's entry alone.
        let _guard = CLOUD_WS_FINAL_GUARD.lock().await;
        let (tx, rx) = tokio::sync::oneshot::channel();
        insert_ws_final(100, rx);
        assert_eq!(
            super::take_cloud_ws_final(200, crate::cloud_stt::CloudProvider::Soniox).await,
            None
        );
        assert!(
            super::CLOUD_WS_FINAL.lock().unwrap().contains_key(&100),
            "generation 100's receiver must survive a mismatched take"
        );
        // And generation 100 can still take its own WS final afterwards.
        let _ = tx.send(Ok("still mine".to_string()));
        assert_eq!(
            super::take_cloud_ws_final(100, crate::cloud_stt::CloudProvider::Soniox)
                .await
                .as_deref(),
            Some("still mine")
        );
    }

    #[tokio::test]
    async fn ws_final_none_on_error_result() {
        let _guard = CLOUD_WS_FINAL_GUARD.lock().await;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let _ = tx.send(Err(crate::cloud_stt::common::SttError::Network));
        insert_ws_final(7, rx);
        assert_eq!(
            super::take_cloud_ws_final(7, crate::cloud_stt::CloudProvider::Soniox).await,
            None
        );
    }

    #[tokio::test]
    async fn ws_final_none_on_whitespace_only_text() {
        let _guard = CLOUD_WS_FINAL_GUARD.lock().await;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let _ = tx.send(Ok("   ".to_string()));
        insert_ws_final(9, rx);
        assert_eq!(
            super::take_cloud_ws_final(9, crate::cloud_stt::CloudProvider::Soniox).await,
            None
        );
    }

    #[tokio::test]
    async fn ws_final_from_another_provider_is_rejected() {
        let _guard = CLOUD_WS_FINAL_GUARD.lock().await;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let _ = tx.send(Ok("soniox text".to_string()));
        insert_ws_final(13, rx);
        assert_eq!(
            super::take_cloud_ws_final(13, crate::cloud_stt::CloudProvider::Deepgram).await,
            None
        );
        assert!(!super::CLOUD_WS_FINAL.lock().unwrap().contains_key(&13));
    }

    #[tokio::test]
    async fn ws_final_none_quickly_when_sender_dropped() {
        let _guard = CLOUD_WS_FINAL_GUARD.lock().await;
        let (tx, rx) = tokio::sync::oneshot::channel();
        insert_ws_final(11, rx);
        drop(tx);
        let start = std::time::Instant::now();
        let result = super::take_cloud_ws_final(11, crate::cloud_stt::CloudProvider::Soniox).await;
        let elapsed = start.elapsed();
        assert_eq!(result, None);
        // oneshot close resolves immediately — must NOT wait the full 4s timeout.
        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "ws_final took {elapsed:?} on dropped sender; expected near-instant"
        );
    }
    /// Build a minimal RecordingConfig pinned to the Parakeet engine with a
    /// non-empty model. Only the guard-relevant fields matter; the rest are
    /// inert defaults.
    fn parakeet_recording_config() -> RecordingConfig {
        RecordingConfig {
            show_pill_widget: true,
            pill_indicator_mode: "when_recording".to_string(),
            ai_enabled: false,
            ai_provider: String::new(),
            ai_model: String::new(),
            current_model: "parakeet-rtc-1.6b".to_string(),
            current_engine: "parakeet".to_string(),
            speech_language: "en".to_string(),
            language: crate::menu::languages::LanguageResolution::Honoured {
                language: "en".to_string(),
            },
            transcription_task: "transcribe".to_string(),
            final_text_language: "en".to_string(),
            show_recording_status: true,
            loaded_at: std::time::Instant::now(),
        }
    }

    #[test]
    fn soniox_stream_sink_eligibility_requires_transcribe_and_key() {
        let mut config = parakeet_recording_config();
        config.current_engine = "soniox".to_string();
        assert!(super::soniox_stream_sink_eligible(
            true, true, &config, true
        ));
        assert!(!super::soniox_stream_sink_eligible(
            true, true, &config, false
        ));
        assert!(!super::soniox_stream_sink_eligible(
            false, true, &config, true
        ));
        assert!(!super::soniox_stream_sink_eligible(
            true, false, &config, true
        ));

        config.transcription_task = "translate_to_english".to_string();
        assert!(!super::soniox_stream_sink_eligible(
            true, true, &config, true
        ));

        config.transcription_task = "transcribe".to_string();
        for engine in ["deepgram", "whisper", "parakeet"] {
            config.current_engine = engine.to_string();
            assert!(!super::soniox_stream_sink_eligible(
                true, true, &config, true
            ));
        }
    }

    #[test]
    fn soniox_stream_sink_without_preview_resolves_final_without_events() {
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        let mut outcome = super::SonioxStreamOutcome {
            session_id: 1,
            revision: Arc::new(AtomicU64::new(0)),
            show_preview: false,
            final_tx: Some(tx),
        };
        let mut events = Vec::new();
        assert_eq!(
            outcome.finalize_result(Ok("hello".to_string()), 0, |event| events.push(event)),
            Some("hello".to_string())
        );
        assert_eq!(rx.try_recv().unwrap().unwrap(), "hello");
        assert!(events.is_empty());

        let (tx, mut rx) = tokio::sync::oneshot::channel();
        outcome.final_tx = Some(tx);
        assert_eq!(
            outcome.finalize_result(Ok("incomplete".to_string()), 1, |event| events.push(event)),
            Some("incomplete".to_string())
        );
        assert!(rx.try_recv().unwrap().is_err());
        assert!(events.is_empty());

        let (tx, mut rx) = tokio::sync::oneshot::channel();
        outcome.final_tx = Some(tx);
        assert_eq!(
            outcome.finalize_result(
                Err(crate::cloud_stt::common::SttError::Network),
                0,
                |event| events.push(event),
            ),
            None
        );
        assert!(rx.try_recv().unwrap().is_err());
        assert!(events.is_empty());

        let (tx, mut rx) = tokio::sync::oneshot::channel();
        outcome.final_tx = Some(tx);
        outcome.cancel(|event| events.push(event));
        assert!(matches!(
            rx.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Closed)
        ));
        assert!(events.is_empty());
    }

    #[test]
    fn soniox_stream_sink_with_preview_keeps_final_error_cancelled_events() {
        use crate::transcription::stream::TranscriptionStreamEvent;

        let (tx, mut rx) = tokio::sync::oneshot::channel();
        let mut outcome = super::SonioxStreamOutcome {
            session_id: 1,
            revision: Arc::new(AtomicU64::new(0)),
            show_preview: true,
            final_tx: Some(tx),
        };
        let mut events = Vec::new();
        outcome.finalize_result(Ok("hello".to_string()), 0, |event| events.push(event));
        assert_eq!(rx.try_recv().unwrap().unwrap(), "hello");
        assert!(matches!(events[0], TranscriptionStreamEvent::Final { .. }));

        let (tx, mut rx) = tokio::sync::oneshot::channel();
        outcome.final_tx = Some(tx);
        outcome.finalize_result(
            Err(crate::cloud_stt::common::SttError::Network),
            0,
            |event| events.push(event),
        );
        assert!(rx.try_recv().unwrap().is_err());
        assert!(matches!(events[1], TranscriptionStreamEvent::Error { .. }));

        outcome.cancel(|event| events.push(event));
        assert!(matches!(
            events[2],
            TranscriptionStreamEvent::Cancelled { .. }
        ));
    }

    /// Regression: persistent dev flags (`streaming_tap_enabled` +
    /// `streaming_engine_enabled` in settings) make the tap/engine booleans
    /// `true` even in regular mode — `start_recording` computes them as
    /// `live_preview_mode || dev_*_enabled`. The Whisper/Deepgram factories
    /// guard with `!live_preview_mode`, but the Parakeet factory historically
    /// omitted it. Without that guard, regular mode falls through
    /// to `SlidingWindow`, which permanently bakes chunk tokens into a garbled
    /// live preview. The guard must return `None` so no Parakeet preview sink is
    /// built in regular mode, while still building one in live-preview mode.
    #[test]
    fn parakeet_stream_sink_factory_skips_regular_mode_with_dev_flags() {
        let config = parakeet_recording_config();

        // Regular mode: dev flags ON, live preview OFF → must be ineligible.
        // This is the regression: `start_recording` computes the tap/engine
        // booleans as `live_preview_mode || dev_*_enabled`, so persistent dev
        // flags make them `true` even outside live-preview. Without the
        // `live_preview_mode` term in the guard, the factory would proceed and
        // select SlidingWindow — which bakes chunk tokens permanently into a
        // garbled preview. This assertion fails without the fix.
        assert!(
            !parakeet_preview_sink_eligible(true, true, false, &config),
            "Parakeet preview must be ineligible in regular mode even with dev flags"
        );

        // Live-preview mode: same dev flags, live preview ON → eligible on macOS
        // (decode-ahead preview path preserved); the Windows ONNX backend is
        // final-only, so it stays ineligible there.
        assert_eq!(
            parakeet_preview_sink_eligible(true, true, true, &config),
            cfg!(target_os = "macos"),
            "Parakeet preview eligibility in live-preview mode"
        );

        // Guard still honors the other terms regardless of live-preview mode.
        assert!(
            !parakeet_preview_sink_eligible(true, true, true, &empty_model_config()),
            "Parakeet preview must be ineligible when no model is loaded"
        );
        let mut wrong_engine = parakeet_recording_config();
        wrong_engine.current_engine = "whisper".to_string();
        assert!(
            !parakeet_preview_sink_eligible(true, true, true, &wrong_engine),
            "Parakeet preview must be ineligible for a non-parakeet engine"
        );
    }

    #[test]
    fn parakeet_models_route_to_their_streaming_engines() {
        use crate::parakeet::messages::ParakeetStreamEngine;

        assert_eq!(
            parakeet_stream_engine_for_model("parakeet-tdt-0.6b-v3"),
            Some(ParakeetStreamEngine::DecodeAhead)
        );
        assert_eq!(
            parakeet_stream_engine_for_model("parakeet-ultra"),
            Some(ParakeetStreamEngine::DecodeAhead)
        );
        assert_eq!(
            parakeet_stream_engine_for_model("parakeet-unified-640ms"),
            Some(ParakeetStreamEngine::UnifiedEnglish)
        );
        assert_eq!(
            parakeet_stream_engine_for_model("nemotron-multilingual-1120ms"),
            Some(ParakeetStreamEngine::NemotronMultilingual)
        );
        assert_eq!(
            parakeet_stream_engine_for_model("cohere-transcribe-2-nano-8bit"),
            None,
            "Cohere has no streaming decode, so it dictates without live preview"
        );
        assert_eq!(
            parakeet_stream_engine_for_model("cohere-transcribe-2-nano-full"),
            None
        );
    }

    /// RecordingConfig with an empty model — exercises the `!model.is_empty()`
    /// arm of the guard independently.
    fn empty_model_config() -> RecordingConfig {
        let mut config = parakeet_recording_config();
        config.current_model = String::new();
        config
    }
}

/// Cached recording configuration to avoid repeated store access during transcription flow
/// Cache is invalidated when settings change via update hooks
#[derive(Clone, Debug)]
pub struct RecordingConfig {
    pub show_pill_widget: bool,
    pub pill_indicator_mode: String, // "never", "always", or "when_recording"
    pub ai_enabled: bool,
    pub ai_provider: String,
    pub ai_model: String,
    pub current_model: String,
    pub current_engine: String,
    /// The language the source is asked for (see `language` for why).
    pub speech_language: String,
    /// The user's language against the active source.
    pub language: crate::menu::languages::LanguageResolution,
    pub transcription_task: String,
    pub final_text_language: String,
    pub show_recording_status: bool,
    // Internal cache metadata
    loaded_at: Instant,
}

impl RecordingConfig {
    /// Maximum age of cache before considering it stale (5 minutes)
    const MAX_CACHE_AGE: std::time::Duration = std::time::Duration::from_secs(5 * 60);

    /// Load all recording-relevant settings from store in one operation
    pub async fn load_from_store<R: Runtime>(app: &AppHandle<R>) -> Result<Self, String> {
        let store = app.store("settings").map_err(|e| e.to_string())?;

        let show_pill_widget = store
            .get("show_pill_widget")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let stored_mode = store
            .get("pill_indicator_mode")
            .and_then(|v| v.as_str().map(|s| s.to_string()));
        let legacy_show = store.get("show_pill_indicator").and_then(|v| v.as_bool());
        let pill_indicator_mode = resolve_pill_indicator_mode(
            stored_mode.clone(),
            legacy_show,
            Settings::default().pill_indicator_mode,
        );
        log::debug!(
            "pill_visibility: recording config loaded show_pill_widget={} pill_indicator_mode='{}' stored={:?} legacy_show={:?}",
            show_pill_widget,
            pill_indicator_mode,
            stored_mode,
            legacy_show
        );

        let legacy_speech_language = store
            .get("language")
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or_else(|| Settings::default().speech_language.clone());
        let legacy_translate_to_english = store
            .get("translate_to_english")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let speech_language = store
            .get("speech_language")
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or(legacy_speech_language);
        let ai_enabled = store
            .get("ai_enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let stored_transcription_task = store
            .get("transcription_task")
            .and_then(|v| v.as_str().map(|s| s.to_string()));
        let transcription_task = normalize_transcription_task(
            stored_transcription_task.as_deref(),
            legacy_translate_to_english,
        );
        let stored_final_text_language = store
            .get("final_text_language")
            .and_then(|v| v.as_str().map(|s| s.to_string()));
        let final_text_language = normalize_final_text_language(
            stored_final_text_language.as_deref(),
            &transcription_task,
        );

        let config = Self {
            show_pill_widget,
            pill_indicator_mode,
            ai_enabled,
            ai_provider: store
                .get("ai_provider")
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .unwrap_or_default(),
            ai_model: store
                .get("ai_model")
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .unwrap_or_else(|| "".to_string()),
            current_model: store
                .get("current_model")
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .unwrap_or_else(|| "".to_string()),
            current_engine: store
                .get("current_model_engine")
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .unwrap_or_else(|| "whisper".to_string()),
            language: crate::menu::languages::LanguageResolution::Honoured {
                language: speech_language.clone(),
            },
            speech_language,
            transcription_task,
            final_text_language,
            show_recording_status: store
                .get("show_recording_status")
                .and_then(|v| v.as_bool())
                .unwrap_or(true),
            loaded_at: Instant::now(),
        };
        let mut config = config;
        config.language = super::speech_language::resolve_for_active_source(
            app,
            &config.current_engine,
            &config.current_model,
            &config.speech_language,
        )
        .await;
        if let Some(used) = config.language.used() {
            config.speech_language = used.to_string();
        }
        Ok(config)
    }

    /// Check if this cache entry is still fresh
    pub fn is_fresh(&self) -> bool {
        self.loaded_at.elapsed() < Self::MAX_CACHE_AGE
    }
}

// Implement UnwindSafe traits for panic testing compatibility
impl UnwindSafe for RecordingConfig {}
impl RefUnwindSafe for RecordingConfig {}

/// Decide whether the audio for a just-finished transcription should be
/// persisted to the recordings directory.
///
/// `discard` is true when the result must NOT reach the user — either because
/// they cancelled, or because a newer recording started beneath this task
/// (stale generation). PRIVACY: discarded audio is never written to disk, even
/// on a success or a normally-saveable (retryable) failure.
///
/// - `discard == true`           ⇒ never save.
/// - `Ok` (failure is `None`)    ⇒ save (preserves re-transcribable speech).
/// - retryable failure           ⇒ save (preserves the clip for History retry).
/// - non-retryable failure       ⇒ don't save (too-short clip, cancelled engine…).
pub(crate) fn should_save_recording_audio(
    discard: bool,
    failure: Option<&TranscriptionFailure>,
) -> bool {
    if discard {
        return false;
    }
    match failure {
        None => true,
        Some(failure) => failure.is_retryable_failure(),
    }
}

async fn maybe_save_recording_if_current(
    app: &AppHandle,
    generation: u64,
    audio_path: &Path,
) -> Option<String> {
    save_recording_internal(app, audio_path, true, Some(generation)).await
}

/// Internal function to save recording with optional settings check
async fn save_recording_internal(
    app: &AppHandle,
    audio_path: &Path,
    check_settings: bool,
    generation: Option<u64>,
) -> Option<String> {
    // Get settings store for retention policy and save_recordings check.
    let store = match app.store("settings") {
        Ok(s) => s,
        Err(e) => {
            log::warn!("Failed to get settings store: {}", e);
            // If we can't get settings, still save for preservation purposes
            if check_settings {
                return None;
            }
            // For forced saves (preserve on failure), continue without store
            // We'll skip retention cleanup in this case
            return save_recording_without_cleanup(app, audio_path, generation).await;
        }
    };

    if check_settings {
        let save_recordings = store
            .get("save_recordings")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        if !save_recordings {
            log::debug!("save_recordings is disabled, skipping recording persistence");
            return None;
        }
    }

    // Get recordings directory
    let recordings_dir = match app.path().app_data_dir() {
        Ok(dir) => dir.join("recordings"),
        Err(e) => {
            log::error!("Failed to get app data directory: {}", e);
            return None;
        }
    };

    // Create recordings directory if it doesn't exist
    if let Err(e) = std::fs::create_dir_all(&recordings_dir) {
        log::error!("Failed to create recordings directory: {}", e);
        return None;
    }

    // Generate filename: timestamp_uuid.wav
    let timestamp = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S");
    let uuid_part = uuid::Uuid::new_v4().to_string()[..8].to_string();
    let filename = format!("{}_{}.wav", timestamp, uuid_part);
    let dest_path = recordings_dir.join(&filename);

    // Copy the file to persistent storage. The gated production path enters the
    // chokepoint immediately before the synchronous copy.
    let copy_result = match generation {
        Some(generation) => {
            let app_state = app.state::<AppState>();
            persist_if_current(&app_state, generation, || {
                std::fs::copy(audio_path, &dest_path)
            })
        }
        None => Some(std::fs::copy(audio_path, &dest_path)),
    };

    match copy_result {
        None => {
            log::info!(
                "Skipped recording persistence for stale/cancelled generation {}",
                generation.unwrap_or_default()
            );
            None
        }
        Some(Ok(_)) => {
            log::info!("Saved recording");

            // Do not yield between the copy and the caller's late-cancel check.
            crate::recording::storage::schedule_maintenance(app.clone());

            Some(filename)
        }
        Some(Err(e)) => {
            log::error!("Failed to save recording: {}", e);
            None
        }
    }
}

/// Save recording without cleanup (fallback when store is unavailable)
async fn save_recording_without_cleanup(
    app: &AppHandle,
    audio_path: &Path,
    generation: Option<u64>,
) -> Option<String> {
    let recordings_dir = match app.path().app_data_dir() {
        Ok(dir) => dir.join("recordings"),
        Err(e) => {
            log::error!("Failed to get app data directory: {}", e);
            return None;
        }
    };

    if let Err(e) = std::fs::create_dir_all(&recordings_dir) {
        log::error!("Failed to create recordings directory: {}", e);
        return None;
    }

    let timestamp = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S");
    let uuid_part = uuid::Uuid::new_v4().to_string()[..8].to_string();
    let filename = format!("{}_{}.wav", timestamp, uuid_part);
    let dest_path = recordings_dir.join(&filename);

    let copy_result = match generation {
        Some(generation) => {
            let app_state = app.state::<AppState>();
            persist_if_current(&app_state, generation, || {
                std::fs::copy(audio_path, &dest_path)
            })
        }
        None => Some(std::fs::copy(audio_path, &dest_path)),
    };

    match copy_result {
        None => {
            log::info!(
                "Skipped recording persistence fallback for stale/cancelled generation {}",
                generation.unwrap_or_default()
            );
            None
        }
        Some(Ok(_)) => {
            log::info!("Saved recording (no cleanup)");
            Some(filename)
        }
        Some(Err(e)) => {
            log::error!("Failed to save recording: {}", e);
            None
        }
    }
}

/// Get the full path to the recordings directory
#[tauri::command]
pub async fn get_recordings_directory(app: AppHandle) -> Result<String, String> {
    let recordings_dir = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("recordings");

    // Create if it doesn't exist
    std::fs::create_dir_all(&recordings_dir)
        .map_err(|e| format!("Failed to create recordings directory: {}", e))?;

    Ok(recordings_dir.to_string_lossy().to_string())
}

/// Open the recordings directory in the system file manager
#[tauri::command]
pub async fn open_recordings_folder(app: AppHandle) -> Result<(), String> {
    let recordings_dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Failed to get app data directory: {}", e))?
        .join("recordings");

    // Create directory if it doesn't exist
    if !recordings_dir.exists() {
        std::fs::create_dir_all(&recordings_dir)
            .map_err(|e| format!("Failed to create recordings directory: {}", e))?;
    }

    // Open the directory using the system's file manager
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&recordings_dir)
            .spawn()
            .map_err(|e| format!("Failed to open folder: {}", e))?;
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;

        std::process::Command::new("explorer")
            .arg(&recordings_dir)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("Failed to open folder: {}", e))?;
    }

    Ok(())
}

/// Helper function to invalidate recording config cache when settings change
pub async fn invalidate_recording_config_cache(app: &AppHandle) {
    super::ai_lifecycle::invalidate();
    let app_state = app.state::<AppState>();
    let mut cache = app_state.recording_config_cache.write().await;
    *cache = None;
    log::debug!("Recording config cache invalidated due to settings change");
}

/// Helper function to get cached recording config or load from store
pub async fn get_recording_config<R: Runtime>(
    app: &AppHandle<R>,
) -> Result<RecordingConfig, String> {
    let app_state = app.state::<AppState>();

    // Try to get from cache first
    {
        let cache = app_state.recording_config_cache.read().await;
        if let Some(config) = cache.as_ref() {
            if config.is_fresh() {
                log::debug!(
                    "Using cached recording config (age: {:?})",
                    config.loaded_at.elapsed()
                );
                return Ok(config.clone());
            } else {
                log::debug!("Recording config cache is stale, will reload");
            }
        }
    }

    // Cache miss or stale - load from store
    let config = RecordingConfig::load_from_store(app).await?;

    // Update cache
    {
        let mut cache = app_state.recording_config_cache.write().await;
        *cache = Some(config.clone());
        log::debug!("Recording config cached successfully");
    }

    Ok(config)
}

// Global audio recorder state
pub struct RecorderState(pub Mutex<AudioRecorder>);

/// Select the best fallback model based on available models
/// Prioritizes models by size (smaller to larger for better performance)
fn select_best_fallback_model(
    available_models: &[String],
    requested: &str,
    model_priority: &[String],
) -> String {
    // First try to find a model similar to the requested one
    if !requested.is_empty() {
        // If requested "large-v3", try other large variants first
        for model in available_models {
            if model.starts_with(requested.split('-').next().unwrap_or(requested)) {
                return model.clone();
            }
        }
    }

    // Otherwise use priority order from WhisperManager
    for priority_model in model_priority {
        if available_models.contains(priority_model) {
            return priority_model.clone();
        }
    }

    // If no priority model found, return first available
    available_models.first().cloned().unwrap_or_else(|| {
        log::error!("No models available for fallback selection");
        // This should never happen as we check for empty models before calling this function
        // But return a default to prevent panic
        "base.en".to_string()
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecordingLicenseState {
    Ready,
    Loading,
    CheckFailed,
    Blocked,
    VerificationRequired,
}

pub(crate) fn recording_license_state(
    cache: &crate::commands::license::RuntimeLicenseCache,
) -> RecordingLicenseState {
    use crate::commands::license::RuntimeLicenseCache;
    match cache {
        RuntimeLicenseCache::Ready(cached)
            if cached
                .status
                .verification_window_expired(chrono::Utc::now()) =>
        {
            RecordingLicenseState::VerificationRequired
        }
        RuntimeLicenseCache::Ready(cached)
            if matches!(
                cached.status.status,
                LicenseState::Expired | LicenseState::None
            ) =>
        {
            RecordingLicenseState::Blocked
        }
        RuntimeLicenseCache::Ready(cached) => {
            use crate::license::trial_clock::{trial_clock, TrialClock};
            match trial_clock(&cached.status) {
                TrialClock::Valid => RecordingLicenseState::Ready,
                TrialClock::Expired => RecordingLicenseState::Blocked,
                TrialClock::CheckRequired => RecordingLicenseState::CheckFailed,
            }
        }
        RuntimeLicenseCache::Loading => RecordingLicenseState::Loading,
        RuntimeLicenseCache::Failed => RecordingLicenseState::CheckFailed,
    }
}
/// Pre-recording validation using the readiness state
pub(super) async fn validate_recording_requirements(
    app: &AppHandle,
) -> Result<(), crate::outcome::Told> {
    // The licence answers first, so a press before any trial always gets the
    // trial ask, engine or not; the engine is checked once dictation is allowed.
    validate_recording_license(app).await?;
    let validate_start = std::time::Instant::now();
    log::debug!("⏱️ [VALIDATE] starting recognition_availability_snapshot");
    let availability = crate::recognition_availability_snapshot(app).await;
    log::debug!(
        "⏱️ [VALIDATE] recognition_availability_snapshot complete (+{}ms)",
        validate_start.elapsed().as_millis()
    );

    crate::recognition::validate_selected_model(app, &availability).await?;

    if !availability.any_available()
        || (availability.remote_selected && !availability.remote_available)
    {
        log::error!("No usable speech recognition engines are ready");
        let remote_unavailable = availability.remote_selected && !availability.remote_available;
        let cloud_key_missing = availability.cloud_selected && !availability.cloud_ready;
        let error_text = if remote_unavailable {
            "Selected remote unavailable. Reconnect or choose another source."
        } else if cloud_key_missing {
            "Cloud transcription key missing"
        } else {
            "No speech recognition sources available. Please configure a source first."
        };
        // Keep the user in the target app; the island offers setup.
        return Err(crate::outcome::fail_now(
            app,
            crate::outcome::Outcome::Refused(crate::outcome::Refusal::NoSource {
                remote_unavailable,
                cloud_key_missing,
            }),
            error_text,
        ));
    }

    // Again after the readiness awaits, so a trial that ended meanwhile still stops this start.
    validate_recording_license(app).await
}

pub(crate) fn clear_pending_stop_after_start(app_state: &AppState) {
    *app_state
        .pending_stop_requested
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = None;
}

fn recording_started_cue_eligible(
    pending_stop_consumed: bool,
    state: RecordingState,
    generation_is_stale: bool,
) -> bool {
    !pending_stop_consumed && state == RecordingState::Recording && !generation_is_stale
}

/// A queued stop is consumed only by the take it was queued for; another
/// take's queued stop is dropped, never applied.
fn consume_pending_stop_after_start(
    requested: &Mutex<Option<(u64, Instant)>>,
    generation: u64,
) -> Option<Instant> {
    let (owner, stop_requested) = requested
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .take()?;
    (owner == generation).then_some(stop_requested)
}

pub(crate) fn queue_stop_during_start(
    state: RecordingState,
    requested: &Mutex<Option<(u64, Instant)>>,
    generation: u64,
    stop_requested: Instant,
    read_state: impl FnOnce() -> RecordingState,
) -> bool {
    if state != RecordingState::Starting {
        return false;
    }
    {
        let mut queued = requested.lock().unwrap_or_else(|error| error.into_inner());
        if queued.is_none_or(|(owner, _)| owner < generation) {
            *queued = Some((generation, stop_requested));
        }
    }
    // Start publishes Recording before consuming the queued stop. If it already
    // crossed both steps, reclaim our stop and stop normally; otherwise start
    // owns the queued stop and must dispatch it without our stop guard held.
    if read_state() == RecordingState::Starting {
        return true;
    }
    let mut queued = requested.lock().unwrap_or_else(|error| error.into_inner());
    if queued.is_some_and(|(owner, _)| owner == generation) {
        *queued = None;
        false
    } else {
        true
    }
}

#[derive(Debug, PartialEq, Eq)]
enum StartReadinessDecision {
    Stale,
    Ready(u64),
    TimedOut,
    Failed(String),
}

fn decide_start_readiness(
    readiness: Option<RecordingReadiness>,
    is_stale: bool,
) -> StartReadinessDecision {
    if is_stale {
        return StartReadinessDecision::Stale;
    }
    match readiness {
        Some(RecordingReadiness::Ready { first_audio_ms }) => {
            StartReadinessDecision::Ready(first_audio_ms)
        }
        Some(RecordingReadiness::Failed(error)) => StartReadinessDecision::Failed(error),
        None => StartReadinessDecision::TimedOut,
    }
}

fn transcript_ready_cue_eligible(writing_succeeded: bool, should_deliver: bool) -> bool {
    writing_succeeded && should_deliver
}

fn silence_event_runs_in_state(state: RecordingState) -> bool {
    matches!(state, RecordingState::Recording)
}

/// Command-layer disposition for a *terminal* silence event. Pure so the
/// never-lose-speech routing (captured speech ⇒ transcribe, never discard) is
/// unit-testable without an `AppHandle`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SilenceTimeoutDisposition {
    /// Speech or uncertain audio was captured → stop normally and transcribe.
    StopAndTranscribe,
    /// No finite nonzero signal for the entire timeout window → cancel.
    CancelAndDiscard,
}

fn silence_timeout_disposition(event: SilenceDetectorEvent) -> Option<SilenceTimeoutDisposition> {
    match event {
        SilenceDetectorEvent::TimeoutWithSpeech => {
            Some(SilenceTimeoutDisposition::StopAndTranscribe)
        }
        SilenceDetectorEvent::TimeoutNoSpeech => Some(SilenceTimeoutDisposition::CancelAndDiscard),
        SilenceDetectorEvent::Clear
        | SilenceDetectorEvent::DeadMicWarn
        | SilenceDetectorEvent::LongSilenceWarn => None,
    }
}

fn clear_active_silence_notice(
    app: &AppHandle,
    active_notice: &mut Option<crate::outcome::NoticeKind>,
) {
    if let Some(kind) = active_notice.take() {
        crate::outcome::clear_notice(app, kind);
    }
}

async fn stop_recording_after_long_silence(
    app: AppHandle,
    state: State<'_, RecorderState>,
) -> Result<String, String> {
    stop_recording_with_mode(app, state, Duration::ZERO, None).await
}

fn spawn_silence_event_listener(
    app: AppHandle,
    silence_event_rx: std::sync::mpsc::Receiver<SilenceDetectorEvent>,
    generation: u64,
) {
    std::thread::spawn(move || {
        let mut active_silence_notice: Option<crate::outcome::NoticeKind> = None;

        while let Ok(event) = silence_event_rx.recv() {
            let current_state = crate::get_recording_state(&app);
            if recording_generation_is_stale(generation)
                || !silence_event_runs_in_state(current_state)
            {
                clear_active_silence_notice(&app, &mut active_silence_notice);
                break;
            }

            match event {
                SilenceDetectorEvent::Clear => {
                    island::withdraw_live_mic_silent(&app, generation);
                    clear_active_silence_notice(&app, &mut active_silence_notice);
                }
                SilenceDetectorEvent::DeadMicWarn => {
                    clear_active_silence_notice(&app, &mut active_silence_notice);
                    crate::outcome::present(
                        &app,
                        crate::outcome::Scope::take(generation),
                        crate::outcome::Outcome::Note(Note::MicSilentLive),
                    );
                }
                SilenceDetectorEvent::LongSilenceWarn => {
                    clear_active_silence_notice(&app, &mut active_silence_notice);
                    crate::outcome::present(
                        &app,
                        crate::outcome::Scope::take(generation),
                        crate::outcome::Outcome::Live(crate::outcome::Live::LongSilence),
                    );
                    active_silence_notice = Some(crate::outcome::NoticeKind::LongSilence);
                }
                event @ (SilenceDetectorEvent::TimeoutWithSpeech
                | SilenceDetectorEvent::TimeoutNoSpeech) => {
                    clear_active_silence_notice(&app, &mut active_silence_notice);
                    match silence_timeout_disposition(event) {
                        Some(SilenceTimeoutDisposition::StopAndTranscribe) => {
                            // Speech captured → stop normally so it is transcribed.
                            crate::outcome::present(
                                &app,
                                crate::outcome::Scope::take(generation),
                                crate::outcome::Outcome::TakeEnded(
                                    crate::outcome::TakeEnded::SilenceStopped,
                                ),
                            );
                            let app_for_stop = app.clone();
                            tauri::async_runtime::spawn(async move {
                                if recording_generation_is_stale(generation) {
                                    return;
                                }
                                let recorder_state = app_for_stop.state::<RecorderState>();
                                if let Err(e) = stop_recording_after_long_silence(
                                    app_for_stop.clone(),
                                    recorder_state,
                                )
                                .await
                                {
                                    log::error!("Long-silence stop failed: {}", e);
                                }
                            });
                        }
                        Some(SilenceTimeoutDisposition::CancelAndDiscard) => {
                            // No signal the whole window → cancel and discard.
                            let app_for_cancel = app.clone();
                            tauri::async_runtime::spawn(async move {
                                if recording_generation_is_stale(generation) {
                                    return;
                                }
                                match cancel_recording(app_for_cancel.clone()).await {
                                    Ok(()) => {
                                        crate::outcome::present(
                                            &app_for_cancel,
                                            crate::outcome::Scope::take(generation),
                                            crate::outcome::Outcome::TakeEnded(
                                                crate::outcome::TakeEnded::SilenceDiscarded,
                                            ),
                                        );
                                    }
                                    Err(e) => {
                                        log::error!("No-speech timeout cancel failed: {}", e);
                                        crate::outcome::present(
                                            &app_for_cancel,
                                            crate::outcome::Scope::take(generation),
                                            crate::outcome::Outcome::TakeEnded(
                                                crate::outcome::TakeEnded::CancelFailed,
                                            ),
                                        );
                                    }
                                }
                            });
                        }
                        None => {}
                    }
                    break;
                }
            }
        }

        clear_active_silence_notice(&app, &mut active_silence_notice);
    });
}

pub(crate) use crate::recording::start_source::ptt_key_released;
#[path = "audio_cancel.rs"]
mod cancel_cleanup;
#[path = "audio_start.rs"]
mod start_cleanup;
#[cfg(test)]
#[path = "audio_start_tests.rs"]
mod start_command_tests;
#[path = "audio_start_pill.rs"]
pub(crate) mod start_pill;
#[path = "audio_start_prefetch.rs"]
mod start_prefetch;
#[cfg(test)]
use start_pill::early_pill_unneeded;
use start_pill::{hide_unneeded_early_pill, EarlyPillShow};

/// Pins the island's monitor and sends its dictation context (app, mic, Polish,
/// engine) once audio flows. The device and window lookups cost 50–200 ms, so
/// they must never run before the mic opens.
fn spawn_island_context(
    app: &AppHandle,
    source: crate::recording::start_source::StartSource,
    generation: u64,
) {
    // Read the pinned app now, before Recording: transcription consumes it later.
    let state = app.state::<AppState>();
    let Some(hint) = state.pending_start.with_active(&state, generation, || {
        state.recording_app_context_for(TakeId::new(generation))
    }) else {
        return;
    };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let capture_app = app.clone();
        let context = tauri::async_runtime::spawn_blocking(move || {
            let state = capture_app.state::<AppState>();
            state.pending_start.with_active(&state, generation, || ())?;
            // Lookups may hop to the UI thread: never hold the ownership lock.
            let monitor = crate::pill::positioning::snapshot(&capture_app);
            state.pending_start.with_active(&state, generation, || {
                crate::pill::positioning::install(generation, monitor);
            })?;
            crate::pill::context::capture(&capture_app, hint)
        })
        .await
        .ok()
        .flatten();
        if let Some(context) = context {
            context
                .with_start_source(source)
                .emit(&app, generation)
                .await;
        }
    });
}

#[tauri::command]
/// Returns `true` when THIS call started the recording, `false` when it was a
/// redundant no-op on an already starting/active recording (idempotent
/// fast-path). Callers that pair a later stop with their own start (the in-app
/// bare-modifier hold) must key on this — a bare Ok never proved ownership.
pub async fn start_recording<R: RecordingRuntime>(
    app: AppHandle<R>,
    state: State<'_, RecorderState>,
    source: Option<crate::recording::start_source::StartSource>,
) -> Result<bool, String> {
    let start_permit = crate::recording::secure_input::StartPermit::capture(&app);
    let started = start_recording_with_permit(app, state, source, start_permit).await;
    started.map_err(String::from)
}

pub(crate) async fn start_recording_with_permit<R: RecordingRuntime>(
    app: AppHandle<R>,
    _state: State<'_, RecorderState>,
    source: Option<crate::recording::start_source::StartSource>,
    start_permit: crate::recording::secure_input::StartPermit,
) -> Result<bool, crate::outcome::Told> {
    if !start_permit.is_current(&app) {
        return Ok(false);
    }
    let source = source.unwrap_or_default();
    let recording_start = Instant::now();

    log_start("RECORDING_START");
    log::debug!("⏱️ [REC TIMING] start_recording called (+0ms)");
    log_with_context(
        log::Level::Debug,
        "Recording command started",
        &[
            ("command", "start_recording"),
            ("timestamp", &chrono::Utc::now().to_rfc3339()),
        ],
    );

    // Own the pending request before any validation await.
    let app_state = app.state::<AppState>();
    let Some(request) = app_state
        .pending_start
        .claim(&app_state, source, start_permit)
    else {
        return Ok(false);
    };
    if let crate::recording::queue::Admission::Full(unfinished) =
        crate::recording::queue::admission(&app_state)
    {
        drop(request);
        crate::outcome::present_now(
            &app,
            crate::outcome::Outcome::Ignored(crate::recording::queue::refusal(
                app_state.take_limit,
                unfinished,
            )),
        );
        return Ok(false);
    }
    let validation_start = Instant::now();
    log::debug!(
        "⏱️ [REC TIMING] starting validation (+{}ms)",
        recording_start.elapsed().as_millis()
    );
    let Some(validation) = request.validate(R::validate(&app)).await else {
        return Ok(false);
    };
    match validation {
        Ok(_) => {
            log::debug!(
                "⚡ PERF: RECORDING_VALIDATION took {}ms validation_passed",
                validation_start.elapsed().as_millis()
            );
        }
        Err(e) => {
            log_failed("RECORDING_START", e.reason());
            log_with_context(
                log::Level::Debug,
                "Validation failed",
                &[
                    ("stage", "validation"),
                    (
                        "validation_time_ms",
                        validation_start.elapsed().as_millis().to_string().as_str(),
                    ),
                ],
            );
            return Err(e);
        }
    }

    // Release or a changed input route invalidates a pending start.
    if !start_permit.is_current(&app) {
        return Ok(false);
    }
    {
        let app_state = app.state::<AppState>();
        if ptt_key_released(&app_state, source) {
            log::info!("PTT: Key was released during validation; aborting recording start");
            return Ok(false);
        }
    }

    let Some((recording_generation, capture_interrupt)) = request.publish(&app)? else {
        return Ok(false);
    };

    let app_state = app.state::<AppState>();
    let _rebuild_bindings_on_exit =
        start_cleanup::RebuildBindingsOnExit(app.clone(), recording_generation);
    let Some(preview) = start_cleanup::prepare(&app, recording_generation) else {
        start_cleanup::abort_start(&app, None, recording_generation)?;
        return Ok(false);
    };
    // Rebuilds derive LIVE state, never a retired start's snapshot. Do not hold
    // the ownership lock across engine/native dispatch.
    crate::trigger::engine_host::rebuild_engine_bindings_for_generation(&app, recording_generation);
    // Load recording config once to avoid repeated store access
    log::debug!(
        "⏱️ [REC TIMING] loading recording config (+{}ms)",
        recording_start.elapsed().as_millis()
    );
    let config = match get_recording_config(&app).await {
        Ok(config) => config,
        Err(e) => {
            log::error!("Failed to load recording config: {}", e);
            return start_cleanup::fail_start(
                &app,
                None,
                recording_generation,
                format!("Configuration error: {e}"),
                false,
            );
        }
    };
    if app_state
        .pending_start
        .with_active(&app_state, recording_generation, || {
            // ONNX is final-only. Publish only while this start still owns the take.
            if cfg!(all(target_os = "windows", target_arch = "x86_64"))
                && config.current_engine == "parakeet"
            {
                app_state
                    .recording_live_preview
                    .store(false, AtomicOrdering::SeqCst);
            }
        })
        .is_none()
        || !start_permit.is_current(&app)
    {
        start_cleanup::abort_start(&app, None, recording_generation)?;
        return Ok(false);
    }
    log::debug!(
        "Using recording config: show_pill={} pill_indicator_mode='{}' ai_enabled={} model={}",
        config.show_pill_widget,
        config.pill_indicator_mode,
        config.ai_enabled,
        config.current_model
    );
    // Show the island now (non-blocking); the mic opening below must not delay it.
    let should_show_pill = config.show_pill_widget && config.pill_indicator_mode != "never";
    let early_pill = should_show_pill.then(|| EarlyPillShow::spawn(&app, recording_generation));
    if let Some(native_app) = R::native(&app) {
        crate::context_capture::begin(native_app, recording_generation);
        start_prefetch::spawn(
            native_app,
            &config,
            recording_generation,
            &capture_interrupt,
        );
    }
    #[cfg(test)]
    start_command_tests::before_capture(&app);
    // Every take owns a disposable directory, separate from opted-in saves.
    let capture_files = match app
        .path()
        .app_data_dir()
        .map_err(|_| "Capture storage unavailable".to_string())
        .and_then(|dir| crate::recording::storage::CaptureFiles::create(&dir))
    {
        Ok(files) => files,
        Err(e) => {
            return start_cleanup::fail_start(&app, None, recording_generation, e, false);
        }
    };
    // Everything up to storage failure is runtime-independent. Only the native
    // runtime may proceed to settings/device construction and capture below.
    let app = R::native(&app)
        .expect("capture requires the native runtime")
        .clone();
    let audio_path = capture_files.audio_path();

    let app_state = app.state::<AppState>();
    if !app_state
        .pending_start
        .with_active(&app_state, recording_generation, || {
            app_state
                .current_recording_path
                .replace(recording_generation, audio_path.clone())
        })
        .unwrap_or(false)
    {
        capture_files.writer_stopped(false);
        start_cleanup::abort_start(&app, Some(&capture_files), recording_generation)?;
        return Ok(false);
    }
    // Get selected microphone from settings (before acquiring recorder lock)
    log::debug!(
        "⏱️ [REC TIMING] getting microphone settings (+{}ms)",
        recording_start.elapsed().as_millis()
    );
    let selected_microphone = match get_settings(app.clone()).await {
        Ok(settings) => {
            if let Some(mic) = settings.selected_microphone {
                log::info!("Using selected microphone: {}", mic);
                Some(mic)
            } else {
                log::info!("Using default microphone");
                None
            }
        }
        Err(e) => {
            log::warn!(
                "Failed to get settings for microphone selection: {}. Using default.",
                e
            );
            None
        }
    };

    // An online remote server takes precedence over the selected engine at stop
    // (see `stop_recording`), so a cloud realtime stream opened now would be
    // billed and never used.
    let remote_server_online = {
        let remote_settings = app.state::<AsyncMutex<RemoteSettings>>();
        let settings = remote_settings.lock().await;
        settings.get_active_connection().is_some_and(|connection| {
            matches!(
                connection.status,
                crate::remote::settings::ConnectionStatus::Online
            )
        })
    };

    if !start_permit.is_current(&app)
        || recording_generation_is_stale(recording_generation)
        || capture_interrupt.is_interrupted()
        || app_state.is_take_cancelled(recording_generation)
    {
        capture_interrupt.interrupt();
        start_cleanup::abort_start(&app, Some(&capture_files), recording_generation)?;
        return Ok(false);
    }

    let channels = match start_cleanup::construct(
        &app,
        start_cleanup::CaptureSetup {
            config: &config,
            preview: &preview,
            path: &audio_path,
            microphone: selected_microphone,
            remote_online: remote_server_online,
            generation: recording_generation,
            interrupt: &capture_interrupt,
            permit: start_permit,
            started: recording_start,
        },
    ) {
        Ok(Some(channels)) => channels,
        Ok(None) => {
            start_cleanup::abort_start(&app, Some(&capture_files), recording_generation)?;
            return Ok(false);
        }
        Err(error) => {
            return start_cleanup::fail_start(
                &app,
                Some(&capture_files),
                recording_generation,
                error,
                false,
            )
        }
    };
    let start_cleanup::CaptureChannels {
        levels: audio_level_rx_to_spawn,
        silence: silence_event_rx_to_spawn,
        readiness: readiness_rx,
    } = channels;
    // Now perform async operations after mutex is released
    let readiness =
        crate::audio::recorder::wait_for_readiness(readiness_rx, &capture_interrupt).await;
    match decide_start_readiness(
        readiness,
        recording_generation_is_stale(recording_generation),
    ) {
        StartReadinessDecision::Stale => {
            log::debug!("Ignoring readiness from stale recording generation");
            return Ok(false);
        }
        StartReadinessDecision::Ready(first_audio_ms) => log::debug!(
            "⏱️ [REC TIMING] readiness confirmed (+{}ms)",
            first_audio_ms
        ),
        StartReadinessDecision::TimedOut => {
            log::warn!("Recording readiness timed out after 2s; continuing capture");
        }
        StartReadinessDecision::Failed(_)
            if app_state.is_take_cancelled(recording_generation)
                || capture_interrupt.is_interrupted() =>
        {
            // The cancellation path below owns its Idle transition and file cleanup.
        }
        StartReadinessDecision::Failed(error) => {
            return start_cleanup::fail_start(
                &app,
                Some(&capture_files),
                recording_generation,
                error,
                true,
            );
        }
    }
    if app_state.is_take_cancelled(recording_generation) || capture_interrupt.is_interrupted() {
        start_cleanup::abort_start(&app, Some(&capture_files), recording_generation)?;
        return Ok(false);
    }

    let released = ptt_key_released(&app_state, source);
    if released || !start_permit.is_current(&app) {
        start_cleanup::abort_start(&app, Some(&capture_files), recording_generation)?;
        return Ok(false);
    }

    // Publication, capture registration, telemetry and pending-stop consumption
    // are one owned synchronous operation. A retired A cannot mutate B.
    let pending_stop_requested = app_state
        .pending_start
        .with_active(&app_state, recording_generation, || {
            if ptt_key_released(&app_state, source)
                || !start_permit.is_current(&app)
                || !app_state
                    .capture_files
                    .replace(recording_generation, capture_files.clone())
            {
                return None;
            }
            update_recording_state(&app, RecordingState::Recording, None);
            crate::product_analytics::capture_at(
                crate::product_analytics::ProductEvent::RecordingStarted,
                recording_generation,
            );
            Some(start_permit.pending_stop(
                &app,
                consume_pending_stop_after_start(
                    &app_state.pending_stop_requested,
                    recording_generation,
                ),
            ))
        })
        .flatten();
    let Some(pending_stop_requested) = pending_stop_requested else {
        start_cleanup::abort_start(&app, Some(&capture_files), recording_generation)?;
        return Ok(false);
    };
    spawn_island_context(&app, source, recording_generation);
    let pending_stop_consumed = pending_stop_requested.is_some();
    if let Some(stop_requested) = pending_stop_requested {
        log::info!("Toggle: pending stop triggered right after start; stopping now");
        let app_handle = app.clone();
        tauri::async_runtime::spawn(async move {
            let recorder_state = app_handle.state::<RecorderState>();
            if let Err(e) = stop_recording_with_mode_at(
                app_handle.clone(),
                recorder_state,
                start_permit.stop_post_roll(&app_handle, STOP_POST_ROLL),
                stop_requested,
                Some(recording_generation),
                false,
            )
            .await
            {
                log::error!("Toggle: pending stop failed: {}", e);
            }
        });
    } else {
        app_state
            .pending_start
            .with_active(&app_state, recording_generation, || {
                if recording_started_cue_eligible(
                    pending_stop_consumed,
                    app_state.get_current_state(),
                    recording_generation_is_stale(recording_generation),
                ) {
                    crate::commands::audio_feedback::play_audio_feedback(
                        &app,
                        crate::commands::audio_feedback::AudioFeedbackCue::RecordingStarted,
                    );
                }
            });
    }
    app_state
        .pending_start
        .with_active(&app_state, recording_generation, || {
            if let Some(silence_event_rx) = silence_event_rx_to_spawn {
                spawn_silence_event_listener(app.clone(), silence_event_rx, recording_generation);
            }
            if let Some(audio_level_rx) = audio_level_rx_to_spawn {
                crate::pill::level::spawn(app.clone(), audio_level_rx, recording_generation);
            }
        });
    // The island was shown when Starting was published; settle that show now that
    // we are Recording (graceful degradation if it failed).
    log::info!(
        "pill_visibility: start_recording show_pill_widget={} pill_indicator_mode='{}' should_show={}",
        config.show_pill_widget,
        config.pill_indicator_mode,
        should_show_pill
    );
    if let Some(early_pill) = early_pill {
        let pill_result = early_pill.consume().await;
        if app_state
            .pending_start
            .with_active(&app_state, recording_generation, || ())
            .is_none()
        {
            return Ok(false);
        }
        match pill_result {
            Ok(_) => log::debug!("Pill widget shown successfully"),
            Err(e) => {
                log::warn!("Failed to show pill widget: {}. Recording will continue without visual feedback.", e);

                // Emit event so frontend knows pill isn't visible
                app_state
                    .pending_start
                    .with_active(&app_state, recording_generation, || {
                        let _ = emit_to_window(
                            &app,
                            "main",
                            "pill-widget-error",
                            "Recording indicator unavailable. Recording is still active.",
                        );
                    });
            }
        }
    } else if config.pill_indicator_mode == "never" {
        log::debug!("Pill widget hidden (pill_indicator_mode=never)");
    }

    app_state
        .pending_start
        .with_active(&app_state, recording_generation, || {
            if recording_started_cue_eligible(
                pending_stop_consumed,
                app_state.get_current_state(),
                recording_generation_is_stale(recording_generation),
            ) {
                let _ = emit_to_window(&app, "pill", "recording-started", ());
            }
        });
    log_complete(
        "RECORDING_START",
        recording_start.elapsed().as_millis() as u64,
    );
    log_with_context(
        log::Level::Debug,
        "Recording started successfully",
        &[("state", "recording")],
    );

    // Refresh bindings after the Recording transition without resetting an
    // Escape tap already received during Starting.
    crate::trigger::engine_host::rebuild_engine_bindings_for_generation(&app, recording_generation);

    if app_state
        .pending_start
        .with_active(&app_state, recording_generation, || ())
        .is_none()
    {
        return Ok(false);
    }
    Ok(true)
}

#[tauri::command]
pub async fn stop_recording(
    app: AppHandle,
    state: State<'_, RecorderState>,
) -> Result<String, String> {
    stop_recording_with_mode(app, state, STOP_POST_ROLL, None).await
}

pub(crate) async fn stop_recording_with_mode(
    app: AppHandle,
    state: State<'_, RecorderState>,
    post_roll: Duration,
    expected_generation: Option<u64>,
) -> Result<String, String> {
    stop_recording_with_mode_at(
        app,
        state,
        post_roll,
        Instant::now(),
        expected_generation,
        false,
    )
    .await
}

/// A stop by the "dictate and send" shortcut: the take this stop owns, or
/// queues a stop for while it starts, becomes a send take.
pub(crate) async fn stop_recording_to_send(
    app: AppHandle,
    state: State<'_, RecorderState>,
    expected_generation: Option<u64>,
) -> Result<String, String> {
    stop_recording_with_mode_at(
        app,
        state,
        STOP_POST_ROLL,
        Instant::now(),
        expected_generation,
        true,
    )
    .await
}

async fn stop_recording_with_mode_at(
    app: AppHandle,
    state: State<'_, RecorderState>,
    post_roll: Duration,
    stop_requested: Instant,
    expected_generation: Option<u64>,
    send: bool,
) -> Result<String, String> {
    log_start("RECORDING_STOP");
    log_with_context(
        log::Level::Debug,
        "Stop recording command",
        &[
            ("command", "stop_recording"),
            ("timestamp", chrono::Utc::now().to_rfc3339().as_str()),
        ],
    );

    let app_state = app.state::<AppState>();
    if expected_generation.is_none() && app_state.pending_start.cancel() {
        return Ok(String::new());
    }
    let (task_generation, state_before_queue) = app_state.pending_start.current_take(&app_state);
    stop_take(
        app,
        state,
        post_roll,
        stop_requested,
        expected_generation,
        state_before_queue,
        task_generation,
        send,
    )
    .await
}

/// One stop owns one take: context capture, guard admission and the recorder
/// stop all use the generation snapshotted at entry, never a later re-read.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn stop_take(
    app: AppHandle,
    state: State<'_, RecorderState>,
    post_roll: Duration,
    stop_requested: Instant,
    expected_generation: Option<u64>,
    state_before_queue: RecordingState,
    task_generation: u64,
    send: bool,
) -> Result<String, String> {
    #[cfg(debug_assertions)]
    let stop_start = Instant::now();
    let app_state = app.state::<AppState>();
    if crate::recording::secure_input::system_stop_must_yield(
        expected_generation,
        task_generation,
        state_before_queue,
    ) {
        return Ok(String::new());
    }
    crate::context_capture::stop(task_generation);
    if queue_stop_during_start(
        state_before_queue,
        &app_state.pending_stop_requested,
        task_generation,
        stop_requested,
        || app_state.get_current_state(),
    ) {
        log::info!("stop_recording during Starting: queueing pending stop after start");
        if send {
            crate::insertion::send::mark_send_take(task_generation);
        }
        return Ok(String::new());
    }
    let Some(stop_guard) =
        StopInFlightGuard::try_acquire(app_state.stop_in_flight.clone(), task_generation)
    else {
        log::debug!("stop_recording: a stop is already in flight; ignoring duplicate call");
        return Ok(String::new());
    };
    let entry_state = app_state.get_current_state();
    if expected_generation.is_some_and(|expected| expected != task_generation) {
        return Ok(String::new());
    }
    if send {
        crate::insertion::send::mark_send_take(task_generation);
    }
    let context_finish = crate::context_capture::Finish(task_generation);

    // Update state to stopping
    log_state_transition("RECORDING", "recording", "stopping", true, None);
    start_cleanup::update_state(&app, task_generation, RecordingState::Stopping, None);
    let mut finalizer = TakeFinalizer::arm(&app, task_generation, stop_guard);
    // The take leaves the mic and joins the queue; its ticket settles it on every exit.
    let ticket = crate::recording::queue::stopped(&app, task_generation);
    // DO NOT request cancellation here - we want transcription to complete!
    // Cancellation should only happen in cancel_recording command

    let capture_metrics;
    let mut mic_dropped = false;
    let mut stop_unfinalized = false;
    let mut writer_pending = false;
    let mut stop_integrity_failure = false;
    // Stop recording (lock only within this scope to stay Send)
    log::info!("🛑 Stopping recording...");
    {
        let mut recorder = state
            .inner()
            .0
            .lock()
            .map_err(|e| format!("Failed to acquire recorder lock: {}", e))?;

        if recording_generation_is_stale(task_generation) {
            finalizer.settled();
            return Ok(String::new());
        }

        // Check if actually recording first
        if !recorder.is_recording() {
            log::warn!("stop_recording called but not currently recording");
            // Don't error - just return empty result; only reset if this stop owns the flow.
            drop(recorder); // Drop the lock before updating state
            if stop_should_reset_to_idle(entry_state) {
                start_cleanup::update_state(&app, task_generation, RecordingState::Idle, None);
            } else if entry_state == RecordingState::Stopping
                && !transcription_task_in_flight(task_generation)
            {
                // A prior stop left us stuck in Stopping with no in-flight
                // transcription to advance the state (e.g. it errored before
                // spawning the transcription task). Recover to Idle so the
                // hotkey/UI is not frozen until restart. Only safe when no
                // transcription task is running; otherwise the legit task will
                // flip Stopping -> Transcribing on its own.
                log::warn!(
                    "stop_recording: recovering from stuck Stopping state (no transcription in flight)"
                );
                start_cleanup::update_state(&app, task_generation, RecordingState::Idle, None);
            } else {
                log::debug!(
                    "stop_recording: stop/transcribe already in progress (entry state={:?}); not overriding",
                    entry_state
                );
            }
            finalizer.settled();
            return Ok(String::new());
        }

        let stop_message = match recorder.stop_recording_with_post_roll(
            crate::recording::secure_input::post_roll(&app_state, task_generation, post_roll),
        ) {
            Ok(msg) => msg,
            Err(e) => {
                writer_pending = crate::recording::storage::writer_may_be_running(&e);
                mic_dropped = e.starts_with("Audio device error:");
                log::error!("Recorder stop returned error");
                if crate::audio::recorder::stop_error_is_integrity_failure(&e) {
                    stop_integrity_failure = true;
                } else if crate::audio::recorder::stop_error_is_unfinalized(&e) {
                    stop_unfinalized = true;
                }
                format!("Recorder stop error: {}", e)
            }
        };
        capture_metrics = recorder.take_last_capture_metrics();
        log::info!("{}", stop_message);
        if let Some(metrics) = capture_metrics {
            if let Some(first_audio_ms) = metrics.start_to_first_audio_ms {
                log::info!("⏱️ [REC TIMING] start_to_first_audio_ms={first_audio_ms}");
            }
            log::info!(
                "Stop post-roll: post_roll_ms={}, post_roll_interrupted={}, post_roll_speech_detected={}",
                metrics.post_roll_ms,
                metrics.post_roll_interrupted,
                metrics.post_roll_speech_detected
            );
        }

        // Monitor system resources after recording stop
        #[cfg(debug_assertions)]
        system_monitor::log_resources_after_operation(
            "RECORDING_STOP",
            stop_start.elapsed().as_millis() as u64,
        );
    } // MutexGuard dropped here BEFORE any await

    app_state.pending_start.with_current(task_generation, || {
        MEDIA_CONTROLLER.resume_if_we_paused();
    });
    let capture_files = app_state.capture_files.take(task_generation);
    if let Some(files) = &capture_files {
        files.writer_stopped(writer_pending);
    }
    let mut dictation_telemetry =
        DictationCompletionGuard::new(&app, stop_requested, capture_metrics, task_generation).await;

    crate::trigger::engine_host::rebuild_engine_bindings_for_generation(&app, task_generation);
    if app_state
        .pending_start
        .with_current(task_generation, || {
            // Clean up ESC state
            app_state
                .esc_pressed_once
                .store(false, std::sync::atomic::Ordering::SeqCst);

            // Cancel any ESC timeout
            if let Ok(mut timeout_guard) = app_state.esc_timeout_handle.lock() {
                if let Some(handle) = timeout_guard.take() {
                    handle.abort();
                }
            }
        })
        .is_none()
    {
        finalizer.settled();
        return Ok(String::new());
    }

    log::debug!("Unregistered ESC key and cleaned up state");

    if stop_integrity_failure || stop_unfinalized {
        dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Failed;
        let path = app_state.current_recording_path.take(task_generation);
        if let Some(path) = path {
            if delivery_aborted(
                app_state.is_take_cancelled(task_generation),
                task_generation,
            ) {
                let _ = std::fs::remove_file(path);
            } else {
                let kind = RecoveryKind::Integrity;
                keep_in_order(&app, task_generation, ticket, &path, kind).await;
            }
        }
        start_cleanup::update_state(&app, task_generation, RecordingState::Idle, None);
        finalizer.settled();
        return Ok(String::new());
    }

    // Check if cancellation was requested
    if app_state.is_take_cancelled(task_generation) {
        dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Cancelled;
        log::info!("Recording was cancelled, skipping transcription");

        // Clean up audio file if it exists
        if let Some(audio_path) = app_state.current_recording_path.take(task_generation) {
            if let Err(e) = std::fs::remove_file(audio_path) {
                log::warn!("Failed to remove cancelled recording: {}", e);
            }
        }

        start_cleanup::update_state(&app, task_generation, RecordingState::Idle, None);
        hide_unneeded_early_pill(&app);

        finalizer.settled();
        return Ok("".to_string());
    }

    // Get the audio file path
    let audio_path = app_state.current_recording_path.take(task_generation);

    // If no audio path, there was no recording
    let audio_path = match audio_path {
        Some(path) => {
            // Check if file exists and has content
            if let Ok(metadata) = std::fs::metadata(&path) {
                log::debug!("Audio file size: {} bytes", metadata.len());
            } else {
                log::error!("Audio file does not exist");
            }
            path
        }
        None => {
            dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Empty;
            log::warn!("No audio file found - no recording was made");
            // Make sure to transition back to Idle state
            start_cleanup::update_state(&app, task_generation, RecordingState::Idle, None);
            finalizer.settled();
            return Ok("".to_string());
        }
    };
    // Register the file the upcoming transcription task will own as EARLY as
    // possible — the moment `stop_recording` takes ownership of the recording
    // path, before model selection / normalization. A `cancel_recording` that
    // arrives in this pre-spawn window (recorder already stopped, task not yet
    // spawned) can otherwise find no task to abort and no tracked path, leaving
    // the cancelled dictation's audio on disk. The slot is re-set just before
    // the spawn below (to the final, possibly-normalized, path), and the task's
    // own early-cancel finalize also removes the file — so a stale slot left by
    // an early-return path that removed the file itself is harmless (a later
    // cancel hits NotFound, the next registration overwrites it).
    set_in_flight_transcription_audio(task_generation, audio_path.clone());

    // Fast-path: handle header-only/empty WAV files before normalization
    if let Ok(meta) = std::fs::metadata(&audio_path) {
        // A valid WAV header is typically 44 bytes; <= 44 implies no audio samples were written
        if meta.len() <= 44 {
            dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Empty;

            let kind = if mic_dropped {
                RecoveryKind::MicDroppedEmpty
            } else {
                RecoveryKind::NoSpeech
            };
            keep_in_order(&app, task_generation, ticket, &audio_path, kind).await;
            // Frontend will hide pill after showing feedback
            update_recording_state_for(
                &app,
                Some(TakeId::new(task_generation)),
                RecordingState::Idle,
                None,
            );
            finalizer.settled();
            return Ok("".to_string());
        }
    }
    crate::product_analytics::capture_at(
        crate::product_analytics::ProductEvent::RecordingStopped {
            duration_ms: capture_metrics.as_ref().map(|metrics| metrics.duration_ms),
        },
        task_generation,
    );

    if mic_dropped {
        crate::outcome::present(
            &app,
            crate::outcome::Scope::take(task_generation),
            crate::outcome::Outcome::Note(Note::MicDropped {
                captured_ms: capture_metrics.map(|m| m.duration_ms).unwrap_or(0),
            }),
        );
    }
    let evidence_class = classify_speech_evidence(capture_metrics, None);
    if evidence_class.would_skip_engine()
        && !(mic_dropped
            && evidence_class
                == crate::audio::speech_evidence::SpeechEvidenceClass::HighConfidenceNoSpeech)
    {
        let mut speech_evidence_attempt =
            SpeechEvidenceAttempt::new("none".to_string(), "pre_engine", capture_metrics)
                .with_shadow_file(&audio_path, task_generation, true);
        if evidence_class
            == crate::audio::speech_evidence::SpeechEvidenceClass::HighConfidenceNoSpeech
        {
            dictation_telemetry.facts.outcome =
                crate::product_analytics::DictationOutcome::NoSpeech;
            speech_evidence_attempt.set_outcome(SpeechEvidenceOutcome::SkippedNoSpeech);
            log::info!(
                "Skipping speech engine: capture below calibrated no-speech floor (no sustained speech, negligible energy)"
            );
            let kind = RecoveryKind::NoSpeech;
            keep_in_order(&app, task_generation, ticket, &audio_path, kind).await;
            update_recording_state_for(
                &app,
                Some(TakeId::new(task_generation)),
                RecordingState::Idle,
                None,
            );

            finalizer.settled();
            return Ok(String::new());
        }

        speech_evidence_attempt.set_outcome(SpeechEvidenceOutcome::SkippedNoInput);
        dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Empty;
        log::info!("Skipping speech engine: capture contained only exact digital zero samples");
        let kind = if mic_dropped {
            RecoveryKind::MicDroppedEmpty
        } else {
            RecoveryKind::NoSpeech
        };
        keep_silent_in_order(&app, task_generation, ticket, &audio_path, kind).await;
        update_recording_state_for(
            &app,
            Some(TakeId::new(task_generation)),
            RecordingState::Idle,
            None,
        );
        finalizer.settled();
        return Ok(String::new());
    }

    // Decide engine early to optionally skip normalization for cloud providers
    let config = match get_recording_config(&app).await {
        Ok(config) => config,
        Err(_) => {
            dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Failed;
            let kind = RecoveryKind::Integrity;
            keep_in_order(&app, task_generation, ticket, &audio_path, kind).await;
            update_recording_state_for(
                &app,
                Some(TakeId::new(task_generation)),
                RecordingState::Idle,
                None,
            );
            finalizer.settled();
            return Err("Recording configuration unavailable".into());
        }
    };
    if dictation_telemetry.facts.engine != crate::product_analytics::EngineKind::Remote {
        dictation_telemetry.facts.engine = dictation_engine_from_id(&config.current_engine);
        dictation_telemetry.facts.model = config.current_model.clone();
        if dictation_telemetry.facts.engine == crate::product_analytics::EngineKind::Cloud {
            dictation_telemetry.facts.transport =
                crate::product_analytics::DictationTransport::Rest;
        }
    }

    let whisper_manager = app.state::<AsyncRwLock<WhisperManager>>();

    // Check for active remote server FIRST - if set, use remote transcription
    let remote_settings = app.state::<AsyncMutex<RemoteSettings>>();
    let active_remote = {
        let settings = remote_settings.lock().await;
        log::info!(
            "🔍 [REMOTE DEBUG] Checking remote settings: active_connection_id={:?}, saved_connections={}",
            settings.active_connection_id,
            settings.saved_connections.len()
        );
        let conn = settings.get_active_connection().cloned();
        log::info!(
            "🔍 [REMOTE DEBUG] get_active_connection returned: {:?}",
            conn.as_ref().map(|c| &c.id)
        );
        conn
    };

    log::info!(
        "🔍 [REMOTE DEBUG] active_remote is_some={}",
        active_remote.is_some()
    );

    let engine_selection = if let Some(remote_conn) = active_remote {
        dictation_telemetry.facts.engine = crate::product_analytics::EngineKind::Remote;
        dictation_telemetry.facts.model.clear();
        dictation_telemetry.facts.transport = crate::product_analytics::DictationTransport::Remote;
        if matches!(
            remote_conn.status,
            crate::remote::settings::ConnectionStatus::Online
        ) {
            log::info!("🌐 Using remote server for transcription");
            ActiveEngineSelection::Remote {
                server_id: remote_conn.id.clone(),
                server_name: remote_conn.display_name(),
                host: remote_conn.host,
                port: remote_conn.port,
                password: remote_conn.password,
            }
        } else {
            dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Failed;
            finalizer.settled();
            return refuse_missing_engine(
                &app,
                &audio_path,
                task_generation,
                "Selected remote unavailable",
                "Selected remote unavailable. Reconnect or choose another source.",
                ticket,
            )
            .await;
        }
    } else {
        match config.current_engine.as_str() {
            "parakeet" => {
                if config.current_model.is_empty() {
                    dictation_telemetry.facts.outcome =
                        crate::product_analytics::DictationOutcome::Failed;
                    finalizer.settled();
                    return refuse_missing_engine(
                        &app,
                        &audio_path,
                        task_generation,
                        "No Parakeet model selected",
                        "Please select a Parakeet model before recording.",
                        ticket,
                    )
                    .await;
                }

                let parakeet_manager = app.state::<ParakeetManager>();
                let models = parakeet_manager.list_models();
                if let Some(status) = models.into_iter().find(|m| m.name == config.current_model) {
                    if !status.downloaded {
                        dictation_telemetry.facts.outcome =
                            crate::product_analytics::DictationOutcome::Failed;
                        finalizer.settled();
                        return refuse_missing_engine(
                            &app,
                            &audio_path,
                            task_generation,
                            "Selected Parakeet model is not downloaded",
                            "Please download the selected Parakeet model before recording.",
                            ticket,
                        )
                        .await;
                    }
                } else {
                    dictation_telemetry.facts.outcome =
                        crate::product_analytics::DictationOutcome::Failed;
                    finalizer.settled();
                    return refuse_missing_engine(
                        &app,
                        &audio_path,
                        task_generation,
                        "Selected Parakeet model is not available",
                        "The selected Parakeet model is unavailable. Please download it again.",
                        ticket,
                    )
                    .await;
                }

                ActiveEngineSelection::Parakeet {
                    model_name: config.current_model.clone(),
                }
            }
            engine if crate::cloud_stt::CloudProvider::from_id(engine).is_some() => {
                let provider = crate::cloud_stt::CloudProvider::from_id(engine).unwrap();
                if config.current_model.is_empty() {
                    dictation_telemetry.facts.outcome =
                        crate::product_analytics::DictationOutcome::Failed;
                    finalizer.settled();
                    return refuse_missing_engine(
                        &app,
                        &audio_path,
                        task_generation,
                        "No cloud transcription model configured",
                        "Please choose a cloud transcription model from Models before recording.",
                        ticket,
                    )
                    .await;
                }

                if !crate::secure_store::secure_has(&app, provider.key_name()).unwrap_or(false) {
                    dictation_telemetry.facts.outcome =
                        crate::product_analytics::DictationOutcome::Failed;
                    finalizer.settled();
                    return refuse_missing_engine(
                        &app,
                        &audio_path,
                        task_generation,
                        &format!("{} key not configured", provider.display_name()),
                        &format!(
                            "Please configure your {} key in Models before recording.",
                            provider.display_name()
                        ),
                        ticket,
                    )
                    .await;
                }

                ActiveEngineSelection::Cloud {
                    provider,
                    model_name: config.current_model.clone(),
                }
            }
            _ => {
                let downloaded_models = whisper_manager.read().await.get_downloaded_model_names();
                log::debug!("Downloaded Whisper models: {:?}", downloaded_models);

                if downloaded_models.is_empty() {
                    dictation_telemetry.facts.outcome =
                        crate::product_analytics::DictationOutcome::Failed;
                    finalizer.settled();
                    return refuse_missing_engine(
                    &app,
                    &audio_path,
                        task_generation,
                    "No speech recognition models installed",
                    "Please download at least one speech recognition model from Models to use Voicetypr.",
                    ticket,
                )
                .await;
                }

                log_start("MODEL_SELECTION");
                log_with_context(
                    log::Level::Debug,
                    "Selecting model",
                    &[(
                        "available_count",
                        downloaded_models.len().to_string().as_str(),
                    )],
                );

                let configured_model = if !config.current_model.is_empty() {
                    Some(config.current_model.clone())
                } else {
                    None
                };

                let chosen_model = if let Some(configured_model) = configured_model {
                    if downloaded_models.contains(&configured_model) {
                        log_model_operation(
                            "SELECTION",
                            &configured_model,
                            "CONFIGURED_AVAILABLE",
                            None,
                        );
                        configured_model
                    } else {
                        let models_by_size = whisper_manager.read().await.get_models_by_size();
                        let fallback_model = select_best_fallback_model(
                            &downloaded_models,
                            &configured_model,
                            &models_by_size,
                        );

                        log_model_operation(
                            "FALLBACK",
                            &fallback_model,
                            "SELECTED",
                            Some(&{
                                let mut ctx = std::collections::HashMap::new();
                                ctx.insert("requested".to_string(), configured_model.clone());
                                ctx.insert(
                                    "reason".to_string(),
                                    "configured_not_available".to_string(),
                                );
                                ctx
                            }),
                        );

                        crate::outcome::present(
                            &app,
                            crate::outcome::Scope::take(task_generation),
                            crate::outcome::Outcome::Note(Note::ModelFallback {
                                engine_short: crate::pill::context::engine_short_name(
                                    &configured_model,
                                    "whisper",
                                ),
                                alt_engine_short: crate::pill::context::engine_short_name(
                                    &fallback_model,
                                    "whisper",
                                ),
                            }),
                        );

                        fallback_model
                    }
                } else {
                    let models_by_size = whisper_manager.read().await.get_models_by_size();
                    let best_model =
                        select_best_fallback_model(&downloaded_models, "", &models_by_size);

                    log_model_operation(
                        "AUTO_SELECTION",
                        &best_model,
                        "SELECTED",
                        Some(&{
                            let mut ctx = std::collections::HashMap::new();
                            ctx.insert("reason".to_string(), "no_model_configured".to_string());
                            ctx.insert("strategy".to_string(), "best_available".to_string());
                            ctx
                        }),
                    );

                    best_model
                };

                let model_path = whisper_manager.read().await.get_model_path(&chosen_model);
                let Some(model_path) = model_path else {
                    dictation_telemetry.facts.outcome =
                        crate::product_analytics::DictationOutcome::Failed;
                    finalizer.settled();
                    return refuse_missing_engine(
                        &app,
                        &audio_path,
                        task_generation,
                        "Selected model unavailable",
                        "The selected model is unavailable.",
                        ticket,
                    )
                    .await;
                };

                ActiveEngineSelection::Whisper {
                    model_name: chosen_model,
                    model_path,
                }
            }
        }
    };
    let engine_route = engine_selection.route();
    dictation_telemetry.facts.engine = engine_selection.analytics_kind();
    dictation_telemetry.facts.model = match &engine_selection {
        ActiveEngineSelection::Remote { .. } => String::new(),
        _ => engine_selection.model_name().to_string(),
    };
    dictation_telemetry.facts.transport = dictation_transport(&engine_selection, None);
    let mut speech_evidence_attempt = SpeechEvidenceAttempt::new(
        engine_selection.engine_name().to_string(),
        engine_route,
        capture_metrics,
    )
    .with_shadow_file(&audio_path, task_generation, false);
    let mut prepared_metrics = None;
    let audio_path = match &engine_selection {
        ActiveEngineSelection::Cloud { provider, .. } => {
            log::info!(
                "[RECORD] {} selected — skipping normalization",
                provider.display_name()
            );
            audio_path
        }
        ActiveEngineSelection::Remote { .. } => {
            log::info!("[RECORD] Remote server selected — skipping normalization");
            audio_path
        }
        _ => {
            let normalization_started = std::time::Instant::now();
            // Normalize captured audio to Whisper contract (WAV PCM s16, mono, 16k):
            // try in-process first (off the async runtime), fall back to the streaming decoder.
            let parent_dir = audio_path
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| std::path::Path::new(".").to_path_buf());

            let normalized_path = {
                let a = audio_path.clone();
                let d = parent_dir.clone();
                let in_proc = tokio::task::spawn_blocking(move || {
                    crate::audio::normalizer::normalize_to_whisper_wav_with_metrics(&a, &d)
                })
                .await;
                match in_proc {
                    Ok(Ok(normalized)) => {
                        prepared_metrics = Some(normalized.metrics);
                        normalized.path
                    }
                    other => {
                        let reason = match &other {
                            Ok(Ok(_)) => unreachable!(),
                            Ok(Err(_)) => "normalizer error",
                            Err(e) if e.is_panic() => "task panicked",
                            Err(_) => "task cancelled",
                        };
                        log::warn!(
                            "In-process audio normalization failed; falling back to streaming decode (reason={})",
                            reason
                        );
                        let ts = chrono::Local::now().format("%Y%m%d_%H%M%S");
                        let out_path = parent_dir.join(format!("normalized_{}.wav", ts));
                        if crate::audio::decode::normalize_to_wav_async(
                            audio_path.to_path_buf(),
                            out_path.to_path_buf(),
                        )
                        .await
                        .is_err()
                        {
                            speech_evidence_attempt
                                .set_outcome(SpeechEvidenceOutcome::PreparationFailure);
                            dictation_telemetry.facts.outcome =
                                crate::product_analytics::DictationOutcome::Failed;
                            log::error!("Audio normalization (decode) failed");
                            if !crate::recording::queue::waits_for_older(task_generation) {
                                update_recording_state_for(
                                    &app,
                                    Some(TakeId::new(task_generation)),
                                    RecordingState::Error,
                                    Some("Audio normalization failed".to_string()),
                                );
                            }
                            let kind = RecoveryKind::Integrity;
                            keep_in_order(&app, task_generation, ticket, &audio_path, kind).await;
                            let _ = std::fs::remove_file(&out_path);
                            update_recording_state_for(
                                &app,
                                Some(TakeId::new(task_generation)),
                                RecordingState::Idle,
                                None,
                            );
                            finalizer.settled();
                            return Err("Audio normalization failed".to_string());
                        }
                        out_path
                    }
                }
            };
            log::info!(
                "transcription_stage_timing stage=audio_preparation duration_ms={}",
                normalization_started.elapsed().as_millis()
            );
            speech_evidence_attempt.set_prepared(prepared_metrics);

            // Remove raw capture after successful normalization
            if let Err(e) = std::fs::remove_file(&audio_path) {
                log::debug!("Failed to remove raw audio: {}", e);
            }

            // Determine min duration based on recording mode (PTT vs Toggle) once
            let (min_duration_s_f32, min_duration_label) = {
                let app_state = app.state::<AppState>();
                let mode = app_state
                    .recording_mode
                    .lock()
                    .ok()
                    .map(|g| *g)
                    .unwrap_or(RecordingMode::Toggle);
                match mode {
                    RecordingMode::PushToTalk => (0.5f32, "0.5".to_string()),
                    RecordingMode::Toggle => (0.5f32, "0.5".to_string()),
                }
            };

            // Duration gate (mode-specific) using normalized file
            let duration_gate = (|| -> Result<(bool, u64), String> {
                let reader = hound::WavReader::open(&normalized_path)
                    .map_err(|e| format!("Failed to open normalized wav: {}", e))?;
                let spec = reader.spec();
                let frames = reader.duration() / spec.channels as u32; // mono expected
                let duration = frames as f32 / spec.sample_rate as f32;
                let duration_ms = ((frames as u64).saturating_mul(1000))
                    .saturating_add(spec.sample_rate as u64 - 1)
                    / spec.sample_rate as u64;
                log_with_context(
                    log::Level::Info,
                    "NORMALIZED_AUDIO",
                    &[
                        ("sample_rate", spec.sample_rate.to_string().as_str()),
                        ("channels", spec.channels.to_string().as_str()),
                        ("bits", spec.bits_per_sample.to_string().as_str()),
                        ("duration_s", format!("{:.2}", duration).as_str()),
                    ],
                );
                Ok((duration < min_duration_s_f32, duration_ms))
            })();

            if matches!(duration_gate, Ok((true, _))) && !mic_dropped {
                dictation_telemetry.facts.outcome =
                    crate::product_analytics::DictationOutcome::Empty;
                speech_evidence_attempt.set_outcome(SpeechEvidenceOutcome::RecordingTooShort);
                let label = min_duration_label.to_string();
                settle_in_order(
                    &app,
                    task_generation,
                    ticket,
                    &normalized_path,
                    move |app, path| async move {
                        emit_recording_too_short_feedback(&app, &label, task_generation);
                        crate::recording::kept::handoff(
                            &app,
                            task_generation,
                            &path,
                            RecoveryKind::NoSpeech,
                        )
                        .await;
                    },
                )
                .await;
                // Frontend will hide pill after showing feedback
                update_recording_state_for(
                    &app,
                    Some(TakeId::new(task_generation)),
                    RecordingState::Idle,
                    None,
                );
                finalizer.settled();
                return Ok("".to_string());
            }

            normalized_path
        }
    };
    finalizer.holds(audio_path.clone(), capture_files.clone());

    log_with_context(
        log::Level::Debug,
        "Proceeding to transcription",
        &[("stage", "pre_transcription")],
    );
    log::debug!(
        "Using cached config: model={}, speech_language={}, transcription_task={}, final_text_language={}, ai_enabled={}",
        config.current_model,
        config.speech_language,
        config.transcription_task,
        config.final_text_language,
        config.ai_enabled
    );

    // Resolved against the engine this take actually uses, from the user's
    // own choice, and kept on the take for the outcome model to present.
    let language_resolution = super::speech_language::resolve_for_source(
        &app,
        engine_selection.engine_name(),
        engine_selection.model_name(),
        config.language.requested(),
    );
    crate::recording::take::set_language(
        crate::recording::take::TakeId::new(task_generation),
        language_resolution.clone(),
    );
    let language = if config.speech_language.is_empty() {
        None
    } else {
        Some(
            language_resolution
                .used()
                .unwrap_or(config.language.requested())
                .to_string(),
        )
    };
    let transcription_task =
        crate::writing::job_pipeline_config(&app, Some(TakeId::new(task_generation)))
            .map(|config| config.personal_dictation())
            .and_then(|personal| {
                resolve_transcription_task_for_audio(
                    personal,
                    false,
                    Some(config.transcription_task.as_str()),
                )
            })
            .inspect_err(|_| {
                dictation_telemetry.facts.outcome =
                    crate::product_analytics::DictationOutcome::Failed;
            })?;
    let translate_to_english = task_uses_translate_to_english(&transcription_task);

    let engine_label = engine_selection.engine_name().to_string();
    let selected_model_name = engine_selection.model_name().to_string();

    log::info!(
        "🤖 Using {} model for transcription: {}",
        engine_label,
        selected_model_name
    );
    log::info!(
        "[LANGUAGE] stop_recording: language={:?}, transcription_task={}, translate={}",
        language.as_deref(),
        transcription_task,
        translate_to_english
    );

    let transcription_job = build_transcription_job(
        TranscriptionSource::DesktopRecording,
        engine_label.clone(),
        selected_model_name.clone(),
        language.clone(),
        translate_to_english,
    );
    let audio_path_clone = audio_path.clone();
    // Use the generation captured when stop_recording took ownership of this
    // audio path, before any model-selection/normalization awaits. Capturing
    // here would let a stale stop adopt a newer recording's generation.
    // A cancelled or replaced take never claims the transcription slots: after
    // Cancel a newer take's stop may run beside this one.
    if !claim_transcription(&app, task_generation, &audio_path_clone) {
        log::info!("Stop no longer owns its take; skipping transcription");
        let _ = std::fs::remove_file(&audio_path_clone);
        finalizer.settled();
        return Ok(String::new());
    }
    let engine_selection_for_task = engine_selection;
    let language_for_task = language.clone();
    let selected_model_name_for_task = selected_model_name.clone();
    let transcription_job_for_task = transcription_job.clone();
    let speech_evidence_attempt_for_task = speech_evidence_attempt;
    // Spawn and track the transcription task
    let app_for_task = app.clone();
    let task_handle = tokio::spawn(
        crate::whisper::transcriber::ATTEMPT_BACKEND.scope(
            std::cell::Cell::new(None),
            async move {
        let _ticket = ticket;
        let _context_finish = context_finish;
        let _capture_files = capture_files;
        dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Cancelled;
        let mut speech_evidence_attempt = speech_evidence_attempt_for_task;
        log::debug!("Transcription task started");

        // Update state to transcribing
        update_recording_state_for(&app_for_task, Some(TakeId::new(task_generation)), RecordingState::Transcribing, None);
        // Also emit legacy event to pill window
        if !recording_generation_is_stale(task_generation) {
            let _ = emit_to_window(
                &app_for_task,
                "pill",
                "transcription-started",
                serde_json::json!({ "generation": task_generation }),
            );
        }
        // Give UI a moment to render the loader before heavy CPU work
        tokio::task::yield_now().await;
        // Older takes transcribe first; a take cancelled while it waits never starts.
        if !crate::recording::queue::wait_to_transcribe(&app_for_task, task_generation).await {
            finalize_in_flight_audio(task_generation, &audio_path_clone);
            return;
        }

        // Check for cancellation before loading model
        let app_state = app_for_task.state::<AppState>();
        if app_state.is_take_cancelled(task_generation) {
            speech_evidence_attempt.set_outcome(SpeechEvidenceOutcome::CancelledBeforeEngine);
            log::info!("Transcription cancelled before model loading");
            // The task observed cancellation itself (cancel set the flag but
            // either did not, or could not, abort this handle in time). Remove
            // the task-owned temp recording and release the tracker so the
            // cancelled dictation's audio is never left on disk. This is the
            // SAME cleanup the normal completion path runs below; the old
            // early-cancel branch returned here without it, orphaning the file.
            finalize_in_flight_audio(task_generation, &audio_path_clone);

            // Hide pill window since we're cancelling (only if show_pill_indicator is false)
            if crate::recording::queue::owns_pill(task_generation) && should_hide_pill(&app_for_task).await {
                if let Err(e) =
                    crate::commands::window::hide_pill_widget(app_for_task.clone()).await
                {
                    log::error!("Failed to hide pill window on cancellation: {}", e);
                }
            }

            update_recording_state_for(&app_for_task, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
            return;
        }

        let mut decode_journey =
            DecodeJourneyGuard::new(engine_selection_for_task.analytics_kind(), task_generation);
        let decode_started = Instant::now();

        let transcription_result: Result<TranscriptionResult, TranscriptionFailure> =
            match &engine_selection_for_task {
                // Cloud WS-final authority (plans 043b + 044): the cloud WS final is
                // the AUTHORITATIVE result when a WS ran AND this is a plain
                // transcribe (the WS config never translates). On any WS gap (no slot,
                // generation mismatch, error, empty text, timeout) the task falls
                // through to REST-on-WAV below — the only path that double-bills,
                // and only on WS failure. Engine-agnostic: Soniox and Deepgram both
                // register via CLOUD_WS_FINAL.
                ActiveEngineSelection::Cloud {
                    provider:
                        provider @ (crate::cloud_stt::CloudProvider::Soniox
                        | crate::cloud_stt::CloudProvider::Deepgram),
                    ..
                } if transcription_job_for_task.task
                    == crate::transcription::TranscriptionTask::Transcribe =>
                {
                    let ws_final = take_cloud_ws_final(task_generation, *provider).await;
                    dictation_telemetry.facts.transport = dictation_transport(&engine_selection_for_task, Some(ws_final.is_some()));
                    if let Some(text) = ws_final {
                        log::info!(
                            "Cloud WS-final authoritative ({} chars); REST skipped",
                            text.chars().count()
                        );
                        Ok(TranscriptionResult::new(&transcription_job_for_task, text))
                    } else {
                        match build_desktop_transcription_request(
                            &app_for_task,
                            &engine_selection_for_task,
                            &transcription_job_for_task,
                            language_for_task.clone(),
                            audio_path_clone.clone(),
                            task_generation,
                        ) {
                            Ok(request) => transcribe_with_app(&app_for_task, request)
                                .await
                                .map_err(desktop_failure_from_transcription_error),
                            Err(failure) => Err(failure),
                        }
                    }
                }
                // Local + cloud run through the shared transcription executor (plan
                // 020 Stage 2): it owns normalization, the interactive watchdog /
                // shared cancel flag, Whisper retry, and the cloud network timeout.
                ActiveEngineSelection::Whisper { .. }
                | ActiveEngineSelection::Parakeet { .. }
                | ActiveEngineSelection::Cloud { .. } => {
                    match build_desktop_transcription_request(
                        &app_for_task,
                        &engine_selection_for_task,
                        &transcription_job_for_task,
                        language_for_task.clone(),
                        audio_path_clone.clone(),
                        task_generation,
                    ) {
                        Ok(request) => transcribe_with_app(&app_for_task, request)
                            .await
                            .map_err(desktop_failure_from_transcription_error),
                        Err(failure) => Err(failure),
                    }
                }
                ActiveEngineSelection::Remote {
                    server_id,
                    host,
                    port,
                    password,
                    ..
                } => {
                    async {
                        let remote_start = std::time::Instant::now();
                        log::info!("🌐 [Remote] Starting transcription");

                        let audio_data = std::fs::read(&audio_path_clone).map_err(|e| {
                            TranscriptionFailure::local(format!("Failed to read audio file: {}", e))
                        })?;

                        let audio_size_kb = audio_data.len() as f64 / 1024.0;
                        log::info!(
                            "🌐 [Remote] Sending {:.1} KB audio (+{}ms)",
                            audio_size_kb,
                            remote_start.elapsed().as_millis()
                        );

                        let server_conn =
                            RemoteServerConnection::new(host.clone(), *port, password.clone());

                        let request_context =
                            crate::commands::remote::resolve_remote_request_context(
                                &app_for_task,
                                server_id,
                                transcription_job_for_task.spoken_language.as_deref(),
                            )
                            .await;

                        let request = RemoteTranscriptionRequest::new(
                            audio_data,
                            RemoteTimeoutSource::LiveRecording,
                        )
                        .with_language_and_task(
                            transcription_job_for_task.spoken_language.clone(),
                            Some(transcription_task_header_value(
                                transcription_job_for_task.task,
                            )),
                        )
                        .with_context(request_context);
                        let timeout_ms = timeout_ms_for_wav_file(
                            audio_path_clone.to_string_lossy().as_ref(),
                            RemoteTimeoutSource::LiveRecording,
                        );
                        match client::transcribe_audio(&server_conn, request, timeout_ms).await {
                            Ok(response) => {
                                log::info!(
                                "🌐 [Remote] Transcription COMPLETED: {} chars received",
                                response.text.len()
                            );
                                Ok(build_remote_transcription_result(
                                    &transcription_job_for_task,
                                    response,
                                ))
                            }
                            Err(error) => {
                                log::warn!(
                                "🌐 [Remote] Remote transcription FAILED after {}ms: {}",
                                remote_start.elapsed().as_millis(),
                                error
                            );
                                Err(TranscriptionFailure::Remote(error))
                            }
                        }
                    }
                    .await
                }
            };
        // Plan 060: terminal decode failures become alertable PostHog
        // events (fixed class-suffixed message + closed-vocabulary tags).
        // Cancelled dictations are user intent, not failures — never sent.
        // The PostHog decode journey records success/failure/cancel.
        {
            let cancelled = match &transcription_result {
                Err(TranscriptionFailure::Local { message, .. }) => {
                    message.contains("cancelled") || message.contains("Cancelled")
                }
                _ => false,
            };
            if !cancelled {
                decode_journey.set_outcome(transcription_result.is_ok());
            }
            if let Err(failure) = &transcription_result {
                if !cancelled {
                    let backend = if matches!(
                        engine_selection_for_task,
                        ActiveEngineSelection::Whisper { .. }
                    ) {
                        crate::whisper::transcriber::attempt_backend()
                    } else {
                        None
                    };
                    crate::telemetry::capture_transcription_failure(
                        engine_kind_label(&engine_selection_for_task),
                        &engine_model_label(&engine_selection_for_task),
                        backend,
                        &transcription_failure_class(failure),
                        Some(decode_started.elapsed().as_millis() as u64),
                        task_generation,
                    );
                }
            }
        }
        drop(decode_journey);

        speech_evidence_attempt.set_outcome(if transcription_result.is_ok() {
            SpeechEvidenceOutcome::EngineSuccess
        } else {
            SpeechEvidenceOutcome::EngineFailure
        });
        // A take with no text to land still tells the user in start order.
        let has_words = matches!(&transcription_result, Ok(result) if !is_non_speech_transcript(&result.raw_text));
        if !has_words
            && !crate::recording::queue::wait_to_land(&app_for_task, task_generation, crate::recording::queue::Landing::Outcome).await
        {
            finalize_in_flight_audio(task_generation, &audio_path_clone);
            return;
        }

        // Decide persistence BEFORE touching the file. PRIVACY: a cancelled
        // dictation — or one whose recording generation has gone stale (a newer
        // recording started beneath this task) — is never written to disk, even
        // when the transcription succeeded or failed with a normally-saveable
        // (retryable) failure. This is the PRE-copy snapshot: it reads the
        // flags before the (synchronous) copy so a cancel already in effect
        // skips the write.
        let pre_discard =
            app_state.is_take_cancelled(task_generation) || crate::recording::take::abandoned(task_generation);
        // A voice command is decided here, before any audio is saved, so a
        // command's recording is never written.
        let voice_utterance = match &transcription_result {
            Ok(transcription) => super::voice_commands::classify(&app_for_task, transcription),
            Err(_) => crate::writing::Utterance::Dictation,
        };
        let is_voice_command = matches!(voice_utterance, crate::writing::Utterance::Command(_));
        let mut recording_file =
            if should_save_recording_audio(pre_discard || is_voice_command, transcription_result.as_ref().err()) {
                maybe_save_recording_if_current(&app_for_task, task_generation, &audio_path_clone)
                    .await
            } else {
                None
            };
        // POST-COPY RECHECK (Race 2): a cancel/newer-generation arriving
        // DURING the copy slipped past the `pre_discard` snapshot. The delivery
        // gate below catches it and discards the text, but the audio was
        // already persisted — revoke it now so a cancelled dictation is never
        // left on disk, and drop the filename so history does not reference a
        // file we just deleted.
        if delivery_aborted(app_state.is_take_cancelled(task_generation), task_generation) && !pre_discard
        {
            if let Some(ref saved) = recording_file {
                revoke_saved_recording(&app_for_task, saved).await;
            }
            recording_file = None;
        }
        // Owned by this task from the copy on (nothing above yields between the
        // copy and here): an abort anywhere below, the kept-audio handoff
        // included, deletes it unless History recorded it.
        let mut saved_copy = UnrecordedCopy::new(&app_for_task, recording_file.clone());

        // Clean up the task-owned temp recording and release the in-flight
        // tracker slot regardless of outcome (so a concurrent cancel cannot
        // resurrect a removed path). Shared with the early-cancel branch.
        let recovery_kind = match &transcription_result {
            Ok(result) if is_non_speech_transcript(&result.raw_text) => Some(RecoveryKind::NoSpeech),
            Err(failure) => recovery_for_failure(failure, &engine_selection_for_task),
            _ => None,
        };
        if let Some(kind) = recovery_kind.filter(|_| !delivery_aborted(app_state.is_take_cancelled(task_generation), task_generation)) {
            match (kind, &engine_selection_for_task) {
                (
                    RecoveryKind::EngineTimedOut | RecoveryKind::EngineFailed,
                    ActiveEngineSelection::Whisper { .. } | ActiveEngineSelection::Parakeet { .. },
                ) => {
                    crate::recording::kept::handoff_failed_engine(
                        &app_for_task,
                        task_generation,
                        &audio_path_clone,
                        kind,
                        engine_selection_for_task.engine_name(),
                        engine_selection_for_task.model_name(),
                    )
                    .await
                }
                _ => crate::recording::kept::handoff(&app_for_task, task_generation, &audio_path_clone, kind).await,
            }
        } else {
            finalize_in_flight_audio(task_generation, &audio_path_clone);
        }

        if delivery_aborted(app_state.is_take_cancelled(task_generation), task_generation) {
            // A discard during the kept-audio handoff also revokes the saved copy.
            if let Some(ref saved) = recording_file {
                revoke_saved_recording(&app_for_task, saved).await;
            }
            if !recording_generation_is_stale(task_generation) { update_recording_state_for(&app_for_task, Some(TakeId::new(task_generation)), RecordingState::Idle, None); }
            return;
        }

        match transcription_result {
            Ok(transcription) => {
                // Final gate before delivering a result: reject if the user
                // cancelled, OR if a newer recording started beneath this task
                // (its generation advanced). The generation check is load-
                // bearing: `start_recording` clears the cancellation flag for
                // its own attempt, so the flag alone would let a stale prior-
                // generation result slip through and paste during a newer
                // recording.
                let cancelled = app_state.is_take_cancelled(task_generation);
                let stale = crate::recording::take::abandoned(task_generation);
                if cancelled || stale {
                    log::info!(
                        "Transcription result discarded (cancelled={}, stale_generation={})",
                        cancelled,
                        stale
                    );
                    // Revoke any audio saved for this result. The post-copy
                    // recheck above already handles a cancel that arrived DURING
                    // the copy; this closes the residual window where a cancel
                    // arrives between that recheck and this gate (the audio was
                    // persisted and would otherwise be left on disk).
                    if let Some(ref saved) = recording_file {
                        revoke_saved_recording(&app_for_task, saved).await;
                    }

                    // Hide pill window since we're discarding (only if show_pill_indicator is false)
                    if crate::recording::queue::owns_pill(task_generation) && should_hide_pill(&app_for_task).await {
                        if let Err(e) =
                            crate::commands::window::hide_pill_widget(app_for_task.clone()).await
                        {
                            log::error!("Failed to hide pill window on discard: {}", e);
                        }
                    }

                    update_recording_state_for(&app_for_task, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                    return;
                }

                log::debug!(
                    "Transcription successful, {} chars",
                    transcription.raw_text.len()
                );

                // Check if transcription is empty or just noise
                if is_non_speech_transcript(&transcription.raw_text) {
                    update_recording_state_for(&app_for_task, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                    dictation_telemetry.facts.outcome = if transcription.raw_text.trim().is_empty() {
                        crate::product_analytics::DictationOutcome::Empty
                    } else {
                        crate::product_analytics::DictationOutcome::NoSpeech
                    };
                    dictation_telemetry.text_ready("");
                    log::info!("Whisper returned empty transcription - no speech detected");

                    // Emit graceful feedback to user via island feedback
                    crate::outcome::present(&app_for_task, crate::outcome::Scope::take(task_generation), crate::outcome::Outcome::NothingHeard(crate::outcome::NothingHeard::NoSpeech));

                    // Wait for feedback to show before hiding pill
                    let app_for_hide = app_for_task.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
                            if recording_generation_is_stale(task_generation) { return; }

                        // Hide pill window (only if show_pill_indicator is false)
                        if should_hide_pill(&app_for_hide).await && !crate::recording::kept::has_generation(task_generation) {
                            if let Err(e) =
                                crate::commands::window::hide_pill_widget(app_for_hide.clone())
                                    .await
                            {
                                log::error!("Failed to hide pill window: {}", e);
                            }
                        }

                        // Transition back to Idle
                        update_recording_state_for(&app_for_hide, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                    });

                    return;
                }

                let transcription = match voice_utterance {
                    crate::writing::Utterance::Dictation => transcription,
                    crate::writing::Utterance::Literal(raw_text) => crate::transcription::TranscriptionResult { raw_text, ..transcription },
                    crate::writing::Utterance::Command(command) => {
                        // A command's keys run only at this take's turn, into its own window.
                        if !crate::recording::queue::wait_to_land(&app_for_task, task_generation, crate::recording::queue::Landing::Text).await {
                            update_recording_state_for(&app_for_task, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                            return;
                        }
                        if matches!(crate::recording::queue::destination_verdict(task_generation), crate::recording::queue::Verdict::Hold(_)) {
                            crate::outcome::present(&app_for_task, crate::outcome::Scope::take(task_generation), crate::outcome::Outcome::Note(Note::CommandSkipped { reason: crate::insertion::voice_keys::SkipReason::FocusChanged }));
                            update_recording_state_for(&app_for_task, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                            return;
                        }
                        let result = super::voice_commands::run(&app_for_task, command, task_generation).await;
                        dictation_telemetry.facts.outcome = if result.is_ok() {
                            crate::product_analytics::DictationOutcome::Delivered
                        } else {
                            crate::product_analytics::DictationOutcome::Failed
                        };
                        dictation_telemetry.text_ready("");
                        let feedback_owns_pill = match result {
                            Err(super::voice_commands::Failure::NoPermission) => true,
                            // Leave the "didn't delete" note up for its usual time.
                            Err(super::voice_commands::Failure::Skipped) if crate::commands::pill_feedback::keep_visible_for_terminal(&app_for_task) => {
                                crate::commands::pill_feedback::schedule_terminal_hide(&app_for_task, task_generation, "pasted");
                                true
                            }
                            _ => false,
                        };
                        if !feedback_owns_pill && crate::recording::queue::owns_pill(task_generation) && should_hide_pill(&app_for_task).await {
                            if let Err(e) = crate::commands::window::hide_pill_widget(app_for_task.clone()).await {
                                log::error!("Failed to hide pill window after voice command: {}", e);
                            }
                        }
                        update_recording_state_for(&app_for_task, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                        return;
                    }
                };

                let polish_runs = crate::writing::job_pipeline_config(
                    &app_for_task,
                    Some(TakeId::new(task_generation)),
                )
                .is_ok_and(|config| config.polishes());
                if polish_runs {
                    crate::recording::queue::set_phase(&app_for_task, task_generation, crate::recording::queue::Phase::Polishing);
                }
                // The capsule's Polishing belongs to the newest take; an older take's row shows its own.
                let should_emit_enhancing = polish_runs && !recording_generation_is_stale(task_generation);

                if should_emit_enhancing {
                    let _ = app_for_task.emit("enhancing-started", ());
                }

                // Backend handles the complete flow
                let app_for_process = app_for_task.clone();
                let text_for_process = transcription.raw_text.clone();
                let model_for_process = transcription.model.clone();
                let transcription_for_process = transcription.clone();
                let should_emit_enhancing_for_task = should_emit_enhancing;
                let recording_file_for_task = recording_file.clone();

                (async move {
                    let mut saved_copy = saved_copy;
                    let formatting_started = Instant::now();

                    // 1. Process the transcription and enhancement
                    let (final_text, mut writing_metadata, should_deliver, writing_succeeded) =
                        match super::ai_lifecycle::recording_polish(
                            task_generation,
                            crate::writing::process_transcription_at(
                                app_for_process.clone(),
                                transcription_for_process.clone(),
                                task_generation,
                            ),
                        )
                        .await
                        {
                            Ok(writing_result) => {
                                let writing_succeeded = writing_result.ai_error.is_none();
                                if writing_succeeded && polish_was_guarded(&writing_result) {
                                    crate::outcome::present(&app_for_process, crate::outcome::Scope::take(task_generation), crate::outcome::Outcome::Note(Note::PolishSkipped { reason: PolishReason::Guard }));
                                }
                                if let Some(error) = writing_result.ai_error.as_ref() {
                                    crate::outcome::present(&app_for_process, crate::outcome::Scope::take(task_generation), crate::outcome::Outcome::Note(Note::PolishSkipped { reason: island::polish_reason(error) }));
                                    log::warn!(
                                        "AI polish failed with {}; delivering deterministic text",
                                        ai_failure_category(error)
                                    );
                                    if should_emit_enhancing_for_task {
                                        emit_enhancing_failed(&app_for_process, error);
                                    }

                                    if is_ai_auth_error(error) {
                                        let _ = emit_to_window(
                                            &app_for_process,
                                            "main",
                                            "ai-enhancement-auth-error",
                                            "Please check your AI API key in settings.",
                                        );
                                    }
                                } else if should_emit_enhancing_for_task {
                                    let _ = app_for_process.emit("enhancing-completed", ());
                                }

                                if writing_result.ai_applied {
                                    log::info!("AI enhancement applied successfully");
                                } else if !writing_result.polish_enabled {
                                    log::debug!("AI enhancement is disabled, using original text");
                                }
                                let polish_outcome = classify_polish_outcome(
                                    writing_result.polish_enabled,
                                    // Long unpunctuated text is kept before any provider call.
                                    writing_result.ai_error.as_ref().is_some_and(|error| {
                                        !matches!(
                                            error,
                                            crate::ai::error::AiProviderError::OutputGuard(
                                                crate::ai::output_guard::OutputGuardReason::LongUnpunctuated
                                            )
                                        )
                                    }),
                                    writing_result.ai_applied,
                                    writing_result.mode,
                                    writing_result.ai_execution.is_some(),
                                );
                                dictation_telemetry.facts.polish = polish_outcome;
                                dictation_telemetry.facts.app_category = writing_result.context_hint.as_ref()
                                    .map(crate::writing::classify)
                                    .unwrap_or(dictation_telemetry.facts.app_category);
                                let (provider_id, model_id) = writing_result
                                    .ai_execution
                                    .as_ref()
                                    .map(|execution| {
                                        (
                                            execution.provider_id.clone(),
                                            execution.model_id.clone(),
                                        )
                                    })
                                    .unwrap_or_default();
                                crate::product_analytics::capture_at(
                                    crate::product_analytics::ProductEvent::PolishFinished {
                                        outcome: polish_outcome,
                                        preset: writing_result.mode.into(),
                                        provider_id,
                                        model_id,
                                    },
                                    task_generation,
                                );
                                let plan = plan_desktop_writing_success(
                                    &transcription_for_process,
                                    &writing_result,
                                );
                                debug_assert_eq!(plan.save_history_entries, 1);
                                (
                                    plan.final_text,
                                    plan.writing_metadata,
                                    plan.should_deliver,
                                    writing_succeeded,
                                )
                            }
                            Err(crate::writing::WritingError::TranslationFailed { target_language, .. }) => {
                                crate::outcome::present(&app_for_process, crate::outcome::Scope::take(task_generation), crate::outcome::Outcome::Note(Note::TranslateFailed));
                                if should_emit_enhancing_for_task { let _ = app_for_process.emit("enhancing-failed", ()); }
                                let plan = plan_translation_failure(&transcription_for_process, &target_language);
                                (plan.final_text, plan.writing_metadata, plan.should_deliver, false)
                            }
                            Err(crate::writing::WritingError::OutputLanguageRequiresAi) => {
                                log::warn!("Formatting failed: Final output language requires AI enhancement or native translation");
                                if should_emit_enhancing_for_task {
                                    let _ = app_for_process.emit("enhancing-failed", ());
                                }


                                {
                                    crate::outcome::present(&app_for_process, crate::outcome::Scope::take(task_generation), crate::outcome::Outcome::Note(Note::PolishSkipped { reason: PolishReason::Guard }));
                                    (text_for_process.clone(), None, true, false)
                                }
                            }
                            Err(crate::writing::WritingError::Config(e)) => {
                                log::warn!("Formatting failed: {}", e);
                                if should_emit_enhancing_for_task {
                                    let _ = app_for_process.emit("enhancing-failed", ());
                                }


                                {
                                    crate::outcome::present(&app_for_process, crate::outcome::Scope::take(task_generation), crate::outcome::Outcome::Note(Note::PolishSkipped { reason: PolishReason::Guard }));
                                    (text_for_process.clone(), None, true, false)
                                }
                            }
                        };
                    dictation_telemetry.text_ready(&final_text);
                    // PostHog formatting journey (telemetry funnel removed, plan 047).
                    crate::product_analytics::capture_at(crate::product_analytics::ProductEvent::StageFinished {
                        stage: crate::product_analytics::JourneyStage::Formatting,
                        outcome: if writing_succeeded {
                            crate::product_analytics::JourneyOutcome::Succeeded
                        } else {
                            crate::product_analytics::JourneyOutcome::Failed
                        },
                        duration_ms: formatting_started.elapsed().as_millis() as u64,
                        engine: None,
                    }, task_generation);

                    // 2. Hide pill window first, then insert text with reduced delay
                    let app_state = app_for_process.state::<AppState>();
                    // Recheck (Race 3) after process_transcription: a cancel /
                    // newer-generation arriving during the (long) AI-polish
                    // await is invisible to the outer task's pre-delivery gate,
                    // which already passed. Abort before ANY side effect: no
                    // island feedback, no text insertion, no history; revoke audio.
                    if delivery_aborted(app_state.is_take_cancelled(task_generation), task_generation) {
                        dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Cancelled;
                        log::info!(
                            "Delivery discarded after enhancement (cancelled/stale gen={})",
                            task_generation
                        );
                        if let Some(ref saved) = recording_file_for_task {
                            revoke_saved_recording(&app_for_process, saved).await;
                        }
                        if crate::recording::queue::owns_pill(task_generation) && should_hide_pill(&app_for_process).await {
                            if let Err(e) =
                                crate::commands::window::hide_pill_widget(app_for_process.clone())
                                    .await
                            {
                                log::error!(
                                    "Failed to hide pill window on discarded delivery: {}",
                                    e
                                );
                            }
                        }
                        update_recording_state_for(&app_for_process, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                        return;
                    }

                    // Text lands strictly in start order, and never while a newer take is on the mic.
                    if !crate::recording::queue::wait_to_land(&app_for_process, task_generation, crate::recording::queue::Landing::Text).await {
                        dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Cancelled;
                        if let Some(ref saved) = recording_file_for_task {
                            revoke_saved_recording(&app_for_process, saved).await;
                        }
                        update_recording_state_for(&app_for_process, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                        return;
                    }
                    // Now handle text insertion or clipboard copy based on auto_paste_transcription.
                    // Missing setting keys default inside get_settings; actual settings-read failures fail closed
                    // to avoid surprising paste into the wrong app.
                    let auto_paste = match get_settings(app_for_process.clone()).await {
                        Ok(settings) => settings.auto_paste_transcription,
                        Err(error) => {
                            log::error!("Failed to read auto-paste setting: {}", error);
                            false
                        }
                    };
                    // Nothing is pasted into a place this take did not start in.
                    let held = crate::recording::queue::held_reason(task_generation, auto_paste && should_deliver);

                    // Preserve focus-safe insertion ordering unless the native
                    // pill is proven non-activating. Never show it for feedback.
                    if held.is_none()
                        && should_hide_pill(&app_for_process).await
                        && !(should_deliver && crate::commands::pill_feedback::keep_visible_for_terminal(&app_for_process))
                    {
                        if let Some(window_manager) = app_state.get_window_manager() {
                            if let Err(e) = window_manager.hide_pill_window().await {
                                log::error!("Failed to hide pill window: {}", e);
                            }
                        } else {
                            log::error!("WindowManager not initialized");
                        }
                    }

                    // Reduced delay to ensure focus stability after pill hide (was 50ms)
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;

                    if !should_deliver {
                        dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Failed;
                        update_recording_state_for(&app_for_process, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                        return;
                    }

                    let mut delivery_journey = DeliveryJourneyGuard::new(task_generation);

                    // Recheck (Race 3) IMMEDIATELY before text insertion: a
                    // cancel arriving during the pill-hide / sleep / settings-
                    // read window above must not paste stale/cancelled text.
                    if delivery_aborted(app_state.is_take_cancelled(task_generation), task_generation) {
                        dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Cancelled;
                        log::info!(
                            "Delivery discarded before insertion (cancelled/stale gen={})",
                            task_generation
                        );
                        if let Some(ref saved) = recording_file_for_task {
                            revoke_saved_recording(&app_for_process, saved).await;
                        }
                        update_recording_state_for(&app_for_process, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                        return;
                    }

                    if transcript_ready_cue_eligible(writing_succeeded, should_deliver) {
                        let cue_committed = persist_if_current(&app_state, task_generation, || {
                            crate::commands::audio_feedback::play_audio_feedback(
                                &app_for_process,
                                crate::commands::audio_feedback::AudioFeedbackCue::TranscriptReady,
                            );
                        });
                        if cue_committed.is_none() {
                            dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Cancelled;
                            log::info!(
                                "Skipped transcript-ready cue for stale/cancelled generation {}",
                                task_generation
                            );
                            if let Some(saved) = &recording_file_for_task {
                                revoke_saved_recording(&app_for_process, saved).await;
                            }
                            update_recording_state_for(&app_for_process, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                            return;
                        }
                    }

                    // Focus, or a newer take, may have moved during the hide and the pause above.
                    if let Some(reason) = held.or_else(|| crate::recording::queue::held_reason(task_generation, auto_paste)) {
                        // Its window is gone or not in front: keep the text for Paste here.
                        let held_now = persist_if_current(&app_state, task_generation, || {
                            crate::recording::queue::hold(&app_for_process, task_generation, final_text.clone());
                        });
                        if held_now.is_none() {
                            dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Cancelled;
                            if let Some(ref saved) = recording_file_for_task {
                                revoke_saved_recording(&app_for_process, saved).await;
                            }
                            update_recording_state_for(&app_for_process, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                            return;
                        }
                        delivery_journey.mark_succeeded();
                        dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Delivered;
                        dictation_telemetry.facts.paste = crate::product_analytics::DictationPaste::Skipped;
                        crate::outcome::present(&app_for_process, crate::outcome::Scope::take(task_generation), crate::outcome::Outcome::Held(crate::outcome::Held { reason }));
                    } else if auto_paste {
                        // Auto-paste enabled: insert text at cursor
                        let agent_note = crate::insertion::agent_note::for_take(task_generation);
                        let in_note_app = crate::insertion::agent_note::in_app(&agent_note);
                        let text_to_paste = crate::insertion::agent_note::text_for(&agent_note, in_note_app, &final_text, Instant::now())
                            .unwrap_or_else(|| final_text.clone());
                        let insert_result = persist_if_current(&app_state, task_generation, || {
                            crate::commands::text::insert_dictation_text(
                                app_for_process.clone(),
                                text_to_paste,
                                task_generation,
                                writing_metadata.as_ref().is_some_and(|m| m.get("original_text").is_some()),
                                crate::insertion::send::for_take(task_generation),
                            )
                        });
                        let Some(insert_future) = insert_result else {
                            dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Cancelled;
                            log::info!(
                                "Skipped text insertion for stale/cancelled generation {}",
                                task_generation
                            );
                            if let Some(ref saved) = recording_file_for_task {
                                revoke_saved_recording(&app_for_process, saved).await;
                            }
                            update_recording_state_for(&app_for_process, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                            return;
                        };
                        let insertion_start = Instant::now();
                        match insert_future.await {
                            Ok(crate::commands::text::Inserted::Held(reason)) => {
                                crate::recording::queue::hold_at_paste(&app_for_process, task_generation, final_text.clone(), reason);
                                delivery_journey.mark_succeeded();
                                dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Delivered;
                                dictation_telemetry.facts.paste = crate::product_analytics::DictationPaste::Skipped;
                            }
                            Ok(crate::commands::text::Inserted::Posted) => {
                                delivery_journey.mark_succeeded();
                                dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Delivered;
                                dictation_telemetry.facts.paste = crate::product_analytics::DictationPaste::Succeeded;
                                log::debug!("Paste posted at cursor");
                                crate::insertion::agent_note::pasted(&app_for_process, task_generation, &agent_note, in_note_app, Instant::now());
                            }
                            Ok(crate::commands::text::Inserted::Copied) => {
                                delivery_journey.mark_succeeded();
                                dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Delivered;
                                dictation_telemetry.facts.paste = crate::product_analytics::DictationPaste::Failed;
                                log::info!("Paste not posted; text left on clipboard (Copied)");
                            }
                            Err(e) => {
                                delivery_journey.mark_failed();
                                dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Failed;
                                dictation_telemetry.facts.paste = crate::product_analytics::DictationPaste::Failed;
                                log::error!("Failed to insert text: {}", e);
                                crate::telemetry::capture_error("paste_failed", crate::telemetry::ErrorContext { generation: Some(task_generation), ..Default::default() });
                                // A discarded take wants no text, so it is not told it got none.
                                if !delivery_aborted(app_state.is_take_cancelled(task_generation), task_generation) {
                                    crate::outcome::present(&app_for_process, crate::outcome::Scope::take(task_generation), if crate::commands::text::needs_accessibility(&e) {
                                        crate::outcome::Outcome::Refused(crate::outcome::Refusal::AccessibilityOff)
                                    } else {
                                        crate::outcome::Outcome::Delivered(crate::outcome::Delivered::PasteFailed)
                                    });
                                }
                            }
                        }
                        let insertion_ms = insertion_start
                            .elapsed()
                            .as_millis()
                            .min(u128::from(u64::MAX))
                            as u64;
                        log::info!(
                            "transcription_stage_timing stage=insertion method=auto_paste duration_ms={}",
                            insertion_ms
                        );
                        record_insertion_timing(&mut writing_metadata, insertion_ms);
                    } else {
                        // Auto-paste disabled: copy to clipboard and notify
                        let copy_result = persist_if_current(&app_state, task_generation, || {
                            crate::commands::text::copy_dictation_text_to_clipboard(app_for_process.clone(), final_text.clone(), task_generation)
                        });
                        let Some(copy_future) = copy_result else {
                            dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Cancelled;
                            log::info!(
                                "Skipped clipboard copy for stale/cancelled generation {}",
                                task_generation
                            );
                            if let Some(ref saved) = recording_file_for_task {
                                revoke_saved_recording(&app_for_process, saved).await;
                            }
                            update_recording_state_for(&app_for_process, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                            return;
                        };
                        let insertion_start = Instant::now();
                        match copy_future.await {
                            Ok(_) => {
                                delivery_journey.mark_succeeded();
                                dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Delivered;
                                dictation_telemetry.facts.paste = crate::product_analytics::DictationPaste::Skipped;
                                log::debug!("Text copied to clipboard (auto-paste disabled)");
                                crate::commands::text::emit_dictation_copy_outcome(
                                    &app_for_process,
                                    Some(true),
                                    final_text.split_whitespace().count() as u32,
                                    task_generation,
                                    writing_metadata.as_ref().is_some_and(|m| m.get("original_text").is_some()),
                                );

                            }
                            Err(e) => {
                                delivery_journey.mark_failed();
                                dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Failed;
                                dictation_telemetry.facts.paste = crate::product_analytics::DictationPaste::Skipped;
                                log::error!("Failed to copy text to clipboard: {}", e);
                                crate::telemetry::capture_error("paste_failed", crate::telemetry::ErrorContext { generation: Some(task_generation), ..Default::default() });
                                crate::commands::pill_feedback::schedule_terminal_hide(&app_for_process, task_generation, "failed");
                                if !delivery_aborted(app_state.is_take_cancelled(task_generation), task_generation) {
                                    crate::outcome::present(&app_for_process, crate::outcome::Scope::take(task_generation), crate::outcome::Outcome::Delivered(crate::outcome::Delivered::CopyFailed));
                                }
                            }
                        }
                        let insertion_ms = insertion_start
                            .elapsed()
                            .as_millis()
                            .min(u128::from(u64::MAX))
                            as u64;
                        log::info!(
                            "transcription_stage_timing stage=insertion method=clipboard duration_ms={}",
                            insertion_ms
                        );
                        record_insertion_timing(&mut writing_metadata, insertion_ms);
                    }

                    // Recheck (Race 3) IMMEDIATELY before history save: a cancel
                    // arriving during text insertion must not persist a history
                    // row (or reference a recording) for the cancelled/stale
                    // dictation. Revoke any saved audio too.
                    if delivery_aborted(app_state.is_take_cancelled(task_generation), task_generation) {
                        log::info!(
                            "Delivery discarded before history save (cancelled/stale gen={})",
                            task_generation
                        );
                        if let Some(ref saved) = recording_file_for_task {
                            revoke_saved_recording(&app_for_process, saved).await;
                        }
                        update_recording_state_for(&app_for_process, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                        return;
                    }

                    super::ai_lifecycle::delivered_if_successful(&app_for_process, task_generation, delivery_journey.succeeded);
                    // 5. Save to history inside the take, before Idle, so the next
                    // take cannot make a delivered dictation's save stale.
                    match save_transcription_with_recording_if_current(
                        app_for_process.clone(),
                        task_generation,
                        final_text.clone(),
                        model_for_process.clone(),
                        &mut saved_copy,
                        writing_metadata.clone(),
                    )
                    .await
                    {
                        Some(Ok(())) => {
                            let _ = emit_to_window(&app_for_process, "main", "history-updated", ());
                            log::debug!("Transcription saved to history successfully");
                        }
                        Some(Err(e)) => {
                            log::error!("Failed to save transcription to history: {}", e);
                            crate::telemetry::capture_error(
                                "history_save_failed",
                                crate::telemetry::ErrorContext {
                                    generation: Some(task_generation),
                                    ..Default::default()
                                },
                            );
                        }
                        None => log::info!(
                            "Skipped history save for stale/cancelled generation {}",
                            task_generation
                        ),
                    }

                    // 6. Transition to idle state
                    update_recording_state_for(&app_for_process, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                })
                .await;
            }
            Err(failure) => {
                dictation_telemetry.facts.outcome = if matches!(&failure, TranscriptionFailure::Local { message, .. } if message.contains("cancelled") || message.contains("Cancelled")) {
                    crate::product_analytics::DictationOutcome::Cancelled
                } else {
                    crate::product_analytics::DictationOutcome::Failed
                };
                match &failure {
                    TranscriptionFailure::Local { message: e, .. }
                        if e.contains("cancelled") || e.contains("Cancelled") =>
                    {
                        log::info!("Handling transcription cancellation");
                        // For cancellation, hide pill (only if show_pill_indicator is false) and go to Idle
                        if should_hide_pill(&app_for_task).await {
                            if let Err(hide_err) =
                                crate::commands::window::hide_pill_widget(app_for_task.clone())
                                    .await
                            {
                                log::error!(
                                    "Failed to hide pill window on cancellation: {}",
                                    hide_err
                                );
                            }
                        }
                        update_recording_state_for(&app_for_task, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                    }
                    TranscriptionFailure::Local { message: e, .. } if e.contains("too short") => {
                        // Handle "too short" errors with specific user feedback
                        log::info!("Recording was too short: {}", e);

                        // Clean up the audio file
                        // The recovery store owns this clip now.

                        // Emit specific feedback via island feedback
                        emit_recording_too_short_feedback(&app_for_task, "0.5", task_generation);

                        // Hide pill after showing feedback
                        let app_for_reset = app_for_task.clone();
                        tokio::spawn(async move {
                            tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
                            if recording_generation_is_stale(task_generation) { return; }

                            // Only hide if show_pill_indicator is false
                            if should_hide_pill(&app_for_reset).await && !crate::recording::kept::has_generation(task_generation) {
                                if let Err(e) =
                                    crate::commands::window::hide_pill_widget(app_for_reset.clone())
                                        .await
                                {
                                    log::error!("Failed to hide pill window: {}", e);
                                }
                            }

                            update_recording_state_for(&app_for_reset, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                        });
                    }
                    TranscriptionFailure::Remote(remote_error) => {
                        // Remote server error - emit specific event for system notification
                        log::warn!("Remote server error: {}", remote_error);

                        let can_retry_from_history =
                            if recording_file.is_some() {
                                let app_for_history = app_for_task.clone();
                                let model_name = selected_model_name_for_task.clone();
                                match save_failed_transcription_if_current(
                                    &app_for_history,
                                    task_generation,
                                    &failure,
                                    model_name,
                                    &mut saved_copy,
                                )
                                .await
                                {
                                    Some(Ok(())) => true,
                                    Some(Err(save_err)) => {
                                        log::error!(
                                            "Failed to save failed transcription: {}",
                                            save_err
                                        );
                                        false
                                    }
                                    None => false,
                                }
                            } else {
                                false
                            };

                        // Update pill message to guide user to History only when retry is durable
                        crate::outcome::present(&app_for_task, crate::outcome::Scope::take(task_generation), crate::outcome::Outcome::TranscribeFailed(crate::outcome::TranscribeFailed { retry_from_history: can_retry_from_history }));

                        update_recording_state_for(
                            &app_for_task,
                            Some(TakeId::new(task_generation)),
                            RecordingState::Error,
                            Some(failure.message()),
                        );

                        // Transition back to Idle after showing the error
                        let app_for_reset = app_for_task.clone();
                        tokio::spawn(async move {
                            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                            if recording_generation_is_stale(task_generation) { return; }
                            if should_hide_pill(&app_for_reset).await && !crate::recording::kept::has_generation(task_generation) {
                                if let Err(e) =
                                    crate::commands::window::hide_pill_widget(app_for_reset.clone())
                                        .await
                                {
                                    log::error!("Failed to hide pill window: {}", e);
                                }
                            }
                            update_recording_state_for(&app_for_reset, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                        });
                    }
                    TranscriptionFailure::Local { message: e, code } => {
                        // Genuine local/cloud failure. If the recording was preserved
                        // (save_recordings on), write a retryable failed row so the user
                        // can re-transcribe from History instead of losing the dictation.
                        let can_retry_from_history =
                            if recording_file.is_some() {
                                match save_failed_transcription_if_current(
                                    &app_for_task,
                                    task_generation,
                                    &failure,
                                    selected_model_name_for_task.clone(),
                                    &mut saved_copy,
                                )
                                .await
                                {
                                    Some(Ok(())) => true,
                                    Some(Err(save_err)) => {
                                        log::error!(
                                            "Failed to save failed transcription: {}",
                                            save_err
                                        );
                                        false
                                    }
                                    None => false,
                                }
                            } else {
                                false
                            };

                        update_recording_state_for(
                            &app_for_task,
                            Some(TakeId::new(task_generation)),
                            RecordingState::Error,
                            Some(e.clone()),
                        );

                        // Log the full internal detail before any feedback so nothing is lost.
                        log::warn!("Local transcription failure: {}", e);

                        // A rejected key's kept card names the key; with nothing kept,
                        // the key blocker is the take's one message.
                        crate::outcome::present(
                            &app_for_task,
                            crate::outcome::Scope::take(task_generation),
                            if *code == Some(TranscriptionErrorCode::Unauthorized)
                                && !crate::recording::kept::has_generation(task_generation)
                            {
                                crate::outcome::Outcome::Refused(crate::outcome::Refusal::CloudKeyRejected)
                            } else {
                                crate::outcome::Outcome::TranscribeFailed(crate::outcome::TranscribeFailed {
                                    retry_from_history: can_retry_from_history,
                                })
                            },
                        );

                        // Transition back to Idle after a delay so we don't get stuck.
                        let app_for_reset = app_for_task.clone();
                        tokio::spawn(async move {
                            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                            if recording_generation_is_stale(task_generation) { return; }
                            log::debug!(
                                "Resetting from Error to Idle state after transcription failure"
                            );
                            if should_hide_pill(&app_for_reset).await && !crate::recording::kept::has_generation(task_generation) {
                                if let Err(e) =
                                    crate::commands::window::hide_pill_widget(app_for_reset.clone())
                                        .await
                                {
                                    log::error!("Failed to hide pill window: {}", e);
                                }
                            }
                            update_recording_state_for(&app_for_reset, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                        });
                    }
                }
            }
        }
            },
        ),
    );

    // The task lives on its take's own record, so a cancel reaches only this take.
    if let Err(retired) = crate::recording::queue::track_task(task_generation, task_handle) {
        // A cancelled or replaced take's task never runs on.
        if crate::recording::take::abandoned(task_generation)
            || app.state::<AppState>().is_take_cancelled(task_generation)
        {
            retired.abort();
        }
    }
    finalizer.settled();

    // Return immediately so front-end promise resolves before timeout
    Ok(String::new())
}

/// Get available audio input devices.
/// Returns empty list if onboarding not completed (to avoid triggering permission prompt).
#[tauri::command]
pub async fn get_audio_devices(app: AppHandle) -> Result<Vec<String>, String> {
    // Check onboarding status - don't enumerate devices until onboarding is complete
    // This prevents early mic permission prompts from CPAL's input_devices() enumeration
    let onboarding_done = {
        use tauri_plugin_store::StoreExt;
        app.store("settings")
            .ok()
            .and_then(|store| store.get("onboarding_completed").and_then(|v| v.as_bool()))
            .unwrap_or(false)
    };

    if !onboarding_done {
        log::debug!("get_audio_devices: onboarding not complete, returning empty list");
        return Ok(Vec::new());
    }

    Ok(AudioRecorder::get_devices())
}

/// Get the current default audio input device.
/// Returns error if onboarding not completed (to avoid triggering permission prompt).
#[tauri::command]
pub async fn get_current_audio_device(app: AppHandle) -> Result<String, String> {
    // Check onboarding status - don't access devices until onboarding is complete
    // This prevents early mic permission prompts from CPAL's default_input_device() access
    let onboarding_done = {
        use tauri_plugin_store::StoreExt;
        app.store("settings")
            .ok()
            .and_then(|store| store.get("onboarding_completed").and_then(|v| v.as_bool()))
            .unwrap_or(false)
    };

    if !onboarding_done {
        log::debug!("get_current_audio_device: onboarding not complete, returning error");
        return Err("Onboarding not completed".to_string());
    }

    let host = cpal::default_host();

    host.default_input_device()
        .and_then(|device| device.name().ok())
        .ok_or_else(|| "No default input device found".to_string())
}

#[tauri::command]
pub async fn cleanup_old_transcriptions(app: AppHandle, days: Option<u32>) -> Result<(), String> {
    if let Some(days) = days {
        let store = app.store("transcriptions").map_err(|e| e.to_string())?;

        let cutoff_date = chrono::Utc::now() - chrono::Duration::days(days as i64);

        // Get all keys
        let keys: Vec<String> = store.keys().into_iter().map(|k| k.to_string()).collect();

        // Remove old entries
        for key in keys {
            if let Ok(date) = chrono::DateTime::parse_from_rfc3339(&key) {
                if date < cutoff_date {
                    store.delete(&key);
                    crate::commands::history_index::note_removed(&app, &key);
                }
            }
        }

        store.save().map_err(|e| e.to_string())?;
    }

    Ok(())
}

/// Save transcription to history without a recording file
#[tauri::command]
pub async fn save_transcription(
    app: AppHandle,
    text: String,
    model: String,
    metadata: Option<serde_json::Value>,
) -> Result<(), String> {
    save_transcription_with_recording(app, text, model, None, metadata).await
}

/// Save transcription to history with optional recording file reference
pub async fn save_transcription_with_recording(
    app: AppHandle,
    text: String,
    model: String,
    recording_file: Option<String>,
    writing_metadata: Option<serde_json::Value>,
) -> Result<(), String> {
    save_transcription_with_recording_internal(
        app,
        text,
        model,
        recording_file,
        writing_metadata,
        None,
        || (),
    )
    .await
    .unwrap_or(Ok(()))
}

/// Records `copy` in History. The copy is disarmed inside the commit itself,
/// so no abort can land between a committed row and its ownership transfer.
pub(crate) async fn save_transcription_with_recording_if_current(
    app: AppHandle,
    generation: u64,
    text: String,
    model: String,
    copy: &mut UnrecordedCopy,
    writing_metadata: Option<serde_json::Value>,
) -> Option<Result<(), String>> {
    let recording_file = copy.filename.clone();
    save_transcription_with_recording_internal(
        app,
        text,
        model,
        recording_file,
        writing_metadata,
        Some(generation),
        || copy.recorded(),
    )
    .await
}

async fn save_transcription_with_recording_internal(
    app: AppHandle,
    text: String,
    model: String,
    recording_file: Option<String>,
    writing_metadata: Option<serde_json::Value>,
    generation: Option<u64>,
    recorded: impl FnOnce(),
) -> Option<Result<(), String>> {
    // De-dup guard: skip saving if the most recent entry matches the same text & model within a short window
    if let Ok(store) = app.store("transcriptions") {
        let latest_key = latest_history_key(&app, &store);

        if let Some(key) = latest_key {
            if let Some(value) = store.get(&key) {
                if is_duplicate_transcription(&key, &value, &text, &model, chrono::Utc::now()) {
                    log::info!("Skipping duplicate transcription save (same text/model within 2s)");
                    return Some(Ok(()));
                }
            }
        }
    }

    // Save transcription to store with current timestamp
    let store = match app.store("transcriptions") {
        Ok(store) => store,
        Err(e) => return Some(Err(format!("Failed to get transcriptions store: {}", e))),
    };

    let timestamp = chrono::Utc::now().to_rfc3339();
    let mut transcription_data = serde_json::json!({
        "text": text.clone(),
        "model": model,
        "timestamp": timestamp.clone()
    });

    // Add recording_file if present
    if let Some(ref file) = recording_file {
        transcription_data["recording_file"] = serde_json::json!(file);
        log::info!("Saving transcription with recording");
    }
    if let Some(metadata) = writing_metadata {
        transcription_data["writing"] = metadata;
    }

    let commit_result = match generation {
        Some(generation) => {
            let app_state = app.state::<AppState>();
            persist_if_current(&app_state, generation, || {
                commit_history_row(&store, &timestamp, transcription_data.clone(), recorded)
                    .map_err(|e| format!("Failed to save transcription: {}", e))
            })
        }
        None => Some(
            commit_history_row(&store, &timestamp, transcription_data.clone(), recorded)
                .map_err(|e| format!("Failed to save transcription: {}", e)),
        ),
    };

    match commit_result {
        None => {
            log::info!(
                "Skipped transcription history save for stale/cancelled generation {}",
                generation.unwrap_or_default()
            );
            None
        }
        Some(Err(e)) => Some(Err(e)),
        Some(Ok(())) => {
            crate::commands::history_index::note_added(&app, &timestamp);
            // Emit the new transcription data to frontend for append-only update
            let _ = emit_to_window(&app, "main", "transcription-added", transcription_data);

            // Refresh tray menu (best-effort, off the take's critical path) so
            // Recent Transcriptions stays updated
            let tray_app = app.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(e) = crate::commands::settings::update_tray_menu(tray_app).await {
                    log::warn!(
                        "Failed to update tray menu after saving transcription: {}",
                        e
                    );
                }
            });

            log::info!("Saved transcription with {} characters", text.len());
            Some(Ok(()))
        }
    }
}

async fn save_failed_transcription_if_current(
    app: &AppHandle,
    generation: u64,
    failure: &TranscriptionFailure,
    model: String,
    copy: &mut UnrecordedCopy,
) -> Option<Result<(), String>> {
    let recording_file = copy.filename.clone()?;
    save_failed_transcription_internal(
        app,
        Some(generation),
        failure,
        model,
        recording_file,
        || copy.recorded(),
    )
    .await
}

/// Write one History row. `recorded` runs only once the row is on disk, in the
/// same synchronous step; a failed save takes the row back out so nothing in
/// memory names a copy that is about to be deleted.
fn commit_history_row<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
    key: &str,
    row: serde_json::Value,
    recorded: impl FnOnce(),
) -> Result<(), tauri_plugin_store::Error> {
    store.set(key, row);
    match store.save() {
        Ok(()) => {
            recorded();
            Ok(())
        }
        Err(e) => {
            store.delete(key);
            Err(e)
        }
    }
}

async fn save_failed_transcription_internal(
    app: &AppHandle,
    generation: Option<u64>,
    failure: &TranscriptionFailure,
    model: String,
    recording_file: String,
    recorded: impl FnOnce(),
) -> Option<Result<(), String>> {
    let store = match app.store("transcriptions") {
        Ok(store) => store,
        Err(e) => return Some(Err(format!("Failed to get transcriptions store: {}", e))),
    };

    let transcription_data = build_failed_transcription_row(failure, &model, &recording_file);
    let timestamp = match transcription_data["timestamp"].as_str() {
        Some(timestamp) => timestamp.to_string(),
        None => {
            return Some(Err(
                "Failed to build failed transcription timestamp".to_string()
            ))
        }
    };

    let commit_result = match generation {
        Some(generation) => {
            let app_state = app.state::<AppState>();
            persist_if_current(&app_state, generation, || {
                commit_history_row(&store, &timestamp, transcription_data.clone(), recorded)
                    .map_err(|e| format!("Failed to save failed transcription: {}", e))
            })
        }
        None => Some(
            commit_history_row(&store, &timestamp, transcription_data.clone(), recorded)
                .map_err(|e| format!("Failed to save failed transcription: {}", e)),
        ),
    };

    match commit_result {
        None => {
            log::info!(
                "Skipped failed-transcription history save for stale/cancelled generation {}",
                generation.unwrap_or_default()
            );
            None
        }
        Some(Err(e)) => Some(Err(e)),
        Some(Ok(())) => {
            crate::commands::history_index::note_added(app, &timestamp);
            // Emit the new transcription data to frontend
            let _ = emit_to_window(app, "main", "transcription-added", transcription_data);

            // Refresh tray menu
            if let Err(e) = crate::commands::settings::update_tray_menu(app.clone()).await {
                log::warn!(
                    "Failed to update tray menu after saving failed transcription: {}",
                    e
                );
            }

            log::info!("Saved failed transcription with recording file");
            Some(Ok(()))
        }
    }
}

/// Newest history key via the managed index (falls back to a full sort when the
/// index is not managed, e.g. in tests).
fn history_page_keys(
    app: &AppHandle,
    store: &tauri_plugin_store::Store<tauri::Wry>,
    limit: usize,
) -> Vec<String> {
    match app.try_state::<crate::commands::history_index::HistoryIndex>() {
        Some(index) => index.page(store.length(), |key| store.has(key), || store.keys(), limit),
        None => page_history_keys(store.keys(), limit),
    }
}

fn latest_history_key(
    app: &AppHandle,
    store: &tauri_plugin_store::Store<tauri::Wry>,
) -> Option<String> {
    history_page_keys(app, store, 1).into_iter().next()
}

#[tauri::command]
pub async fn get_transcription_history(
    app: AppHandle,
    limit: Option<usize>,
) -> Result<Vec<serde_json::Value>, String> {
    let store = app.store("transcriptions").map_err(|e| e.to_string())?;
    let current_session_marker = current_retranscription_session_marker();
    let limit = limit.unwrap_or(50);

    // Store reads and reconciliation run off the async runtime.
    let read_app = app.clone();
    let read_store = store.clone();
    let (entries, pending_updates) = tauri::async_runtime::spawn_blocking(move || {
        let keys = history_page_keys(&read_app, &read_store, limit);

        let mut entries: Vec<serde_json::Value> = Vec::with_capacity(limit.min(keys.len()));
        let mut pending_updates: Vec<(String, serde_json::Value)> = Vec::new();

        // Reconcile only the requested page; stale rows beyond this page are handled lazily.
        for key in keys {
            if let Some(value) = read_store.get(&key) {
                let reconciled =
                    reconcile_transcription_history_entry(value.clone(), &current_session_marker);
                if reconciled != value {
                    pending_updates.push((key, reconciled.clone()));
                }
                entries.push(reconciled);
            }
        }
        (entries, pending_updates)
    })
    .await
    .map_err(|e| format!("History read task failed: {e}"))?;

    if !pending_updates.is_empty() {
        for (key, value) in pending_updates {
            store.set(&key, value);
        }

        store
            .save()
            .map_err(|e| format!("Failed to save reconciled transcription history: {}", e))?;

        if let Err(e) = crate::commands::settings::update_tray_menu(app.clone()).await {
            log::warn!(
                "Failed to update tray menu after reconciling transcription history: {}",
                e
            );
        }
    }

    Ok(entries)
}

/// Get the total count of transcriptions in history
/// This is more efficient than loading all history when only the count is needed
#[tauri::command]
pub async fn get_transcription_count(app: AppHandle) -> Result<usize, String> {
    let store = app.store("transcriptions").map_err(|e| e.to_string())?;
    Ok(store.length())
}

#[tauri::command]
pub async fn transcribe_audio_file(
    app: AppHandle,
    file_path: String,
    model_name: String,
    model_engine: Option<String>,
    job_id: Option<String>,
) -> Result<UploadTranscription, String> {
    let job = super::file_transcription_cancel::FILE_TRANSCRIPTION.begin_for(job_id.as_deref());
    let result = transcribe_audio_file_impl(
        app,
        file_path,
        model_name,
        model_engine,
        true,
        None,
        None,
        None,
        None,
        Some(job.token()),
    )
    .await;
    if job.cancelled_by_user() {
        return Err(FILE_TRANSCRIPTION_CANCELLED.into());
    }
    result
}

pub async fn transcribe_audio_file_for_cli(
    app: AppHandle,
    file_path: String,
    model_name: String,
    model_engine: Option<String>,
    language_override: Option<String>,
    audio_ctx: Option<i32>,
    speed_mode_override: Option<bool>,
) -> Result<UploadTranscription, String> {
    transcribe_audio_file_impl(
        app,
        file_path,
        model_name,
        model_engine,
        false,
        language_override,
        audio_ctx,
        speed_mode_override,
        None,
        None,
    )
    .await
}

fn cloud_provider_supports_diarized_words(provider: crate::cloud_stt::CloudProvider) -> bool {
    matches!(
        provider,
        crate::cloud_stt::CloudProvider::Deepgram | crate::cloud_stt::CloudProvider::Soniox
    )
}

async fn maybe_return_diarized_cloud_upload(
    app: &AppHandle,
    provider: crate::cloud_stt::CloudProvider,
    model_name: &str,
    audio_path: &Path,
    language: &str,
    transcription_job: &TranscriptionJob,
    cancellation: &CancellationToken,
) -> Result<Option<TranscriptionResult>, String> {
    if !cloud_provider_supports_diarized_words(provider) {
        return Ok(None);
    }

    let budget = watchdog_budget_for(audio_path, &TimeoutPolicy::Upload);
    let transcribe = async {
        let transcribe = provider.transcribe_diarized(app, model_name, audio_path, Some(language));
        match budget {
            Some(deadline) => tokio::time::timeout(deadline, transcribe)
                .await
                .map_err(|_| "Transcription timed out".to_string())?,
            None => transcribe.await,
        }
    };
    // Network IO: dropping the request on Cancel is safe.
    let cloud_transcript = tokio::select! {
        biased;
        () = cancellation.cancelled() => return Err(FILE_TRANSCRIPTION_CANCELLED.into()),
        transcript = transcribe => transcript,
    }?;

    let result = if cloud_transcript.words.is_empty() {
        // The diarized request does not carry the translate task, so only a
        // plain transcription may be reused; translation goes to the executor.
        if transcription_job.task != crate::transcription::TranscriptionTask::Transcribe {
            return Ok(None);
        }
        TranscriptionResult::new(transcription_job, cloud_transcript.text)
    } else {
        let text = group_words_into_speaker_text(&cloud_transcript.words);
        let mut result = TranscriptionResult::new(transcription_job, text);
        result.words = Some(cloud_transcript.words);
        result
    };
    Ok(Some(result))
}

async fn process_diarized_upload(
    app: &AppHandle,
    transcription: &TranscriptionResult,
    generation: u64,
    take: Option<TakeId>,
) -> Result<crate::writing::WritingResult, crate::writing::WritingError> {
    let words = transcription
        .words
        .as_deref()
        .expect("diarized upload has words");
    let mut runs = Vec::new();
    let mut start = 0;
    let mut speaker = words[0].speaker_id.as_deref();
    for (index, word) in words.iter().enumerate().skip(1) {
        if let Some(next) = word.speaker_id.as_deref() {
            if Some(next) != speaker {
                runs.push((start, index, speaker));
                start = index;
                speaker = Some(next);
            }
        }
    }
    runs.push((start, words.len(), speaker));
    let mut template = transcription.clone();
    template.raw_text.clear();
    template.words = None;

    let mut combined: Option<crate::writing::WritingResult> = None;
    for (start, end, speaker) in runs {
        let run_words = &words[start..end];
        let tokens: Vec<String> = run_words.iter().map(|word| word.text.clone()).collect();
        let mut run = template.clone();
        run.raw_text = join_tokens(&tokens);
        run.words = Some(run_words.to_vec());
        let mut writing =
            crate::writing::process_diarized_transcription_at(app.clone(), run, generation, take)
                .await?;
        let prefix = speaker
            .map(|speaker| format!("{speaker}: "))
            .unwrap_or_default();
        writing.final_text = format!("{prefix}{}", writing.final_text);
        if let Some(result) = combined.as_mut() {
            result.final_text.push_str("\n\n");
            result.final_text.push_str(&writing.final_text);
            result.applied_operations.extend(writing.applied_operations);
            result.warnings.extend(writing.warnings);
            result.stage_timings.deterministic_ms = result
                .stage_timings
                .deterministic_ms
                .saturating_add(writing.stage_timings.deterministic_ms);
        } else {
            combined = Some(writing);
        }
    }
    let mut result = combined.expect("diarized upload has at least one speaker run");
    result.raw_text = transcription.raw_text.clone();
    Ok(result)
}

/// Turns an audio file into the engine's text with the selected engine: no
/// writing pipeline, Polish, history or delivery.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn transcribe_upload_audio(
    app: &AppHandle,
    file_path: &str,
    model_name: String,
    model_engine: Option<String>,
    language_override: Option<String>,
    audio_ctx: Option<i32>,
    speed_mode_override: Option<bool>,
    retry_generation: Option<u64>,
    diarize: bool,
    file_cancellation: Option<CancellationToken>,
) -> Result<(TranscriptionResult, bool), String> {
    let file_dialog = file_cancellation.is_some();
    let cancellation = match retry_generation {
        Some(generation) => app.state::<AppState>().cancellation_for(generation),
        None => file_cancellation.unwrap_or_default(),
    };
    // Use the provided file path directly
    let audio_path = std::path::Path::new(file_path);

    // Validate file exists
    if !audio_path.exists() {
        return Err(format!("Audio file not found: {}", file_path));
    }

    // Convert to WAV if needed
    let recordings_dir = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("recordings");

    std::fs::create_dir_all(&recordings_dir)
        .map_err(|e| format!("Failed to create recordings directory: {}", e))?;

    // No pre-conversion needed; the normalizer can read most formats directly.
    let wav_path = audio_path.to_path_buf();
    log::info!("[UPLOAD] Input ready");

    // Resolve engine (whisper/parakeet/cloud) for the requested model
    let engine_selection =
        resolve_engine_for_model(app, &model_name, model_engine.as_deref()).await?;
    log::info!(
        "[UPLOAD] Engine resolved to: {}",
        engine_selection.engine_name()
    );

    // Get language and translation settings
    let store = app.store("settings").map_err(|e| e.to_string())?;
    let legacy_speech_language = store
        .get("language")
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_else(|| "en".to_string());
    let legacy_translate_to_english = store
        .get("translate_to_english")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let language = language_override.unwrap_or_else(|| {
        store
            .get("speech_language")
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or(legacy_speech_language)
    });
    let stored_transcription_task = store
        .get("transcription_task")
        .and_then(|v| v.as_str().map(|s| s.to_string()));
    let transcription_task = resolve_transcription_task_for_audio(
        crate::writing::job_pipeline_config(app, retry_generation.map(TakeId::new))?
            .personal_dictation(),
        legacy_translate_to_english,
        stored_transcription_task.as_deref(),
    )?;
    let translate_to_english = task_uses_translate_to_english(&transcription_task);

    let language = super::speech_language::language_for_source(
        app,
        engine_selection.engine_name(),
        engine_selection.model_name(),
        &language,
    );

    log::info!(
        "[LANGUAGE] transcribe_audio_file using language: {}, transcription_task={}, translate: {}",
        language,
        transcription_task,
        translate_to_english
    );

    let transcription_job = build_transcription_job(
        if retry_generation.is_some() {
            TranscriptionSource::DesktopRecording
        } else {
            TranscriptionSource::AudioFile
        },
        engine_selection.engine_name().to_string(),
        engine_selection.model_name().to_string(),
        Some(language.clone()),
        translate_to_english,
    );

    let mut diarized_upload = false;
    let transcription_result = if let ActiveEngineSelection::Remote {
        server_id,
        host,
        port,
        password,
        ..
    } = &engine_selection
    {
        // Normalize to Whisper contract (16k mono s16 WAV) for remote transcription
        log::debug!("[UPLOAD] Normalizing to Whisper WAV for remote transcription...");
        let normalized_file = normalize_upload_audio(&recordings_dir, &wav_path).await?;
        log::info!("[UPLOAD] Normalized WAV ready");

        log::info!("🌐 [Remote Upload] Starting transcription");

        let audio_data = std::fs::read(normalized_file.path())
            .map_err(|e| format!("Failed to read audio file: {}", e))?;

        let audio_size_kb = audio_data.len() as f64 / 1024.0;
        log::info!("🌐 [Remote Upload] Sending {:.1} KB audio", audio_size_kb);

        let server_conn = RemoteServerConnection::new(host.clone(), *port, password.clone());

        let request_context = crate::commands::remote::resolve_remote_request_context(
            app,
            server_id,
            transcription_job.spoken_language.as_deref(),
        )
        .await;

        let (request, timeout_ms) = build_remote_upload_transcription_request(
            normalized_file.path(),
            audio_data,
            Some(&transcription_job),
            request_context,
        );

        let response = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(FILE_TRANSCRIPTION_CANCELLED.into()),
            response = client::transcribe_audio(&server_conn, request, timeout_ms) => response,
        }
        .map_err(|e| {
            log::warn!("🌐 [Remote Upload] Remote transcription FAILED: {}", e);
            e.to_string()
        })?;

        log::info!(
            "🌐 [Remote Upload] Transcription COMPLETED: {} chars received",
            response.text.len()
        );

        build_remote_transcription_result(&transcription_job, response)
    } else {
        let mut _executor_audio_guard: Option<NormalizedTempFile> = None;
        let mut cloud_result = None;
        let (executor_audio_path, format_hint) = match &engine_selection {
            ActiveEngineSelection::Cloud {
                provider,
                model_name,
            } => {
                ensure_cloud_task_supported(
                    *provider,
                    translate_to_english,
                    TranscriptionSource::AudioFile,
                )
                .map_err(upload_error_to_string)?;
                let normalized_file = normalize_upload_audio(&recordings_dir, &wav_path).await?;
                if diarize {
                    cloud_result = maybe_return_diarized_cloud_upload(
                        app,
                        *provider,
                        model_name,
                        normalized_file.path(),
                        &language,
                        &transcription_job,
                        &cancellation,
                    )
                    .await?;
                }
                let path = normalized_file.path().to_path_buf();
                _executor_audio_guard = Some(normalized_file);
                (path, Some(AudioFormatHint::Wav))
            }
            _ => (wav_path.clone(), None),
        };
        if let Some(result) = cloud_result {
            diarized_upload = result.words.is_some();
            result
        } else {
            let engine = ProviderEngine::from_engine_str(engine_selection.engine_name())
                .ok_or_else(|| {
                    format!(
                        "Unknown transcription engine: {}",
                        engine_selection.engine_name()
                    )
                })?;
            let initial_prompt =
                if matches!(engine_selection, ActiveEngineSelection::Whisper { .. }) {
                    compile_whisper_initial_prompt(app, Some(&language))
                } else {
                    None
                };
            let request = TranscriptionRequest {
                source: TranscriptionSource::AudioFile,
                audio: TranscriptionAudio::Path {
                    path: executor_audio_path,
                    format_hint,
                    cleanup: CleanupPolicy::CallerOwns,
                },
                engine: EngineSelection::Explicit {
                    engine,
                    model: engine_selection.model_name().to_string(),
                },
                spoken_language: Some(language.clone()),
                task: transcription_job.task,
                context: RequestContext::default(),
                timeout: TimeoutPolicy::Upload,
                cancellation: cancellation.clone(),
                initial_prompt,
                audio_ctx,
                speed_mode_override,
                queue_wait: if file_dialog {
                    QueueWait::FileDialog
                } else {
                    QueueWait::Counted
                },
            };
            transcribe_with_app(app, request)
                .await
                .map_err(upload_error_to_string)?
        }
    };

    log::info!(
        "[UPLOAD] Completed transcription, {} characters",
        transcription_result.raw_text.len()
    );
    Ok((transcription_result, diarized_upload))
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn transcribe_audio_file_impl(
    app: AppHandle,
    file_path: String,
    model_name: String,
    model_engine: Option<String>,
    validate_requirements: bool,
    language_override: Option<String>,
    audio_ctx: Option<i32>,
    speed_mode_override: Option<bool>,
    retry_generation: Option<u64>,
    file_cancellation: Option<CancellationToken>,
) -> Result<UploadTranscription, String> {
    // History retries may use the original saved WAV without an executor copy.
    // Register before the first await; RAII releases on completion/error/cancel.
    let _source_lease = crate::recording::kept::protect_path(Path::new(&file_path));
    let upload_generation = retry_generation.unwrap_or_else(current_recording_generation);
    log::info!("[UPLOAD] transcribe_audio_file started");
    if validate_requirements {
        validate_recording_requirements(&app).await?;
    }

    let (transcription_result, diarized_upload) = transcribe_upload_audio(
        &app,
        &file_path,
        model_name,
        model_engine,
        language_override,
        audio_ctx,
        speed_mode_override,
        retry_generation,
        retry_generation.is_none(),
        file_cancellation.clone(),
    )
    .await?;
    // Cancelled while the engine finished: stop before Polish can start a paid request.
    if file_cancellation.as_ref().is_some_and(|token| {
        token.cause() == Some(crate::transcription::request::CancelCause::UserDiscard)
    }) {
        return Err(FILE_TRANSCRIPTION_CANCELLED.into());
    }
    if let Some(generation) = retry_generation {
        if delivery_aborted(
            app.state::<AppState>().is_take_cancelled(generation),
            generation,
        ) {
            return Err("Retry discarded".into());
        }
    }
    // Only a kept retry is a take; a plain upload never reads a take's pinned app.
    let upload_take = retry_generation.map(TakeId::new);
    let writing = super::file_transcription_cancel::writing_until_cancelled(
        file_cancellation.as_ref(),
        async {
            if diarized_upload {
                process_diarized_upload(&app, &transcription_result, upload_generation, upload_take)
                    .await
            } else {
                crate::writing::process_upload_transcription_at(
                    app.clone(),
                    transcription_result.clone(),
                    upload_generation,
                    upload_take,
                )
                .await
            }
        },
    )
    .await
    .map_err(|_| FILE_TRANSCRIPTION_CANCELLED.to_string())?;
    let writing_result = match writing {
        Ok(result) => result,
        Err(crate::writing::WritingError::TranslationFailed {
            target_language, ..
        }) if retry_generation.is_some() => {
            crate::outcome::present(
                &app,
                crate::outcome::Scope::take(upload_generation),
                crate::outcome::Outcome::Note(Note::TranslateFailed),
            );
            return Ok(UploadTranscription {
                text: transcription_result.raw_text.clone(),
                words: None,
                metadata: Some(build_translation_failed_history_metadata(&target_language)),
            });
        }
        Err(error) => return Err(error.user_message()),
    };
    if let Some(error) = writing_result.ai_error.as_ref() {
        log::warn!(
            "AI polish failed with {}; returning deterministic upload text",
            ai_failure_category(error)
        );
        crate::outcome::present(
            &app,
            crate::outcome::Scope::take(upload_generation),
            crate::outcome::Outcome::Note(Note::PolishSkipped {
                reason: island::polish_reason(error),
            }),
        );
        notify_ai_polish_failure(&app, error);
        // Upload history is persisted by the frontend after this command returns non-blank text.
    }
    if retry_generation.is_some()
        && writing_result.ai_error.is_none()
        && polish_was_guarded(&writing_result)
    {
        crate::outcome::present(
            &app,
            crate::outcome::Scope::take(upload_generation),
            crate::outcome::Outcome::Note(Note::PolishSkipped {
                reason: PolishReason::Guard,
            }),
        );
    }
    let metadata = Some(build_writing_history_metadata(
        &transcription_result,
        Some(&writing_result),
    ));
    Ok(UploadTranscription {
        text: writing_result.final_text,
        words: if diarized_upload {
            transcription_result.words
        } else {
            None
        },
        metadata,
    })
}

#[tauri::command]
pub async fn diarize_audio_file(
    app: AppHandle,
    file_path: String,
    job_id: Option<String>,
) -> Result<Vec<UploadDiarizationSegment>, String> {
    // Cancellable from the dialog like the transcription before it, from
    // before its first wait.
    let job = super::file_transcription_cancel::FILE_TRANSCRIPTION.begin_for(job_id.as_deref());
    validate_recording_requirements(&app).await?;
    if job.cancelled_by_user() {
        return Err(FILE_TRANSCRIPTION_CANCELLED.into());
    }

    let audio_path = std::path::PathBuf::from(&file_path);
    if !audio_path.exists() {
        return Err(format!("Audio file not found: {}", file_path));
    }
    let parakeet_manager = app.state::<ParakeetManager>();
    let diarized = parakeet_manager
        .diarize(&app, audio_path, job.token().as_arc())
        .await;
    if job.cancelled_by_user() {
        return Err(FILE_TRANSCRIPTION_CANCELLED.into());
    }
    match diarized.map_err(|err| format!("Parakeet diarization failed: {}", err))? {
        ParakeetResponse::Diarization { segments } => Ok(segments
            .into_iter()
            .map(|segment| UploadDiarizationSegment {
                speaker_id: segment.speaker_id,
                start_ms: seconds_to_duration_ms(Some(segment.start)).unwrap_or_default(),
                end_ms: seconds_to_duration_ms(Some(segment.end)).unwrap_or_default(),
            })
            .collect()),
        other => Err(format!(
            "Unexpected Parakeet diarization response: {:?}",
            other
        )),
    }
}

#[tauri::command]
pub async fn cancel_recording<R: RecordingRuntime>(app: AppHandle<R>) -> Result<(), String> {
    cancel_cleanup::cancel(app).await
}

#[tauri::command]
pub async fn delete_transcription_entry(app: AppHandle, timestamp: String) -> Result<(), String> {
    let store = app
        .store("transcriptions")
        .map_err(|e| format!("Failed to get transcriptions store: {}", e))?;

    // Delete the entry
    store.delete(&timestamp);
    crate::commands::history_index::note_removed(&app, &timestamp);

    // Save the store
    store
        .save()
        .map_err(|e| format!("Failed to save store after deletion: {}", e))?;

    // Emit event to update UI
    let _ = emit_to_window(&app, "main", "history-updated", ());

    // Refresh tray menu to reflect removal
    if let Err(e) = crate::commands::settings::update_tray_menu(app.clone()).await {
        log::warn!("Failed to update tray menu after deletion: {}", e);
    }

    log::info!("Deleted transcription entry: {}", timestamp);
    Ok(())
}

#[tauri::command]
pub async fn clear_all_transcriptions(app: AppHandle) -> Result<(), String> {
    log::info!("[Clear All] Clearing all transcriptions");

    let store = app
        .store("transcriptions")
        .map_err(|e| format!("Failed to get transcriptions store: {}", e))?;

    // Get all keys and delete them
    let keys: Vec<String> = store.keys().into_iter().map(|k| k.to_string()).collect();
    let count = keys.len();

    for key in keys {
        store.delete(&key);
    }
    crate::commands::history_index::note_reset(&app);

    // Save the store
    store
        .save()
        .map_err(|e| format!("Failed to save store after clearing: {}", e))?;

    // Emit event to update UI
    let _ = emit_to_window(&app, "main", "history-updated", ());

    // Refresh tray menu after clearing
    if let Err(e) = crate::commands::settings::update_tray_menu(app.clone()).await {
        log::warn!("Failed to update tray menu after clearing history: {}", e);
    }

    log::info!("Cleared all transcription entries: {} items", count);
    Ok(())
}

#[derive(serde::Serialize)]
pub struct RecordingStateResponse {
    state: String,
    error: Option<String>,
    generation: u64,
}

#[tauri::command]
pub fn get_current_recording_state(app: AppHandle) -> RecordingStateResponse {
    let app_state = app.state::<AppState>();
    let current_state = app_state.get_current_state();

    RecordingStateResponse {
        state: match current_state {
            RecordingState::Idle => "idle",
            RecordingState::Starting => "starting",
            RecordingState::Recording => "recording",
            RecordingState::Stopping => "stopping",
            RecordingState::Transcribing => "transcribing",
            RecordingState::Error => "error",
        }
        .to_string(),
        error: None,
        generation: current_recording_generation(),
    }
}

/// Validate that a recording filename is safe (no path traversal)
fn validate_recording_filename(filename: &str) -> Result<(), String> {
    use std::path::Component;
    let path = std::path::Path::new(filename);

    // Reject empty filenames
    if filename.is_empty() {
        return Err("Empty filename".to_string());
    }

    // Reject absolute paths
    if path.is_absolute() {
        return Err("Absolute paths are not allowed".to_string());
    }

    // Reject any non-Normal components (../, ./, prefix, root)
    for component in path.components() {
        match component {
            Component::Normal(_) => {}
            other => {
                return Err(format!("Invalid path component: {:?}", other));
            }
        }
    }

    Ok(())
}

/// Check if a recording file exists in the recordings directory
#[tauri::command]
pub async fn check_recording_exists(app: AppHandle, filename: String) -> Result<bool, String> {
    validate_recording_filename(&filename)?;
    let recordings_dir = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("recordings");
    Ok(recordings_dir.join(&filename).exists())
}

/// Get the full path to a recording file for playback
#[tauri::command]
pub async fn get_recording_path(app: AppHandle, filename: String) -> Result<String, String> {
    validate_recording_filename(&filename)?;
    let recordings_dir = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("recordings");
    let file_path = recordings_dir.join(&filename);
    if !file_path.exists() {
        return Err(format!("Recording file not found: {}", filename));
    }
    Ok(file_path.to_string_lossy().to_string())
}

/// Save a re-transcription to history, linking to the original recording
#[tauri::command]
pub async fn save_retranscription(
    app: AppHandle,
    text: String,
    model: String,
    recording_file: String,
    source_recording_id: String,
    status: Option<TranscriptionStatus>,
) -> Result<String, String> {
    // Save transcription to store with current timestamp
    let store = app
        .store("transcriptions")
        .map_err(|e| format!("Failed to get transcriptions store: {}", e))?;

    let timestamp = chrono::Utc::now().to_rfc3339();
    let mut transcription_data = serde_json::json!({
        "text": text.clone(),
        "model": model,
        "timestamp": timestamp.clone(),
        "recording_file": recording_file.clone(),
        "source_recording_id": source_recording_id.clone(),
        "is_retranscription": true,
    });

    let effective_status = transcription_data
        .as_object_mut()
        .ok_or_else(|| "Failed to build retranscription payload".to_string())
        .map(|map| apply_retranscription_status(map, status))?;

    store.set(&timestamp, transcription_data.clone());
    crate::commands::history_index::note_added(&app, &timestamp);

    store
        .save()
        .map_err(|e| format!("Failed to save retranscription: {}", e))?;

    // Emit the new transcription data to frontend for append-only update
    let _ = emit_to_window(&app, "main", "transcription-added", transcription_data);

    // Refresh tray menu (best-effort) so Recent Transcriptions stays updated
    if let Err(e) = crate::commands::settings::update_tray_menu(app.clone()).await {
        log::warn!(
            "Failed to update tray menu after saving retranscription: {}",
            e
        );
    }

    log::info!(
        "Saved retranscription with {} characters (source: {}, status: {})",
        text.len(),
        source_recording_id,
        effective_status.as_str()
    );
    Ok(timestamp)
}

/// Update an existing transcription entry in place (for re-transcription)
#[tauri::command]
pub async fn update_transcription(
    app: AppHandle,
    timestamp: String,
    text: String,
    model: String,
    status: Option<TranscriptionStatus>,
) -> Result<(), String> {
    let store = app
        .store("transcriptions")
        .map_err(|e| format!("Failed to get transcriptions store: {}", e))?;

    // Get the existing entry
    let existing = store
        .get(&timestamp)
        .ok_or_else(|| format!("Transcription not found: {}", timestamp))?;

    // Preserve original fields, update text, model, and status.
    let mut updated = existing.clone();
    let effective_status = updated
        .as_object_mut()
        .ok_or_else(|| "Transcription entry is not an object".to_string())
        .map(|map| {
            map.insert("text".to_string(), serde_json::Value::String(text.clone()));
            map.insert(
                "model".to_string(),
                serde_json::Value::String(model.clone()),
            );
            let effective_status = apply_retranscription_status(map, status);
            sync_retranscription_failure_metadata(map, effective_status, &text);
            effective_status
        })?;

    store.set(&timestamp, updated.clone());

    store
        .save()
        .map_err(|e| format!("Failed to save updated transcription: {}", e))?;

    // Emit update event to frontend
    let _ = emit_to_window(
        &app,
        "main",
        "transcription-updated",
        serde_json::json!({
            "timestamp": timestamp,
            "text": text,
            "model": model,
            "status": transcription_status_value(effective_status)
        }),
    );

    // Refresh tray menu (best-effort)
    if let Err(e) = crate::commands::settings::update_tray_menu(app.clone()).await {
        log::warn!(
            "Failed to update tray menu after updating transcription: {}",
            e
        );
    }

    log::info!(
        "Updated transcription {} with {} characters",
        timestamp,
        text.len()
    );
    Ok(())
}

/// Open the file explorer with the specified file selected
#[tauri::command]
pub async fn show_in_folder(path: String) -> Result<(), String> {
    let path = std::path::Path::new(&path);

    if !path.exists() {
        return Err(format!("File not found: {}", path.display()));
    }

    #[cfg(target_os = "windows")]
    {
        // Use explorer.exe /select to open folder with file selected
        std::process::Command::new("explorer.exe")
            .args(["/select,", &path.to_string_lossy()])
            .spawn()
            .map_err(|e| format!("Failed to open explorer: {}", e))?;
    }

    #[cfg(target_os = "macos")]
    {
        // Use open -R to reveal file in Finder
        std::process::Command::new("open")
            .args(["-R", &path.to_string_lossy()])
            .spawn()
            .map_err(|e| format!("Failed to open Finder: {}", e))?;
    }

    #[cfg(target_os = "linux")]
    {
        // Try xdg-open on the parent directory
        if let Some(parent) = path.parent() {
            std::process::Command::new("xdg-open")
                .arg(parent)
                .spawn()
                .map_err(|e| format!("Failed to open file manager: {}", e))?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod diarization_tests {
    use super::{group_words_into_speaker_text, TranscriptionWord};

    fn word(text: &str, speaker: Option<&str>) -> TranscriptionWord {
        TranscriptionWord {
            text: text.to_string(),
            start_ms: None,
            end_ms: None,
            speaker_id: speaker.map(str::to_string),
            confidence: None,
        }
    }

    #[test]
    fn two_speakers_produces_two_paragraphs() {
        let words = vec![
            word("Hello", Some("Speaker 0")),
            word("world.", Some("Speaker 0")),
            word("Thanks.", Some("Speaker 1")),
        ];
        let result = group_words_into_speaker_text(&words);
        assert_eq!(result, "Speaker 0: Hello world.\n\nSpeaker 1: Thanks.");
    }

    #[test]
    fn single_speaker_produces_one_block() {
        let words = vec![
            word("Hello", Some("Speaker 0")),
            word("world.", Some("Speaker 0")),
        ];
        let result = group_words_into_speaker_text(&words);
        assert_eq!(result, "Speaker 0: Hello world.");
    }

    #[test]
    fn no_speaker_produces_single_block_without_prefix() {
        let words = vec![word("Hello", None), word("world.", None)];
        let result = group_words_into_speaker_text(&words);
        assert_eq!(result, "Hello world.");
    }

    #[test]
    fn empty_input_returns_empty_string() {
        assert_eq!(group_words_into_speaker_text(&[]), "");
    }

    #[test]
    fn words_without_speaker_continue_current_run() {
        let words = vec![
            word("Hello", Some("Speaker 0")),
            word("there", None), // no speaker → continue Speaker 0 run
            word("Goodbye.", Some("Speaker 1")),
        ];
        let result = group_words_into_speaker_text(&words);
        assert_eq!(result, "Speaker 0: Hello there\n\nSpeaker 1: Goodbye.");
    }

    #[test]
    fn three_speaker_switches() {
        let words = vec![
            word("A", Some("Speaker 0")),
            word("B", Some("Speaker 1")),
            word("C", Some("Speaker 0")),
        ];
        let result = group_words_into_speaker_text(&words);
        assert_eq!(result, "Speaker 0: A\n\nSpeaker 1: B\n\nSpeaker 0: C");
    }

    // Soniox tokens carry their own leading whitespace and punctuation.
    #[test]
    fn soniox_style_pre_spaced_tokens_no_double_space() {
        // Soniox emits tokens like "How", " are", " you", "?"
        let words = vec![
            word("How", Some("Speaker 0")),
            word(" are", Some("Speaker 0")),
            word(" you", Some("Speaker 0")),
            word("?", Some("Speaker 0")),
        ];
        let result = group_words_into_speaker_text(&words);
        assert_eq!(result, "Speaker 0: How are you?");
    }

    #[test]
    fn soniox_style_two_speakers_pre_spaced() {
        let words = vec![
            word("Hello", Some("Speaker 0")),
            word(" there", Some("Speaker 0")),
            word(".", Some("Speaker 0")),
            word("How", Some("Speaker 1")),
            word(" are", Some("Speaker 1")),
            word(" you", Some("Speaker 1")),
            word("?", Some("Speaker 1")),
        ];
        let result = group_words_into_speaker_text(&words);
        assert_eq!(result, "Speaker 0: Hello there.\n\nSpeaker 1: How are you?");
    }
}

#[cfg(test)]
mod failure_class_tests {
    use super::*;

    #[test]
    fn typed_failure_class_is_independent_of_display_text_and_detail() {
        use crate::transcription::error::TranscriptionError;
        for (code, class) in [
            (TranscriptionErrorCode::Unauthorized, "auth"),
            (TranscriptionErrorCode::TransportFailed, "transport"),
            (
                TranscriptionErrorCode::StorageLimitExceeded,
                "cloud_storage_limit",
            ),
            (
                TranscriptionErrorCode::ModelUnavailable,
                "model_unavailable",
            ),
            (
                TranscriptionErrorCode::EngineUnavailable,
                "model_unavailable",
            ),
            (TranscriptionErrorCode::Timeout, "timeout"),
            (TranscriptionErrorCode::EngineFailed, "engine_failed"),
        ] {
            let error = TranscriptionError::new(
                code,
                TranscriptionSource::DesktopRecording,
                "Display copy changed",
            )
            .with_detail("network model authentication timed out");
            let failure = desktop_failure_from_transcription_error(error);
            assert_eq!(transcription_failure_class(&failure), class);
        }
    }

    #[test]
    fn typed_failure_keeps_desktop_cancellation_and_history_messages() {
        use crate::transcription::error::TranscriptionError;
        for (code, message, retryable) in [
            (
                TranscriptionErrorCode::Cancelled,
                "Transcription cancelled",
                false,
            ),
            (
                TranscriptionErrorCode::Timeout,
                "Transcription timed out",
                true,
            ),
            (
                TranscriptionErrorCode::Unauthorized,
                "Display copy: provider detail",
                true,
            ),
        ] {
            let failure = desktop_failure_from_transcription_error(
                TranscriptionError::new(
                    code,
                    TranscriptionSource::DesktopRecording,
                    "Display copy",
                )
                .with_detail("provider detail"),
            );
            assert_eq!(failure.message(), message);
            assert_eq!(failure.is_retryable_failure(), retryable);
            assert_eq!(failure.error_kind(), "local");
        }
    }

    #[test]
    fn legacy_failures_keep_string_classification() {
        assert_eq!(
            transcription_failure_class(&TranscriptionFailure::local(
                "Transcription timed out".into()
            )),
            "timeout"
        );
        assert_eq!(
            transcription_failure_class(&TranscriptionFailure::local("network error".into())),
            "transport"
        );
    }
}

#[cfg(test)]
#[path = "../recording/audio_recovery_tests.rs"]
mod island_recovery_tests;
