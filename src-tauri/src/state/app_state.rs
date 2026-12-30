use crate::recording::take::TakeId;
use crate::transcription::request::CancellationToken;
use crate::writing::ContextHint;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tauri::{Emitter, Manager};

use crate::state::unified_state::UnifiedRecordingState;
use crate::window_manager::WindowManager;

/// Recording state enum matching frontend
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, Default)]
pub enum RecordingState {
    #[default]
    Idle,
    Starting,
    Recording,
    Stopping,
    Transcribing,
    Error,
}

pub use super::recording_mode::RecordingMode;

/// Queued event for the pill window
#[derive(Debug, Clone)]
pub struct QueuedPillEvent {
    pub event: String,
    pub payload: serde_json::Value,
}

/// Application state - managed by Tauri (runtime state only)
pub struct AppState {
    pub recording_state: UnifiedRecordingState,
    pub(crate) pending_start: crate::recording::pending_start::StartRequests,
    pub(crate) update_handoff: Arc<crate::commands::updater::Handoff>,
    pub(crate) current_recording_path: super::capture_slot::CaptureSlot<PathBuf>,
    pub(crate) capture_files:
        super::capture_slot::CaptureSlot<crate::recording::storage::CaptureFiles>,
    pub(crate) capture_route:
        super::capture_slot::CaptureSlot<crate::commands::audio::route::TakeRoute>,
    /// Who owns the takes this state starts, in the dictation queue.
    pub(crate) take_owner: u64,
    /// How many takes may be unfinished before a start is refused.
    pub(crate) take_limit: usize,
    pub recording_mode: Arc<Mutex<RecordingMode>>,
    pub(crate) hybrid: Mutex<Option<crate::recording::hotkeys::HybridPress>>,
    pub pointer_recording: AtomicBool,
    pub ptt_key_held: Arc<AtomicBool>,
    pub toggle_key_held: Arc<AtomicBool>,
    pub active_custom_hold_bindings: Arc<Mutex<HashSet<String>>>,
    /// The take a held key started, while that hold lasts.
    pub(crate) hold_take: Mutex<Option<u64>>,
    /// Bumped whenever holds end without their key-up, so a press admitted
    /// before that can't go on to start a take nothing will release.
    pub(crate) hold_epoch: std::sync::atomic::AtomicU64,
    pub active_custom_pressed_bindings: Arc<Mutex<HashSet<String>>>,
    pub trigger_engine: Arc<keytrigger::TriggerEngine>,
    /// The lease of a hotkey field holding every shortcut while it captures keys.
    pub capture_hold: crate::trigger::capture_hold::CaptureHold,
    pub engine_bindings: Arc<Mutex<Vec<crate::trigger::EngineBinding>>>,
    take_cancellation: Mutex<(u64, CancellationToken)>,
    pub stop_in_flight: Arc<std::sync::atomic::AtomicU64>,
    stop_intent: std::sync::atomic::AtomicU64,
    /// A stop queued during Starting: the take it targets and when it was pressed.
    pub pending_stop_requested: Arc<Mutex<Option<(u64, Instant)>>>,
    pub(crate) capture_interrupts: crate::recording::secure_input::CaptureInterrupts,
    pub esc_pressed_once: Arc<AtomicBool>,
    /// The take a first Esc armed; only a press aimed at the same take discards it.
    pub esc_armed_take: Arc<std::sync::atomic::AtomicU64>,
    pub esc_timeout_handle: Arc<Mutex<Option<tauri::async_runtime::JoinHandle<()>>>>,
    pub window_manager: Arc<Mutex<Option<WindowManager>>>,
    pub(crate) config_revision: std::sync::atomic::AtomicU64,
    pub recording_config_cache:
        Arc<tokio::sync::RwLock<Option<crate::commands::audio::RecordingConfig>>>,
    pub(crate) writing_settings_revision: std::sync::atomic::AtomicU64,
    pub(crate) writing_settings_cache: Mutex<Option<Arc<crate::writing::WritingSettings>>>,
    pub license_cache: Arc<tokio::sync::RwLock<crate::commands::license::RuntimeLicenseCache>>,
    pub license_validation_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) license_check_generation: Arc<std::sync::atomic::AtomicU64>,
    pub pill_event_queue: Arc<Mutex<Vec<QueuedPillEvent>>>,
    pub(crate) last_toggle_press: Arc<Mutex<crate::recording::hotkeys::LastTogglePress>>,
    pub last_escape_press: Arc<Mutex<Option<crate::recording::escape_handler::EscapePress>>>,
    pub recording_live_preview: AtomicBool,
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

impl AppState {
    pub fn new() -> Self {
        Self {
            recording_state: UnifiedRecordingState::new(),
            pending_start: Default::default(),
            update_handoff: Default::default(),
            current_recording_path: Default::default(),
            capture_files: Default::default(),
            capture_route: Default::default(),
            take_owner: crate::recording::queue::next_owner(),
            take_limit: crate::recording::queue::configured_limit(),
            recording_mode: Arc::new(Mutex::new(RecordingMode::Toggle)),
            hybrid: Default::default(),
            pointer_recording: AtomicBool::new(false),
            ptt_key_held: Arc::new(AtomicBool::new(false)),
            toggle_key_held: Arc::new(AtomicBool::new(false)),
            active_custom_hold_bindings: Arc::new(Mutex::new(HashSet::new())),
            hold_take: Mutex::new(None),
            hold_epoch: Default::default(),
            active_custom_pressed_bindings: Arc::new(Mutex::new(HashSet::new())),
            trigger_engine: Arc::new(keytrigger::TriggerEngine::new()),
            capture_hold: Default::default(),
            engine_bindings: Arc::new(Mutex::new(Vec::new())),
            take_cancellation: Mutex::new((0, CancellationToken::new())),
            stop_in_flight: crate::commands::audio::StopInFlightGuard::flag(),
            stop_intent: Default::default(),
            pending_stop_requested: Arc::new(Mutex::new(None)),
            capture_interrupts: Default::default(),
            esc_pressed_once: Arc::new(AtomicBool::new(false)),
            esc_armed_take: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            esc_timeout_handle: Arc::new(Mutex::new(None)),
            window_manager: Arc::new(Mutex::new(None)),
            config_revision: Default::default(),
            recording_config_cache: Arc::new(tokio::sync::RwLock::new(None)),
            writing_settings_revision: Default::default(),
            writing_settings_cache: Mutex::new(None),
            license_cache: Arc::new(tokio::sync::RwLock::new(Default::default())),
            license_validation_lock: Arc::new(tokio::sync::Mutex::new(())),
            license_check_generation: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            pill_event_queue: Arc::new(Mutex::new(Vec::new())),
            last_toggle_press: Arc::new(Mutex::new(None)),
            last_escape_press: Arc::new(Mutex::new(None)),
            recording_live_preview: AtomicBool::new(false),
        }
    }

    /// A state whose queue admits `limit` unfinished takes.
    #[cfg(test)]
    pub(crate) fn with_take_limit(mut self, limit: usize) -> Self {
        self.take_limit = limit;
        self
    }

    pub(crate) fn stop_intended(&self, generation: u64) -> bool {
        generation != 0 && self.stop_intent.load(std::sync::atomic::Ordering::Acquire) == generation
    }

    pub(crate) fn note_stop_intent(&self, generation: u64, phase: RecordingState) {
        if matches!(phase, RecordingState::Starting | RecordingState::Recording)
            && !self.stop_intended(generation)
        {
            self.stop_intent
                .fetch_max(generation, std::sync::atomic::Ordering::Release);
        }
    }

    /// Invalidate the cached `WritingSettings` snapshot and bump its revision
    /// so an in-flight load cannot repopulate stale data.
    pub(crate) fn invalidate_writing_settings_cache(&self) {
        let mut cache = self
            .writing_settings_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.writing_settings_revision
            .fetch_add(1, std::sync::atomic::Ordering::Release);
        *cache = None;
    }

    pub fn set_window_manager(&self, manager: WindowManager) {
        if let Ok(mut wm_guard) = self.window_manager.lock() {
            *wm_guard = Some(manager);
        } else {
            log::error!("Failed to acquire window manager lock");
        }
    }

    pub fn get_window_manager(&self) -> Option<WindowManager> {
        match self.window_manager.lock() {
            Ok(guard) => guard.clone(),
            Err(e) => {
                log::error!("Failed to acquire window manager lock: {}", e);
                None
            }
        }
    }
    pub fn set_recording_app_context(&self, hint: ContextHint) {
        self.set_recording_app_context_for(crate::commands::audio::current_take(), hint);
    }
    /// The start hint lives on its take's own record.
    pub(crate) fn set_recording_app_context_for(&self, take: TakeId, hint: ContextHint) {
        crate::recording::queue::set_hint(take.generation(), hint);
    }
    /// Consume the hint only when `take` owns it; another take's hint stays.
    pub(crate) fn take_recording_app_context_for(&self, take: TakeId) -> Option<ContextHint> {
        crate::recording::queue::take_hint(take.generation())
    }
    /// The hint the take holds, without consuming it.
    pub(crate) fn recording_app_context_for(&self, take: TakeId) -> Option<ContextHint> {
        crate::recording::queue::hint(take.generation())
    }
    pub fn capture_recording_app_context(&self, capture: impl FnOnce() -> Option<ContextHint>) {
        self.capture_recording_app_context_for(crate::commands::audio::current_take(), capture);
    }
    pub(crate) fn capture_recording_app_context_for(
        &self,
        take: TakeId,
        capture: impl FnOnce() -> Option<ContextHint>,
    ) {
        let _ = self.take_recording_app_context_for(take);
        if let Some(hint) = capture() {
            self.set_recording_app_context_for(take, hint);
        }
    }
    pub fn take_recording_app_context(&self) -> Option<ContextHint> {
        self.take_recording_app_context_for(crate::commands::audio::current_take())
    }

    pub fn transition_recording_state(&self, new_state: RecordingState) -> Result<(), String> {
        self.recording_state.transition_to(new_state)
    }

    pub fn get_current_state(&self) -> RecordingState {
        self.recording_state.current()
    }

    pub(crate) fn close_dictation_for_exit(&self) {
        self.update_handoff.close_for_exit();
        self.pending_start.deferred().cancel();
        self.pending_start.cancel();
        self.request_cancellation();
        self.capture_interrupts.interrupt_for_exit();
    }

    fn take_cancellation(&self) -> std::sync::MutexGuard<'_, (u64, CancellationToken)> {
        self.take_cancellation
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// A new take starts with its own cancellation; nothing an older take holds
    /// can reach it.
    pub(crate) fn begin_take_cancellation(&self, generation: u64) {
        *self.take_cancellation() = (generation, CancellationToken::new());
    }

    /// The token a take's engines and watchdog hold. A stale take gets an
    /// already-cancelled token of its own.
    pub(crate) fn cancellation_for(&self, generation: u64) -> CancellationToken {
        // A take in the queue holds its own token; a newer take never replaces it.
        if let Some(own) = crate::recording::queue::cancellation(self, generation) {
            return own;
        }
        let current = self.take_cancellation();
        if current.0 != generation
            && !crate::recording::queue::owns_alive(self, generation)
            && crate::commands::audio::recording_generation_is_stale(generation)
        {
            let stale = CancellationToken::new();
            stale.cancel();
            return stale;
        }
        current.1.clone()
    }

    /// Whether the user discarded this take (or it is stale). An engine
    /// timeout aborts the engine but keeps the take and its audio.
    pub(crate) fn is_take_cancelled(&self, generation: u64) -> bool {
        self.cancellation_for(generation).cause()
            == Some(crate::transcription::request::CancelCause::UserDiscard)
    }

    pub fn request_cancellation(&self) {
        self.take_cancellation().1.cancel();
        log::info!("Recording cancellation requested");
    }

    pub(crate) fn cancel_capture(&self, generation: u64) {
        self.request_cancellation();
        // Publication retired the pending request, but settings/native readiness
        // may still be awaiting. Unlike the shared flag, this latch never resets.
        self.capture_interrupts.interrupt(generation);
    }

    pub fn is_cancellation_requested(&self) -> bool {
        self.take_cancellation().1.is_cancelled()
    }

    pub fn emit_to_window(
        &self,
        window: &str,
        event: &str,
        payload: impl serde::Serialize,
    ) -> Result<(), String> {
        if let Some(wm) = self.get_window_manager() {
            let json_payload = serde_json::to_value(payload)
                .map_err(|e| format!("Failed to serialize payload: {}", e))?;

            match window {
                "main" => wm.emit_to_main(event, json_payload),
                "pill" => wm.emit_to_pill(event, json_payload),
                _ => Err(format!("Unknown window: {}", window)),
            }
        } else {
            Err("WindowManager not initialized".to_string())
        }
    }

    pub fn queue_pill_event(&self, event: &str, payload: serde_json::Value) {
        const MAX_EVENTS: usize = 50;
        match self.pill_event_queue.lock() {
            Ok(mut queue) => {
                if queue.len() >= MAX_EVENTS {
                    queue.remove(0);
                }
                queue.push(QueuedPillEvent {
                    event: event.to_string(),
                    payload,
                });
            }
            Err(e) => {
                log::error!("Failed to lock pill_event_queue for enqueue: {}", e);
            }
        }
    }

    pub fn drain_queued_pill_events(&self) -> Vec<QueuedPillEvent> {
        match self.pill_event_queue.lock() {
            Ok(mut queue) => {
                let events = queue.clone();
                queue.clear();
                events
            }
            Err(e) => {
                log::error!("Failed to lock pill_event_queue for drain: {}", e);
                Vec::new()
            }
        }
    }
}

/// Helper function to update recording state and emit event for the current take
pub fn update_recording_state<R: crate::commands::recording_runtime::RecordingRuntime>(
    app: &tauri::AppHandle<R>,
    new_state: RecordingState,
    error: Option<String>,
) {
    update_recording_state_for(app, None, new_state, error);
}

/// Update recording state and emit the event stamped with the caller's take.
/// A take that is no longer current is refused, with no event, under the start
/// publication lock, so never pass Some from inside that lock. None stamps the
/// current take, read after the state lookup as before.
pub(crate) fn update_recording_state_for<
    R: crate::commands::recording_runtime::RecordingRuntime,
>(
    app: &tauri::AppHandle<R>,
    take: Option<TakeId>,
    new_state: RecordingState,
    error: Option<String>,
) {
    let Some(take) = take else {
        return apply_recording_state(app, None, new_state, error);
    };
    let applied = app
        .state::<AppState>()
        .pending_start
        .with_current(take.generation(), || {
            apply_recording_state(app, Some(take), new_state, error)
        });
    if applied.is_none() {
        log::debug!(
            "Refused {:?} from a take that is no longer current",
            new_state
        );
    }
}

fn apply_recording_state<R: crate::commands::recording_runtime::RecordingRuntime>(
    app: &tauri::AppHandle<R>,
    take: Option<TakeId>,
    new_state: RecordingState,
    error: Option<String>,
) {
    let app_state = app.state::<AppState>();
    let generation = take
        .unwrap_or_else(crate::commands::audio::current_take)
        .generation();

    let final_state =
        match app_state
            .recording_state
            .transition_with_fallback(new_state, |current| {
                log::debug!(
                    "update_recording_state: {:?} -> {:?}, error: {:?}",
                    current,
                    new_state,
                    error
                );

                let should_force = match (current, new_state) {
                    (RecordingState::Error, RecordingState::Idle) => true,
                    (_, RecordingState::Error) => true,
                    (_, RecordingState::Idle) if error.is_some() => true,
                    _ => false,
                };

                if should_force {
                    log::warn!(
                        "Will force state transition from {:?} to {:?} for recovery",
                        current,
                        new_state
                    );
                    Some(new_state)
                } else {
                    log::error!(
                        "Invalid state transition from {:?} to {:?} - transition blocked",
                        current,
                        new_state
                    );
                    None
                }
            }) {
            Ok(state) => {
                log::debug!("Successfully transitioned to state: {:?}", state);
                state
            }
            Err(e) => {
                log::error!("Failed to transition state: {}", e);
                app_state.get_current_state()
            }
        };

    crate::recording::hotkeys::settle_hybrid(&app_state, generation, final_state);
    let payload = recording_state_payload(final_state, error, generation);

    crate::perf::on_state(final_state);
    if let Some(native) = R::native(app) {
        crate::menu::runtime::recording_changed(native, final_state);
    }
    let _ = app.emit("recording-state-changed", payload);
}

pub(crate) fn recording_state_payload(
    state: RecordingState,
    error: Option<String>,
    generation: u64,
) -> serde_json::Value {
    serde_json::json!({
        "state": match state {
            RecordingState::Idle => "idle",
            RecordingState::Starting => "starting",
            RecordingState::Recording => "recording",
            RecordingState::Stopping => "stopping",
            RecordingState::Transcribing => "transcribing",
            RecordingState::Error => "error",
        },
        "error": error,
        "generation": generation,
    })
}

/// Helper function to get current recording state
pub fn get_recording_state<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> RecordingState {
    let app_state = app.state::<AppState>();
    app_state.get_current_state()
}

/// Helper function to emit events to specific windows
pub fn emit_to_window(
    app: &tauri::AppHandle,
    window: &str,
    event: &str,
    payload: impl serde::Serialize,
) -> Result<(), String> {
    crate::commands::usage_stats::invalidate_on_event(app, event);
    if event == "history-updated" {
        crate::menu::runtime::refresh(app);
    }
    let app_state = app.state::<AppState>();
    app_state.emit_to_window(window, event, payload)
}

/// Helper function to emit events to all windows
pub fn emit_to_all(
    app: &tauri::AppHandle,
    event: &str,
    payload: impl serde::Serialize + Clone,
) -> Result<(), String> {
    crate::commands::usage_stats::invalidate_on_event(app, event);
    app.emit(event, payload)
        .map_err(|e| format!("Failed to emit to all windows: {}", e))
}

/// Flush any critical events that were queued for the pill window while it was unavailable.
pub async fn flush_pill_event_queue(app: &tauri::AppHandle) {
    let app_state = app.state::<AppState>();
    let events = app_state.drain_queued_pill_events();

    for event in events {
        if let Err(e) = emit_to_window(app, "pill", &event.event, event.payload.clone()) {
            log::warn!(
                "Failed to deliver queued pill event '{}' to pill window: {}",
                event.event,
                e
            );
        }
    }
}

#[cfg(test)]
mod app_context_tests {
    use super::*;
    #[test]
    fn recording_state_events_include_the_take_before_context_is_ready() {
        for (state, name) in [
            (RecordingState::Starting, "starting"),
            (RecordingState::Recording, "recording"),
        ] {
            assert_eq!(
                recording_state_payload(state, None, 42),
                serde_json::json!({"state": name, "error": null, "generation": 42})
            );
        }
    }
    #[test]
    fn idle_and_processing_snapshots_include_the_take_generation() {
        for (state, name) in [
            (RecordingState::Idle, "idle"),
            (RecordingState::Stopping, "stopping"),
            (RecordingState::Transcribing, "transcribing"),
            (RecordingState::Error, "error"),
        ] {
            assert_eq!(
                recording_state_payload(state, None, 2),
                serde_json::json!({"state": name, "error": null, "generation": 2})
            );
        }
    }
    #[test]
    fn clear_before_failed_capture_cannot_reuse_previous_app() {
        let _lifecycle = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let state = AppState::new();
        let take = crate::recording::queue::detached_test_take();
        state.set_recording_app_context_for(
            take,
            ContextHint {
                app_name: Some("Previous".into()),
                ..Default::default()
            },
        );
        state.capture_recording_app_context_for(take, || {
            assert!(state.take_recording_app_context_for(take).is_none());
            None
        });
        assert!(state.take_recording_app_context_for(take).is_none());
    }
    #[test]
    fn only_the_owning_take_consumes_its_pinned_app() {
        let state = AppState::new();
        let live = crate::recording::queue::detached_test_take();
        let other = TakeId::new(live.generation() + 1_000_000);
        state.set_recording_app_context_for(
            live,
            ContextHint {
                app_name: Some("Live".into()),
                ..Default::default()
            },
        );
        assert!(state.take_recording_app_context_for(other).is_none());
        assert_eq!(
            state
                .take_recording_app_context_for(live)
                .and_then(|hint| hint.app_name),
            Some("Live".into())
        );
        assert!(state.take_recording_app_context_for(live).is_none());
    }
    #[test]
    fn a_retry_reads_its_pinned_app_and_leaves_it_for_its_writing() {
        let state = AppState::new();
        let retry = crate::recording::queue::detached_test_take();
        state.set_recording_app_context_for(
            retry,
            ContextHint {
                app_name: Some("Notes".into()),
                ..Default::default()
            },
        );
        assert!(state
            .recording_app_context_for(TakeId::new(retry.generation() + 1_000_000))
            .is_none());
        let app_name = |hint: Option<ContextHint>| hint.and_then(|hint| hint.app_name);
        assert_eq!(
            app_name(state.recording_app_context_for(retry)),
            Some("Notes".into())
        );
        assert_eq!(
            app_name(state.take_recording_app_context_for(retry)),
            Some("Notes".into())
        );
    }
}
