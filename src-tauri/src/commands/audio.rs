use crate::recording::island::{
    self, capture_recovery_for_failure, plan_translation_failure, polish_was_guarded,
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
use crate::audio::stream_tap::{StreamTapFinal, StreamTapSink, StreamTapSinkFactory};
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
use crate::parakeet::messages::{ParakeetStreamConfig, ParakeetStreamEngine};
use crate::parakeet::sidecar::ParakeetStreamHandle;
use crate::parakeet::ParakeetManager;
use crate::provider_capabilities::ProviderEngine;
use crate::recording::finalizer::TakeFinalizer;
use crate::recording::take::TakeId;
use crate::remote::client::{
    self, RemoteClientError, RemoteServerConnection, TranscriptionSource as RemoteTimeoutSource,
};
use crate::remote::settings::RemoteSettings;
use crate::state::app_state::update_recording_state_for;
use crate::transcription::error::TranscriptionErrorCode;
use crate::transcription::executor::transcribe_with_app;
use crate::transcription::request::{
    EngineSelection, QueueWait, RequestContext, TimeoutPolicy, TranscriptionAudio,
    TranscriptionRequest,
};
use crate::transcription::stream::{
    StreamSessionGate, TranscriptionStreamEvent, TRANSCRIPTION_STREAM_EVENT,
};
use crate::transcription::{TranscriptionJob, TranscriptionResult, TranscriptionSource};
use crate::utils::logger::*;
#[cfg(debug_assertions)]
use crate::utils::system_monitor;
use crate::whisper::manager::WhisperManager;
use crate::{emit_to_window, update_recording_state, AppState, RecordingState};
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

#[path = "audio_cloud_ws.rs"]
mod cloud_ws;
pub(crate) use cloud_ws::discard_cloud_final;
use cloud_ws::take_cloud_ws_final;
#[cfg(test)]
use cloud_ws::{soniox_stream_sink_eligible, CLOUD_WS_FINAL};

struct ParakeetPreviewStreamSink {
    app: AppHandle,
    handle: Arc<ParakeetStreamHandle>,
    session_id: u64,
    revision: Arc<AtomicU64>,
    gate: Arc<Mutex<StreamSessionGate>>,
    failed: bool,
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
            if !std::mem::replace(&mut self.failed, true) {
                crate::commands::dictation_telemetry::preview_stream_failed(self.session_id);
            }
        }
    }

    // Preview only: the batch decode is authoritative and the island ignores
    // stream events once recording has ended, so the stop does not wait for the
    // preview final. The final still completes (a cancel would kill the sidecar),
    // overlapping normalize; the batch decode queues behind it for the sidecar.
    fn finalize(&mut self, dropped_frames: u64) -> Option<StreamTapFinal> {
        let handle = self.handle.clone();
        Some(StreamTapFinal::Parakeet(tauri::async_runtime::spawn(
            async move { handle.finalize_report(dropped_frames).await },
        )))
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
    if crate::recording::headless::preview_event(&event) {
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
                .open_stream_for_take(
                    crate::parakeet::manager::ParakeetStreamRequest {
                        app: app_for_stream.clone(),
                        model_name: &model_name_for_stream,
                        language: if stream_engine.accepts_language_hint() {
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
                    Some(recording_generation),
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
                        if !recording_generation_is_stale(recording_generation) {
                            emit_stream_event(&callback_app, &callback_gate, event);
                        }
                    },
                )
                .await
        });

        match opened {
            Ok(handle) if recording_generation_is_stale(recording_generation) => {
                tauri::async_runtime::spawn(async move {
                    let _ = handle.finalize().await;
                });
                None
            }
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
                    handle: Arc::new(handle),
                    session_id: recording_generation,
                    revision,
                    gate,
                    failed: false,
                }) as Box<dyn StreamTapSink>)
            }
            Err(error) => {
                crate::commands::dictation_telemetry::preview_stream_failed(recording_generation);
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

    // Preview only, as for Parakeet: the stop never waits for a preview decode in
    // flight. Cancelling aborts it at its next graph boundary, which frees the GPU
    // for the batch decode sooner.
    fn finalize(&mut self, _dropped_frames: u64) -> Option<StreamTapFinal> {
        self.handle.cancel();
        None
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

/// The stop's last check, before transcription, that no newer take began.
/// A half-done Esc stays armed: the take is still discardable while it transcribes.
pub(crate) fn stopped_take_is_current(app_state: &AppState, generation: u64) -> bool {
    app_state
        .pending_start
        .with_current(generation, || ())
        .is_some()
}

/// True when `captured` belongs to a recording generation that is no longer
/// current — i.e. a newer recording started while this result was in flight.
pub(crate) fn recording_generation_is_stale(captured: u64) -> bool {
    start_continuation_is_stale(captured, current_recording_generation())
}

fn start_continuation_is_stale(captured: u64, current: u64) -> bool {
    captured != current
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
    history: Option<crate::commands::text::HistoryLease>,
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
            history: None,
        }
    }

    /// History committed a row that names this copy; it is no longer ours.
    /// Call with no await between the commit and this.
    pub(crate) fn recorded(&mut self) {
        self.filename = None;
        self.history = None;
    }

    fn revoke_unlinked_post(&mut self) -> bool {
        if self
            .history
            .as_ref()
            .is_some_and(|lease| lease.get().is_some())
        {
            *self = Self::none();
            true
        } else {
            false
        }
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

/// Focus settles after the pill hides; a take that hid nothing waits for nothing.
fn focus_settle_after_hide(hidden: bool) -> Option<Duration> {
    hidden.then_some(Duration::from_millis(20))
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

/// The failure's own message, for local classification only. Never sent.
fn transcription_failure_message(failure: &TranscriptionFailure) -> &str {
    match failure {
        TranscriptionFailure::Local { message, .. } => message,
        TranscriptionFailure::Remote(_) => "",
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

/// Map the executor's typed [`crate::transcription::error::TranscriptionError`] back onto the desktop's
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

use lan::build_remote_transcription_result;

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

#[path = "audio_lan.rs"]
mod lan;
#[path = "audio_stop.rs"]
mod stop;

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
#[path = "audio_tests.rs"]
mod tests;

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

/// A headless take writes no History row, unless it persists (a fault row in a
/// test profile), where a simulated full disk fails the write.
fn headless_history(generation: u64) -> Option<Option<Result<(), String>>> {
    if !crate::recording::headless::is(generation) {
        return None;
    }
    if !crate::recording::headless::persists(generation) {
        return Some(None);
    }
    crate::recording::headless::faults(generation)
        .history_write
        .then(|| {
            crate::recording::headless::stage(generation, "history_write_errors", 1);
            Some(Err(crate::audio::capture_file::disk_full().to_string()))
        })
}

async fn maybe_save_recording_if_current(
    app: &AppHandle,
    generation: u64,
    audio_path: &Path,
) -> Option<String> {
    if crate::recording::headless::is(generation)
        && !crate::recording::headless::persists(generation)
    {
        return None;
    }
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
pub async fn invalidate_recording_config_cache<R: Runtime>(app: &AppHandle<R>) {
    super::ai_lifecycle::invalidate();
    let app_state = app.state::<AppState>();
    let mut cache = app_state.recording_config_cache.write().await;
    app_state
        .config_revision
        .fetch_add(1, AtomicOrdering::Release);
    *cache = None;
    log::debug!("Recording config cache invalidated due to settings change");
}

/// Helper function to get cached recording config or load from store
pub async fn get_recording_config<R: Runtime>(
    app: &AppHandle<R>,
) -> Result<RecordingConfig, String> {
    let app_state = app.state::<AppState>();

    // Try to get from cache first
    let revision = app_state.config_revision.load(AtomicOrdering::Acquire);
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
        if revision != app_state.config_revision.load(AtomicOrdering::Acquire) {
            return Ok(config);
        }
        *cache = Some(config.clone());
        log::debug!("Recording config cached successfully");
    }

    Ok(config)
}

// Global audio recorder state
pub struct RecorderState(pub Mutex<AudioRecorder>);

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

#[path = "audio_silence.rs"]
mod silence;

fn spawn_silence_event_listener(
    app: AppHandle,
    silence_event_rx: std::sync::mpsc::Receiver<SilenceDetectorEvent>,
    generation: u64,
) {
    std::thread::spawn(move || {
        let mut active_silence_notice: Option<crate::outcome::NoticeKind> = None;
        let headless = crate::recording::headless::is(generation);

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
                    if !headless {
                        island::withdraw_live_mic_silent(&app, generation);
                    }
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
                    if !headless {
                        active_silence_notice = Some(crate::outcome::NoticeKind::LongSilence);
                    }
                }
                event @ (SilenceDetectorEvent::TimeoutWithSpeech
                | SilenceDetectorEvent::TimeoutNoSpeech) => {
                    clear_active_silence_notice(&app, &mut active_silence_notice);
                    if let Some(action) = silence_timeout_disposition(event) {
                        tauri::async_runtime::spawn(silence::handle_timeout(
                            app.clone(),
                            generation,
                            action,
                        ));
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
#[path = "audio_route.rs"]
pub(crate) mod route;
pub(crate) use cancel_cleanup::cancel_file_take;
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
    let start_permit = (
        crate::recording::secure_input::StartPermit::capture(&app),
        route::TakeRoute::capture(&app),
    );
    let started = start_recording_with_permit(app, state, source, start_permit).await;
    started.map_err(String::from)
}

pub(crate) async fn start_recording_with_permit<R: RecordingRuntime>(
    app: AppHandle<R>,
    _state: State<'_, RecorderState>,
    source: Option<crate::recording::start_source::StartSource>,
    (start_permit, route): (
        crate::recording::secure_input::StartPermit,
        route::TakeRoute,
    ),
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
    if matches!(route, route::TakeRoute::Busy) {
        drop(request);
        return Err(crate::outcome::fail_now(
            &app,
            crate::outcome::Outcome::StartFailed(crate::outcome::StartFailure::Other),
            "The dictation source is busy",
        ));
    }
    if matches!(route, route::TakeRoute::Unconfirmed) {
        drop(request);
        let message = "Could not read network settings. Choose a dictation source again in Models";
        return Err(crate::outcome::fail_now(
            &app,
            crate::outcome::Outcome::Refused(crate::outcome::Refusal::SelectedModel(message)),
            message,
        ));
    }
    let command = if source == crate::recording::start_source::StartSource::CommandHotkey {
        match request
            .validate(crate::command_mode::prepare(&app, start_permit))
            .await
        {
            Some(Ok(command)) => Some(command),
            Some(Err(reason)) => {
                crate::command_mode::note(&app, reason);
                return Ok(false);
            }
            None => return Ok(false),
        }
    } else {
        None
    };
    let validation_start = Instant::now();
    log::debug!(
        "⏱️ [REC TIMING] starting validation (+{}ms)",
        recording_start.elapsed().as_millis()
    );
    let Some(validation) = request
        .validate(async {
            if matches!(route, route::TakeRoute::Remote { peer: None, .. }) {
                return Err(crate::outcome::fail_now(
                    &app,
                    crate::outcome::Outcome::Refused(crate::outcome::Refusal::NoSource {
                        remote_unavailable: true,
                        cloud_key_missing: false,
                    }),
                    "Selected remote unavailable. Reconnect or choose another source.",
                ));
            }
            if route != route::TakeRoute::read(&app).await {
                return Err(crate::outcome::fail_now(
                    &app,
                    crate::outcome::Outcome::StartFailed(crate::outcome::StartFailure::Other),
                    route::SOURCE_CHANGED,
                ));
            }
            R::validate(&app).await?;
            start_cleanup::validate_capture_disk_space(&app, source)?;
            if route != route::TakeRoute::read(&app).await {
                return Err(crate::outcome::fail_now(
                    &app,
                    crate::outcome::Outcome::StartFailed(crate::outcome::StartFailure::Other),
                    route::SOURCE_CHANGED,
                ));
            }
            Ok(route)
        })
        .await
    else {
        return Ok(false);
    };
    let route = match validation {
        Ok(route) => {
            log::debug!(
                "⚡ PERF: RECORDING_VALIDATION took {}ms validation_passed",
                validation_start.elapsed().as_millis()
            );
            route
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
    };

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

    let Some((recording_generation, capture_interrupt)) =
        request.publish_with_command(&app, command)?
    else {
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
    let mut config = match get_recording_config(&app).await {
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
    crate::recording::headless::apply(recording_generation, &mut config);
    let headless = crate::recording::headless::is(recording_generation);
    if route.direct() && !route.admits(&app, &config.current_engine) {
        return start_cleanup::fail_start(
            &app,
            None,
            recording_generation,
            route::SOURCE_CHANGED.into(),
            false,
        );
    }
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
    let should_show_pill =
        config.show_pill_widget && config.pill_indicator_mode != "never" && !headless;
    let early_pill = should_show_pill.then(|| EarlyPillShow::spawn(&app, recording_generation));
    if let Some(native_app) = R::native(&app) {
        if !headless && !crate::recording::queue::is_command(recording_generation) {
            crate::context_capture::begin(native_app, recording_generation);
        }
        start_prefetch::spawn(
            native_app,
            &config,
            &route,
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
    crate::commands::dictation_telemetry::sample_take_resources(
        recording_generation,
        audio_path.parent().map(std::path::Path::to_path_buf),
    );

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

    let route = route.confirm(route::TakeRoute::read(&app).await);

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
            route,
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
    if !headless {
        spawn_island_context(&app, source, recording_generation);
    }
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
                ) && !headless
                {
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
            if let Some(audio_level_rx) = audio_level_rx_to_spawn.filter(|_| !headless) {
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
            if !headless
                && recording_started_cue_eligible(
                    pending_stop_consumed,
                    app_state.get_current_state(),
                    recording_generation_is_stale(recording_generation),
                )
            {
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
    stop_take_with_action(
        app,
        state,
        post_roll,
        stop_requested,
        expected_generation,
        state_before_queue,
        task_generation,
        if send {
            StopAction::Send
        } else {
            StopAction::Normal
        },
    )
    .await
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StopAction {
    Normal,
    Send,
    Silence,
}

#[allow(clippy::too_many_arguments)]
async fn stop_take_with_action(
    app: AppHandle,
    state: State<'_, RecorderState>,
    post_roll: Duration,
    stop_requested: Instant,
    expected_generation: Option<u64>,
    state_before_queue: RecordingState,
    task_generation: u64,
    action: StopAction,
) -> Result<String, String> {
    let send = action == StopAction::Send;
    let stop_start = Instant::now();
    let app_state = app.state::<AppState>();
    let silence_guard = if action == StopAction::Silence {
        let Some(guard) = silence::claim(&app_state, task_generation, false) else {
            return Ok(String::new());
        };
        Some(guard)
    } else {
        None
    };
    if crate::recording::secure_input::system_stop_must_yield(
        expected_generation,
        task_generation,
        state_before_queue,
    ) {
        return Ok(String::new());
    }
    app_state.note_stop_intent(task_generation, state_before_queue);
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
    let Some(stop_guard) = silence_guard.or_else(|| {
        StopInFlightGuard::try_acquire(app_state.stop_in_flight.clone(), task_generation)
    }) else {
        log::debug!("stop_recording: a stop is already in flight; ignoring duplicate call");
        return Ok(String::new());
    };
    let entry_state = app_state.get_current_state();
    if expected_generation.is_some_and(|expected| expected != task_generation) {
        return Ok(String::new());
    }
    if action == StopAction::Silence
        && (!silence_event_runs_in_state(entry_state)
            || recording_generation_is_stale(task_generation)
            || app_state.is_take_cancelled(task_generation))
    {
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
    let silence_stopped;
    let mut mic_dropped = false;
    let mut disk_full = false;
    let mut incomplete = false;
    let mut stop_unfinalized = false;
    let mut writer_pending = false;
    let mut stop_integrity_failure = false;
    let mut stop_os_error = None;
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

        let stopped = recorder.stop_recording_with_post_roll(
            crate::recording::secure_input::post_roll(&app_state, task_generation, post_roll),
        );
        silence_stopped = action == StopAction::Silence && stopped.is_ok();
        let stop_message = match stopped {
            Ok(msg) => msg,
            Err(e) => {
                writer_pending = crate::recording::storage::writer_may_be_running(&e);
                mic_dropped = e.starts_with("Audio device error:");
                disk_full = crate::audio::recorder::stop_error_is_disk_full(&e);
                incomplete = crate::audio::recorder::stop_error_is_incomplete(&e);
                stop_os_error = crate::commands::dictation_telemetry::OsError::in_message(&e);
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
        crate::audio::tail_shadow::released(task_generation, stop_start);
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
    crate::recording::headless::capture(task_generation, stop_requested, capture_metrics);

    app_state.pending_start.with_current(task_generation, || {
        MEDIA_CONTROLLER.resume_if_we_paused();
    });
    let capture_files = app_state.capture_files.take(task_generation);
    let route = app_state.capture_route.take(task_generation);
    if let Some(files) = &capture_files {
        files.writer_stopped(writer_pending);
        if !writer_pending && crate::recording::headless::is(task_generation) {
            crate::recording::headless::file_audio(task_generation, &files.audio_path());
        }
    }
    let mut dictation_telemetry =
        DictationCompletionGuard::new(&app, stop_requested, capture_metrics, task_generation).await;

    crate::trigger::engine_host::rebuild_engine_bindings_for_generation(&app, task_generation);
    if !stopped_take_is_current(&app_state, task_generation) {
        finalizer.settled();
        return Ok(String::new());
    }

    let command_take = crate::recording::queue::is_command(task_generation);
    let stopped = crate::recording::kept::judge_stopped_capture(
        capture_files
            .as_ref()
            .map(|files| files.audio_path())
            .as_deref(),
        incomplete,
        disk_full,
        stop_unfinalized,
        writer_pending,
        delivery_aborted(
            app_state.is_take_cancelled(task_generation),
            task_generation,
        ),
    );
    if command_take
        && (stop_integrity_failure || stopped.ends_before_delivery() || stopped.keep.is_some())
    {
        discard_cloud_final(task_generation);
        app_state.current_recording_path.take(task_generation);
        crate::command_mode::note(&app, crate::command_mode::Reason::Failed);
        start_cleanup::update_state(&app, task_generation, RecordingState::Idle, None);
        finalizer.settled();
        return Ok(String::new());
    }
    if disk_full {
        let free = app
            .path()
            .app_data_dir()
            .ok()
            .and_then(|dir| crate::recording::storage::free_bytes_for_capture(&dir));
        crate::recording::storage::report_disk_full("mid_take", free, Some(task_generation));
    }
    let ticket =
        match crate::recording::kept::stop_before_delivery(&app, task_generation, ticket, &stopped)
        {
            Ok(ticket) => ticket,
            Err(()) => {
                if !delivery_aborted(
                    app_state.is_take_cancelled(task_generation),
                    task_generation,
                ) {
                    dictation_telemetry.recorder_failed(stop_integrity_failure, stop_os_error);
                }
                start_cleanup::update_state(&app, task_generation, RecordingState::Idle, None);
                finalizer.settled();
                return Ok(String::new());
            }
        };

    // Kept for an explicit retry, never transcribed and delivered here.
    if stop_integrity_failure || stopped.keep.is_some() {
        dictation_telemetry.recorder_failed(stop_integrity_failure, stop_os_error);
        let path = app_state.current_recording_path.take(task_generation);
        if let Some(path) = path {
            if delivery_aborted(
                app_state.is_take_cancelled(task_generation),
                task_generation,
            ) {
                let _ = std::fs::remove_file(path);
            } else {
                let kind = stopped.keep.unwrap_or(RecoveryKind::Integrity);
                keep_in_order(
                    &app,
                    task_generation,
                    ticket,
                    &path,
                    kind,
                    dictation_telemetry,
                )
                .await;
            }
        }
        start_cleanup::update_state(&app, task_generation, RecordingState::Idle, None);
        finalizer.settled();
        return Ok(String::new());
    }

    dictation_telemetry.stop_os_error(stop_os_error);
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

    if silence_stopped && app_state.get_current_state() == RecordingState::Stopping {
        silence::notice(
            &app,
            task_generation,
            crate::outcome::TakeEnded::SilenceStopped,
        );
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
            dictation_telemetry.no_text(
                crate::product_analytics::DictationOutcome::Empty,
                crate::commands::dictation_telemetry::FailureReason::NoAudio,
            );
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
            dictation_telemetry.no_text(
                crate::product_analytics::DictationOutcome::Empty,
                crate::commands::dictation_telemetry::FailureReason::NoAudio,
            );

            let kind = if mic_dropped {
                RecoveryKind::MicDroppedEmpty
            } else {
                RecoveryKind::NoSpeech
            };
            keep_in_order(
                &app,
                task_generation,
                ticket,
                &audio_path,
                kind,
                dictation_telemetry,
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
            dictation_telemetry.no_text(
                crate::product_analytics::DictationOutcome::NoSpeech,
                crate::commands::dictation_telemetry::FailureReason::NoSpeechGate,
            );
            speech_evidence_attempt.set_outcome(SpeechEvidenceOutcome::SkippedNoSpeech);
            log::info!(
                "Skipping speech engine: capture below calibrated no-speech floor (no sustained speech, negligible energy)"
            );
            let kind = RecoveryKind::NoSpeech;
            keep_in_order(
                &app,
                task_generation,
                ticket,
                &audio_path,
                kind,
                dictation_telemetry,
            )
            .await;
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
        dictation_telemetry.no_text(
            crate::product_analytics::DictationOutcome::Empty,
            crate::commands::dictation_telemetry::FailureReason::SilentInput,
        );
        log::info!("Skipping speech engine: capture contained only exact digital zero samples");
        let kind = if mic_dropped {
            RecoveryKind::MicDroppedEmpty
        } else {
            RecoveryKind::NoSpeech
        };
        keep_silent_in_order(
            &app,
            task_generation,
            ticket,
            &audio_path,
            kind,
            dictation_telemetry,
        )
        .await;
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
    let mut config = match get_recording_config(&app).await {
        Ok(mut config) => {
            crate::recording::headless::apply(task_generation, &mut config);
            config
        }
        Err(_) => {
            dictation_telemetry
                .fail(crate::commands::dictation_telemetry::FailureReason::ConfigUnavailable);
            let kind = RecoveryKind::Integrity;
            keep_in_order(
                &app,
                task_generation,
                ticket,
                &audio_path,
                kind,
                dictation_telemetry,
            )
            .await;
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
    if let Some(route) = &route {
        route.restore_direct(&app, &mut config);
    }
    if dictation_telemetry.facts.engine != crate::product_analytics::EngineKind::Remote {
        dictation_telemetry.facts.engine = dictation_engine_from_id(&config.current_engine);
        dictation_telemetry.facts.model = config.current_model.clone();
        if dictation_telemetry.facts.engine == crate::product_analytics::EngineKind::Cloud {
            dictation_telemetry.facts.transport =
                crate::product_analytics::DictationTransport::Rest;
        }
    }

    let remote_settings = app.state::<AsyncMutex<RemoteSettings>>();
    let (active_remote, same_peer_failure) = {
        let settings = remote_settings.lock().await;
        let failure = crate::recording::kept::same_peer_failure(route.as_ref(), &settings);
        (
            route
                .ok_or(())
                .and_then(|route| route.destination(&settings)),
            failure,
        )
    };

    let engine_selection = if !matches!(active_remote, Ok(None)) {
        dictation_telemetry.facts.engine = crate::product_analytics::EngineKind::Remote;
        dictation_telemetry.facts.model.clear();
        dictation_telemetry.facts.transport = crate::product_analytics::DictationTransport::Remote;
        if let Ok(Some(remote_conn)) = active_remote {
            log::info!("🌐 Using remote server for transcription");
            ActiveEngineSelection::Remote {
                server_id: remote_conn.id.clone(),
                server_name: remote_conn.display_name(),
                host: remote_conn.host,
                port: remote_conn.port,
                password: remote_conn.password,
            }
        } else {
            dictation_telemetry
                .fail(crate::commands::dictation_telemetry::FailureReason::RemoteOffline);
            finalizer.settled();
            return crate::recording::kept::refuse_unavailable_destination(
                &app,
                &audio_path,
                task_generation,
                ticket,
                same_peer_failure,
                dictation_telemetry,
            )
            .await;
        }
    } else {
        match stop::select_direct_engine(&app, &config, task_generation).await {
            Ok(engine) => engine,
            Err(missing) => {
                dictation_telemetry.fail(missing.reason);
                finalizer.settled();
                return refuse_missing_engine(
                    &app,
                    &audio_path,
                    task_generation,
                    &missing.title,
                    &missing.message,
                    ticket,
                    dictation_telemetry,
                )
                .await;
            }
        }
    };
    let engine_route = engine_selection.route();
    crate::recording::headless::engine(
        task_generation,
        engine_selection.engine_name(),
        engine_selection.model_name(),
    );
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
    let (audio_path, whisper_pcm) = match &engine_selection {
        ActiveEngineSelection::Cloud { provider, .. } => {
            log::info!(
                "[RECORD] {} selected — skipping normalization",
                provider.display_name()
            );
            (audio_path, None)
        }
        ActiveEngineSelection::Remote { .. } => {
            log::info!("[RECORD] Remote server selected — skipping normalization");
            (audio_path, None)
        }
        _ => {
            let normalization_started = std::time::Instant::now();
            let whisper = matches!(engine_selection, ActiveEngineSelection::Whisper { .. });
            let prepared = match stop::prepare_local_audio(&audio_path, whisper).await {
                Ok(prepared) => prepared,
                Err(out_path) => {
                    speech_evidence_attempt.set_outcome(SpeechEvidenceOutcome::PreparationFailure);
                    dictation_telemetry.stage_since(
                        crate::commands::dictation_telemetry::Stage::Prepare,
                        normalization_started,
                    );
                    dictation_telemetry
                        .fail(crate::commands::dictation_telemetry::FailureReason::PrepareFailed);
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
                    keep_in_order(
                        &app,
                        task_generation,
                        ticket,
                        &audio_path,
                        kind,
                        dictation_telemetry,
                    )
                    .await;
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
            };
            let normalized_path = prepared.path;
            log::info!(
                "transcription_stage_timing stage=audio_preparation duration_ms={}",
                normalization_started.elapsed().as_millis()
            );
            speech_evidence_attempt.set_prepared(prepared.metrics);
            dictation_telemetry.stage_since(
                crate::commands::dictation_telemetry::Stage::Prepare,
                normalization_started,
            );
            crate::audio::tail_shadow::prepared(task_generation, normalization_started.elapsed());
            crate::recording::headless::since(task_generation, "prepare_ms", normalization_started);

            crate::recording::storage::remove_after_preparing(task_generation, &audio_path);

            if let Some(label) = stop::too_short(&normalized_path).filter(|_| !mic_dropped) {
                dictation_telemetry.no_text(
                    crate::product_analytics::DictationOutcome::Empty,
                    crate::commands::dictation_telemetry::FailureReason::TooShort,
                );
                speech_evidence_attempt.set_outcome(SpeechEvidenceOutcome::RecordingTooShort);
                let completion = dictation_telemetry.awaiting_recovery();
                settle_in_order(
                    &app,
                    task_generation,
                    ticket,
                    &normalized_path,
                    move |app, path| async move {
                        let _completion = completion;
                        emit_recording_too_short_feedback(&app, label, task_generation);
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

            (normalized_path, prepared.pcm)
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

    let transcription_job =
        match stop::desktop_job(&app, &engine_selection, &config, task_generation) {
            Ok(job) => job,
            Err(error) => {
                dictation_telemetry
                    .fail(crate::commands::dictation_telemetry::FailureReason::ConfigUnavailable);
                finalizer.complete_after_recovery(dictation_telemetry);
                return Err(error);
            }
        };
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
    let selected_model_name_for_task = engine_selection_for_task.failed_history_model().to_string();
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
        if !recording_generation_is_stale(task_generation)
            && !crate::recording::headless::is(task_generation)
        {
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
        let queued = Instant::now();
        if !crate::recording::queue::wait_to_transcribe(&app_for_task, task_generation).await {
            finalize_in_flight_audio(task_generation, &audio_path_clone);
            return;
        }
        crate::recording::headless::since(task_generation, "queue_ms", queued);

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

        let decode_journey =
            DecodeJourneyGuard::new(engine_selection_for_task.analytics_kind(), task_generation);
        let decode_started = Instant::now();
        crate::recording::headless::injected_stall(task_generation).await;

        let transcription_result = stop::recognize(
            &app_for_task,
            &engine_selection_for_task,
            &transcription_job,
            &audio_path_clone,
            whisper_pcm,
            task_generation,
            &mut dictation_telemetry,
        ).await;
        let transcription_result = if crate::recording::headless::faults(task_generation).engine_fail {
            Err(TranscriptionFailure::local("Simulated engine failure".into()))
        } else {
            transcription_result
        };
        stop::finish_decode(
            decode_journey,
            &engine_selection_for_task,
            &transcription_result,
            decode_started,
            task_generation,
            &mut dictation_telemetry,
        );
        dictation_telemetry.stage_since(crate::commands::dictation_telemetry::Stage::Engine, decode_started);
        crate::audio::tail_shadow::decoded(task_generation, decode_started);
        crate::recording::headless::since(task_generation, "inference_ms", decode_started);

        speech_evidence_attempt.set_outcome(if transcription_result.is_ok() {
            SpeechEvidenceOutcome::EngineSuccess
        } else {
            SpeechEvidenceOutcome::EngineFailure
        });
        let Some(voice_utterance) = crate::command_mode::dictation_only(command_take, || {
            match &transcription_result {
                Ok(transcription) => super::voice_commands::classify(&app_for_task, transcription),
                Err(_) => crate::writing::Utterance::Dictation,
            }
        }) else {
            finalize_in_flight_audio(task_generation, &audio_path_clone);
            let instruction = transcription_result.as_ref().ok().map(|r| r.raw_text.as_str());
            dictation_telemetry.command_result = Some(
                crate::command_mode::finish(&app_for_task, task_generation, instruction).await
            );
            return;
        };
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
        let recovery = match &transcription_result {
            Ok(result) if is_non_speech_transcript(&result.raw_text) => Some(RecoveryKind::NoSpeech.into()),
            Err(failure) => capture_recovery_for_failure(failure, &engine_selection_for_task),
            _ => None,
        };
        if let Some(recovery) = recovery.filter(|_| !delivery_aborted(app_state.is_take_cancelled(task_generation), task_generation)) {
            match (recovery.kind, &engine_selection_for_task) {
                (
                    RecoveryKind::EngineTimedOut | RecoveryKind::EngineFailed,
                    ActiveEngineSelection::Whisper { .. } | ActiveEngineSelection::Parakeet { .. },
                ) => {
                    crate::recording::kept::handoff_failed_engine(
                        &app_for_task,
                        task_generation,
                        &audio_path_clone,
                        recovery.kind,
                        engine_selection_for_task.engine_name(),
                        engine_selection_for_task.model_name(),
                    )
                    .await
                }
                _ => crate::recording::kept::handoff(&app_for_task, task_generation, &audio_path_clone, recovery).await,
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
                    dictation_telemetry.no_text(
                        if transcription.raw_text.trim().is_empty() { crate::product_analytics::DictationOutcome::Empty } else { crate::product_analytics::DictationOutcome::NoSpeech },
                        crate::commands::dictation_telemetry::FailureReason::NoSpeechEngine,
                    );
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
                        if !crate::recording::headless::is(task_generation) && should_hide_pill(&app_for_hide).await && !crate::recording::kept::has_generation(task_generation) {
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
                        dictation_telemetry.command(result.is_ok());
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
                let should_emit_enhancing = polish_runs
                    && !recording_generation_is_stale(task_generation)
                    && !crate::recording::headless::is(task_generation);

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
                                crate::recording::queue::desktop_dictation(task_generation),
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

                                    if is_ai_auth_error(error)
                                        && !crate::recording::headless::is(task_generation)
                                    {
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
                                dictation_telemetry.writing(&writing_result.stage_timings);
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
                    crate::recording::headless::since(task_generation, "formatting_ms", formatting_started);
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
                    dictation_telemetry.landing_permitted();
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
                    let mut pill_hidden = false;
                    if held.is_none()
                        && !crate::recording::headless::is(task_generation)
                        && should_hide_pill(&app_for_process).await
                        && !(should_deliver && crate::commands::pill_feedback::keep_visible_for_terminal(&app_for_process))
                    {
                        if let Some(window_manager) = app_state.get_window_manager() {
                            match window_manager.hide_pill_window().await {
                                Ok(hidden) => pill_hidden = hidden,
                                Err(e) => log::error!("Failed to hide pill window: {}", e),
                            }
                        } else {
                            log::error!("WindowManager not initialized");
                        }
                    }
                    if let Some(settle) = focus_settle_after_hide(pill_hidden) {
                        tokio::time::sleep(settle).await;
                    }

                    if !should_deliver {
                        dictation_telemetry.fail(crate::commands::dictation_telemetry::FailureReason::NotDelivered);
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

                    if transcript_ready_cue_eligible(writing_succeeded, should_deliver)
                        && !crate::recording::headless::is(task_generation)
                    {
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

                    let polished = writing_metadata.as_ref().is_some_and(|m| m.get("original_text").is_some());
                    saved_copy.history = (cfg!(target_os = "windows") && auto_paste).then(Default::default);
                    dictation_telemetry.delivery_started();
                    let delivery = crate::recording::delivery::deliver_dictation(&app_for_process, task_generation, &final_text, polished, held, auto_paste, saved_copy.history.clone(), &mut dictation_telemetry).await;
                    use crate::product_analytics::DictationPaste;
                    use crate::recording::delivery::Delivery;
                    dictation_telemetry.facts.delivery_outcome = delivery.analytics_outcome();
                    let (delivered, paste, timing) = match delivery {
                        Delivery::Discarded => {
                            dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Cancelled;
                            if let Some(ref saved) = recording_file_for_task {
                                revoke_saved_recording(&app_for_process, saved).await;
                            }
                            update_recording_state_for(&app_for_process, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                            return;
                        }
                        Delivery::Held => (true, DictationPaste::Skipped, None),
                        Delivery::Written { ms } => (true, DictationPaste::Skipped, Some(("direct_write", ms))),
                        Delivery::Pasted { posted, ms } => (true, if posted { DictationPaste::Succeeded } else { DictationPaste::Failed }, Some(("auto_paste", ms))),
                        Delivery::NoPermission { ms } | Delivery::PasteFailed { ms } | Delivery::PasteUncertain { ms } => (false, DictationPaste::Failed, Some(("auto_paste", ms))),
                        Delivery::Copied { ms } => (true, DictationPaste::Skipped, Some(("clipboard", ms))),
                        Delivery::CopyFailed { ms } => (false, DictationPaste::Skipped, Some(("clipboard", ms))),
                        Delivery::Returned => (true, DictationPaste::Skipped, None),
                    };
                    crate::recording::headless::since(task_generation, "stop_to_text_ms", stop_requested);
                    if delivered {
                        delivery_journey.mark_succeeded();
                        dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Delivered;
                    } else {
                        delivery_journey.mark_failed();
                        dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Failed;
                        crate::telemetry::capture_error("paste_failed", crate::telemetry::ErrorContext { generation: Some(task_generation), ..Default::default() });
                    }
                    dictation_telemetry.facts.paste = paste;
                    if let Some((method, insertion_ms)) = timing {
                        log::info!("transcription_stage_timing stage=insertion method={method} duration_ms={insertion_ms}");
                        record_insertion_timing(&mut writing_metadata, insertion_ms);
                    }

                    // Recheck (Race 3) IMMEDIATELY before history save: a cancel
                    // arriving during text insertion must not persist a history
                    // row (or reference a recording) for the cancelled/stale
                    // dictation. Revoke any saved audio too.
                    if !delivery.history_eligible(&app_state, task_generation) {
                        if delivery == crate::recording::delivery::Delivery::Held {
                            crate::recording::queue::recovery::dismiss_hidden(task_generation);
                        }
                        let revoked = saved_copy.revoke_unlinked_post();
                        log::info!(
                            "Delivery discarded before history save (cancelled/stale gen={})",
                            task_generation
                        );
                        if let Some(saved) = recording_file_for_task.as_ref().filter(|_| !revoked) {
                            revoke_saved_recording(&app_for_process, saved).await;
                        }
                        update_recording_state_for(&app_for_process, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                        return;
                    }

                    super::ai_lifecycle::delivered_if_successful(&app_for_process, task_generation, delivery_journey.succeeded);
                    // 5. Save to history inside the take, before Idle, so the next
                    // take cannot make a delivered dictation's save stale.
                    let saved = save_transcription_with_recording_if_current(
                        app_for_process.clone(),
                        (task_generation, delivery),
                        final_text.clone(),
                        model_for_process.clone(),
                        &mut saved_copy,
                        writing_metadata.clone(),
                    )
                    .await;
                    if let Some(saved) = &saved {
                        dictation_telemetry.history_saved(saved.is_ok());
                        crate::recording::delivery::present_failure(&app_for_process, task_generation, delivery, saved.is_ok());
                    }
                    match saved {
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
                        None => {
                            if delivery == crate::recording::delivery::Delivery::Held {
                                crate::recording::queue::recovery::dismiss_hidden(task_generation);
                            }
                            log::info!(
                                "Skipped history save for stale/cancelled generation {}",
                                task_generation
                            );
                        }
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
                        if !crate::recording::headless::is(task_generation) && should_hide_pill(&app_for_task).await {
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
                            if !crate::recording::headless::is(task_generation) && should_hide_pill(&app_for_reset).await && !crate::recording::kept::has_generation(task_generation) {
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
                            if !crate::recording::headless::is(task_generation) && should_hide_pill(&app_for_reset).await && !crate::recording::kept::has_generation(task_generation) {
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
                            if !crate::recording::headless::is(task_generation) && should_hide_pill(&app_for_reset).await && !crate::recording::kept::has_generation(task_generation) {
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
    take: (u64, crate::recording::delivery::Delivery),
    text: String,
    model: String,
    copy: &mut UnrecordedCopy,
    writing_metadata: Option<serde_json::Value>,
) -> Option<Result<(), String>> {
    if let Some(skipped) = headless_history(take.0) {
        return skipped;
    }
    let recording_file = copy.filename.clone();
    let result = save_transcription_with_recording_internal(
        app,
        text,
        model,
        recording_file,
        writing_metadata,
        Some(take),
        || copy.recorded(),
    )
    .await;
    copy.revoke_unlinked_post();
    result
}

async fn save_transcription_with_recording_internal(
    app: AppHandle,
    text: String,
    model: String,
    recording_file: Option<String>,
    writing_metadata: Option<serde_json::Value>,
    take: Option<(u64, crate::recording::delivery::Delivery)>,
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

    let commit_result = take
        .is_none_or(|(generation, delivery)| {
            delivery.history_eligible(&app.state::<AppState>(), generation)
        })
        .then(|| {
            commit_history_row(&store, &timestamp, transcription_data.clone(), recorded)
                .map_err(|e| format!("Failed to save transcription: {}", e))
        });

    match commit_result {
        None => {
            log::info!(
                "Skipped transcription history save for stale/cancelled generation {}",
                take.map_or(0, |(generation, _)| generation)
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
    if let Some(skipped) = headless_history(generation) {
        return skipped;
    }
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
pub(crate) fn commit_history_row<R: tauri::Runtime>(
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

#[path = "audio_upload.rs"]
mod upload;
pub use upload::*;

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
