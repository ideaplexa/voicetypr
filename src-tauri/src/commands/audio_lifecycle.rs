//! Take/generation lifecycle ownership, in-flight audio tracking, stop and
//! journey guards, and pill/focus helpers.
use super::*;

/// Monotonically increasing recording-generation counter. `start_recording`
/// bumps it to open a new generation; a transcription task captures the value
/// at spawn time and rejects its own result when the generation has advanced
/// beneath it (a newer recording started). This is the backbone that prevents
/// a prior generation's cancelled/stale transcription from being delivered
/// under a newer recording, even after `start_recording` clears the global
/// cancellation flag for its own attempt. SeqCst keeps the bump (start),
/// capture (stop/spawn) and check (deliver) linearizable.
static RECORDING_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Open a new recording generation. Called at the top of `start_recording`
/// before `Starting` is published, so every stop/cancel and spawned
/// transcription task within this attempt observes the same generation.
pub(crate) fn begin_take() -> TakeId {
    let generation =
        crate::commands::pill_feedback::advance_recording_generation(&RECORDING_GENERATION);
    crate::insertion::swap_back::invalidate();
    crate::observability::begin(generation);
    crate::recording::queue::begin(generation);
    crate::commands::ai_lifecycle::begin_recording(generation);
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

pub(super) fn start_continuation_is_stale(captured: u64, current: u64) -> bool {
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
    pub(super) filename: Option<String>,
    pub(super) history: Option<crate::commands::text::HistoryLease>,
}

impl UnrecordedCopy {
    pub(super) fn new(app: &AppHandle, filename: Option<String>) -> Self {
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

    /// Re-arm deletion when an in-memory History commit is rolled back because
    /// disk persistence failed.
    pub(crate) fn restore_unrecorded(&mut self, filename: String) {
        self.filename = Some(filename);
    }

    pub(super) fn revoke_unlinked_post(&mut self) -> bool {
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

pub(super) async fn revoke_saved_recording(app: &AppHandle, filename: &str) {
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
        crate::runtime_pressure::activity_changed();
    }
}
/// Decode journey (PostHog) + terminal outcome. The PostHog log-funnel
/// transaction/span plumbing was removed (plan 060 pivot: logs never alerted);
/// failure events now go through `telemetry::capture_transcription_failure`.
/// Cancellation (None) is the default so aborting the Tokio task during an
/// await still emits a terminal journey event.
pub(super) struct DecodeJourneyGuard {
    generation: u64,
    started: Instant,
    /// None = cancelled/aborted before a terminal outcome was recorded.
    succeeded: Option<bool>,
    analytics_engine: crate::product_analytics::EngineKind,
}

impl DecodeJourneyGuard {
    pub(super) fn new(
        analytics_engine: crate::product_analytics::EngineKind,
        generation: u64,
    ) -> Self {
        Self {
            generation,
            started: Instant::now(),
            succeeded: None,
            analytics_engine,
        }
    }

    pub(super) fn set_outcome(&mut self, succeeded: bool) {
        self.succeeded = Some(succeeded);
    }

    pub(super) fn set_engine(&mut self, engine: crate::product_analytics::EngineKind) {
        self.analytics_engine = engine;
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
pub(super) struct DeliveryJourneyGuard {
    generation: u64,
    started: Instant,
    pub(super) succeeded: Option<bool>,
}

impl DeliveryJourneyGuard {
    pub(super) fn new(generation: u64) -> Self {
        Self {
            generation,
            started: Instant::now(),
            succeeded: None,
        }
    }

    pub(super) fn mark_succeeded(&mut self) {
        self.succeeded = Some(true);
    }

    pub(super) fn mark_failed(&mut self) {
        self.succeeded = Some(false);
    }

    pub(super) fn outcome(&self) -> crate::product_analytics::JourneyOutcome {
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

/// If `stop_recording` finds no active recorder, only force Idle when the
/// caller entered from a state that is not already owned by stop/transcribe.
pub(super) fn stop_should_reset_to_idle(current: RecordingState) -> bool {
    !matches!(
        current,
        RecordingState::Stopping | RecordingState::Transcribing
    )
}
/// Whether a transcription task is currently running (spawned and not yet
/// finished). Used to distinguish a genuinely stuck `Stopping` state (no work
/// will ever advance it) from a `Stopping` state that is merely waiting for a
/// just-spawned transcription task to flip to `Transcribing`.
pub(super) fn transcription_task_in_flight(generation: u64) -> bool {
    crate::recording::queue::task_in_flight(generation)
}

pub(super) fn should_hide_pill_when_idle(mode: &str) -> bool {
    mode != "always"
}

/// Focus settles after hiding a window that can affect focus; on macOS the
/// non-activating NSPanel pill never steals focus, and a take that hid nothing
/// waits for nothing.
pub(crate) fn focus_settle_after_hide(hidden: bool) -> Option<Duration> {
    focus_settle_after_hide_for(hidden, cfg!(target_os = "macos"))
}

pub(crate) fn focus_settle_after_hide_for(
    hidden: bool,
    non_activating_panel: bool,
) -> Option<Duration> {
    (hidden && !non_activating_panel).then_some(Duration::from_millis(20))
}

pub(super) fn emit_recording_too_short_feedback<R: Runtime>(
    app: &AppHandle<R>,
    _min_duration_label: &str,
    generation: u64,
) -> u64 {
    let hold = if app.try_state::<AppState>().is_some() {
        app.store("settings")
            .ok()
            .and_then(|s| s.get("recording_mode"))
            .and_then(|v| v.as_str().map(str::to_owned))
            .is_some_and(|mode| {
                matches!(
                    crate::RecordingMode::from_setting(&mode),
                    crate::RecordingMode::PushToTalk | crate::RecordingMode::Hybrid
                )
            })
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

#[cfg(test)]
mod delivery_journey_tests {
    use super::DeliveryJourneyGuard;
    use crate::product_analytics::JourneyOutcome;

    #[test]
    fn late_cancelled_stages_keep_the_captured_take_after_next_start() {
        use super::{begin_recording_generation, DecodeJourneyGuard};
        let _lifecycle = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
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
