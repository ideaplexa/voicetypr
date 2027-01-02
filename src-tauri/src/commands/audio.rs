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
    normalize_final_text_language, normalize_transcription_task, resolve_pill_indicator_mode,
    task_uses_translate_to_english, Settings, TRANSCRIPTION_TASK_TRANSCRIBE,
};
use crate::license::LicenseState;
use crate::media::MediaPauseController;
use crate::parakeet::messages::{ParakeetStreamConfig, ParakeetStreamEngine};
use crate::parakeet::sidecar::ParakeetStreamHandle;
use crate::parakeet::ParakeetManager;
use crate::provider_capabilities::ProviderEngine;
use crate::recognition::audio_routing::AudioRoutingPlan;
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
pub(crate) use cloud_ws::discard_cloud_final;
use cloud_ws::take_cloud_ws_final;
#[cfg(test)]
use cloud_ws::{soniox_stream_sink_eligible, CLOUD_WS_FINAL};

#[path = "audio_preview.rs"]
mod preview;
use preview::{
    build_parakeet_stream_sink_factory, build_whisper_stream_sink_factory, emit_stream_event,
    emit_stream_event_with_display, parakeet_preview_runs, tinyasr as tinyasr_preview,
};
#[cfg(test)]
use preview::{
    parakeet_preview_sink_eligible, parakeet_stream_engine_for_install,
    parakeet_stream_engine_for_model,
};
#[path = "audio_plan.rs"]
mod audio_plan;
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
    build_success_transcription_row, commit_history_row, page_history_keys,
    save_transcription_with_recording_if_current, should_save_recording_audio,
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

#[cfg(test)]
use history::save_store_blocking;
use history::{maybe_save_recording_if_current, save_failed_transcription_if_current};
#[cfg(test)]
use lifecycle::focus_settle_after_hide_for;
use lifecycle::{
    emit_recording_too_short_feedback, revoke_saved_recording, stop_should_reset_to_idle,
    transcription_task_in_flight, DecodeJourneyGuard, DeliveryJourneyGuard,
};
use outcomes::{
    ai_auth_error_message, ai_failure_category, build_writing_history_metadata,
    classify_polish_outcome, emit_enhancing_failed, engine_kind_label, engine_model_label,
    is_ai_auth_error, notify_ai_polish_failure, plan_desktop_writing_success,
    record_insertion_timing, resolve_transcription_task_for_audio, transcription_failure_class,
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
#[path = "audio_history_tests.rs"]
mod history_tests;
#[cfg(test)]
#[path = "audio_hotpath_tests.rs"]
mod hotpath_tests;
#[cfg(test)]
#[path = "audio_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "audio_tests_pre_edit.rs"]
mod audio_tests_pre_edit;

#[path = "audio_start_command.rs"]
mod start_command;
#[path = "audio_stop_command.rs"]
mod stop_command;
pub use start_command::start_recording;
pub(crate) use start_command::start_recording_with_permit;
pub use stop_command::stop_recording;
pub(crate) use stop_command::{stop_recording_to_send, stop_recording_with_mode, stop_take};
use stop_command::{stop_recording_with_mode_at, StopAction};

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
