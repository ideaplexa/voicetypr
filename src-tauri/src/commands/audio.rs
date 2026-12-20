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
    dictation_engine_from_id, dictation_engine_kind_from_id, dictation_transport,
    DictationCompletionGuard,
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

#[path = "audio_cloud_ws.rs"]
mod cloud_ws;
#[path = "audio_router_v2.rs"]
mod router_v2;
pub(crate) use cloud_ws::discard_cloud_final;
use cloud_ws::take_cloud_ws_final;
#[cfg(test)]
use cloud_ws::{soniox_stream_sink_eligible, CLOUD_WS_FINAL};

#[path = "audio_preview.rs"]
mod preview;
use preview::{
    build_parakeet_stream_sink_factory, build_whisper_stream_sink_factory, emit_stream_event,
};
#[cfg(test)]
use preview::{parakeet_preview_sink_eligible, parakeet_stream_engine_for_model};
#[path = "audio_config.rs"]
mod config;
#[path = "audio_history.rs"]
mod history;
#[path = "audio_lifecycle.rs"]
mod lifecycle;
#[path = "audio_outcomes.rs"]
mod outcomes;
#[path = "audio_stop_exec.rs"]
mod stop_exec;

pub use config::*;
pub use history::*;
pub use lifecycle::should_hide_pill;
pub use outcomes::compile_remote_request_context;

pub(in crate::commands) use config::validate_recording_requirements;
pub(crate) use config::{recording_license_state, RecordingLicenseState};
pub(crate) use history::{
    commit_history_row, page_history_keys, save_transcription_with_recording_if_current,
    should_save_recording_audio,
};
#[allow(unused_imports)]
pub(crate) use history::{is_duplicate_transcription, reconcile_transcription_history_entry};
pub(crate) use lifecycle::{
    begin_recording_generation, claim_transcription,
    clear_in_flight_transcription_audio_for_generation, current_recording_generation, current_take,
    delivery_aborted, finalize_in_flight_audio, focus_settle_after_hide, persist_if_current,
    recording_generation_is_stale, set_in_flight_transcription_audio, stopped_take_is_current,
    take_in_flight_transcription_audio, StopInFlightGuard, UnrecordedCopy,
};
#[allow(unused_imports)]
pub(crate) use lifecycle::{begin_take, delete_persisted_recording};
pub(crate) use outcomes::{
    build_failed_transcription_row, build_transcription_job,
    build_translation_failed_history_metadata, compile_whisper_initial_prompt,
    desktop_failure_from_transcription_error, is_non_speech_transcript, TranscriptionFailure,
};

use history::{maybe_save_recording_if_current, save_failed_transcription_if_current};
use lifecycle::{
    emit_recording_too_short_feedback, revoke_saved_recording, stop_should_reset_to_idle,
    transcription_task_in_flight, DecodeJourneyGuard, DeliveryJourneyGuard,
};
#[cfg(test)]
use outcomes::ai_failure_notice;
use outcomes::{
    ai_failure_category, build_writing_history_metadata, classify_polish_outcome,
    emit_enhancing_failed, engine_kind_label, engine_model_label, is_ai_auth_error,
    notify_ai_polish_failure, plan_desktop_writing_success, record_insertion_timing,
    resolve_transcription_task_for_audio, transcription_failure_class,
    transcription_failure_message,
};
use stop_exec::stop_take_with_action;

use lan::build_remote_transcription_result;

#[path = "audio_lan.rs"]
mod lan;
#[path = "audio_stop.rs"]
mod stop;
pub(crate) use stop::{build_desktop_transcription_request, prepare_local_audio};

#[cfg(test)]
#[path = "audio_tests.rs"]
mod tests;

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
    Box::pin(stop_take_with_action(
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
    ))
    .await
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StopAction {
    Normal,
    Send,
    Silence,
}

#[path = "audio_upload.rs"]
mod upload;
pub use upload::*;

#[tauri::command]
pub async fn cancel_recording<R: RecordingRuntime>(app: AppHandle<R>) -> Result<(), String> {
    cancel_cleanup::cancel(app).await
}

#[cfg(test)]
#[path = "../recording/audio_recovery_tests.rs"]
mod island_recovery_tests;
