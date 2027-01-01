//! One request owns cancellable validation; only publication creates a take.
//! Request identity is not a second recording generation. The input-route epoch
//! is separate: it also rejects queued hotkey events across Secure Input edges.
use super::{
    secure_input::StartPermit,
    start_source::{ptt_key_released, StartSource},
};
use crate::audio::recorder::CaptureInterrupt;
use crate::{commands::audio, AppState, RecordingState};
use std::{
    future::Future,
    sync::{Arc, Mutex, OnceLock},
};
use tauri::{AppHandle, Manager};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(crate) struct StartRequests(
    Mutex<Option<Arc<Pending>>>,
    super::deferred_start::DeferredStart,
);

pub(crate) struct Pending {
    source: StartSource,
    permit: StartPermit,
    cancellation: CancellationToken,
    /// The take this request began, set where publication begins it.
    published: OnceLock<u64>,
}

pub(crate) enum StopTarget {
    Take(u64),
    Validating(Arc<Pending>),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ResolvedStop {
    /// The start was still validating and is now cancelled.
    Cancelled,
    /// Stop this take, and only this one.
    Take(u64),
    /// The request was cancelled or lost before it began a take.
    Gone,
}

pub(crate) struct StartRequest<'a> {
    owner: &'a StartRequests,
    pending: Arc<Pending>,
}

impl StartRequests {
    pub(crate) fn has_pending_start(&self) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    pub(crate) fn idle_for_update(&self) -> bool {
        self.0.try_lock().is_ok_and(|request| request.is_none())
    }

    pub(crate) fn claim(
        &self,
        state: &AppState,
        source: StartSource,
        permit: StartPermit,
    ) -> Option<StartRequest<'_>> {
        let mut requests = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if !state.update_handoff.allows_start()
            || requests.is_some()
            || super::queue::command_busy(state)
            || (source == StartSource::CommandHotkey
                && (self.1.waiting()
                    || super::queue::has_unfinished(state)
                    || !matches!(
                        state.get_current_state(),
                        RecordingState::Idle | RecordingState::Error
                    )))
            || !permit.is_current_state(state)
            || matches!(
                state.get_current_state(),
                RecordingState::Starting | RecordingState::Recording
            )
            || !self.1.hand_over()
        {
            return None;
        }
        let pending = Arc::new(Pending {
            source,
            permit,
            cancellation: CancellationToken::new(),
            published: OnceLock::new(),
        });
        *requests = Some(pending.clone());
        Some(StartRequest {
            owner: self,
            pending,
        })
    }

    /// The start waiting for the mic, if any; it hands over in [`Self::claim`].
    pub(crate) fn deferred(&self) -> &super::deferred_start::DeferredStart {
        &self.1
    }

    /// The take a toggle press means to stop, read in the publication lock: a
    /// start still validating is named by its request, not a guessed generation.
    pub(crate) fn stop_target(&self, state: &AppState) -> Option<StopTarget> {
        let requests = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match (requests.as_ref(), state.get_current_state()) {
            (Some(pending), RecordingState::Idle | RecordingState::Error) => {
                Some(StopTarget::Validating(pending.clone()))
            }
            (_, RecordingState::Starting | RecordingState::Recording) => {
                Some(StopTarget::Take(audio::current_recording_generation()))
            }
            _ => None,
        }
    }

    /// Resolve a [`StopTarget`] in the publication lock: cancel its request if
    /// it is still validating, else name the take it began, if any.
    pub(crate) fn resolve_stop(&self, target: &StopTarget) -> ResolvedStop {
        let mut requests = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let pending = match target {
            StopTarget::Take(generation) => return ResolvedStop::Take(*generation),
            StopTarget::Validating(pending) => pending,
        };
        if requests
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, pending))
        {
            *requests = None;
            pending.cancellation.cancel();
            return ResolvedStop::Cancelled;
        }
        pending
            .published
            .get()
            .map_or(ResolvedStop::Gone, |generation| {
                ResolvedStop::Take(*generation)
            })
    }

    /// Serialized with commit. Either validation loses its request, or Starting
    /// is already published and the caller must use the existing stop/cancel path.
    pub(crate) fn cancel(&self) -> bool {
        self.cancel_if(|_| true, || ()).is_some()
    }

    /// A Hybrid key-up can race handover, validation or publication. Resolve
    /// only this press under the same lock as claim and commit.
    pub(crate) fn end_hybrid(&self, state: &AppState, id: u64) -> Option<(u64, RecordingState)> {
        let mut requests = self.0.lock().unwrap_or_else(|e| e.into_inner());
        self.1.cancel_id(id);
        let source = StartSource::HybridHotkey(id);
        if requests.as_ref().is_some_and(|p| p.source == source) {
            requests.take()?.cancellation.cancel();
            return None;
        }
        let generation = audio::current_recording_generation();
        let phase = state.get_current_state();
        (matches!(phase, RecordingState::Starting | RecordingState::Recording)
            && super::queue::hybrid_id(generation) == Some(id))
        .then_some((generation, phase))
    }

    pub(crate) fn cancel_released_hold(&self, state: &AppState) -> bool {
        self.cancel_if(
            |pending| {
                ptt_key_released(state, pending.source) || !pending.permit.is_current_state(state)
            },
            || (),
        )
        .is_some()
    }

    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn cancel_invalidated_input(&self, state: &AppState) {
        self.cancel_if(|pending| !pending.permit.is_current_state(state), || ());
    }

    /// Capture the cancellation target and latch it in the publication lock.
    pub(crate) fn begin_cancel(&self, state: &AppState) -> (u64, bool, RecordingState) {
        let mut requests = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let pending = requests.take();
        if let Some(pending) = &pending {
            pending.cancellation.cancel();
        }
        let generation = audio::current_recording_generation();
        let phase = state.get_current_state();
        if !super::queue::latch_cancel(state, generation) {
            return (generation, true, phase);
        }
        state.cancel_capture(generation);
        let pending_only =
            pending.is_some() && matches!(phase, RecordingState::Idle | RecordingState::Error);
        (generation, pending_only, phase)
    }

    /// Retry is the latest action, but retires validation only after setup
    /// succeeds. Lease registration, generation advancement and state publication
    /// must all run inside `setup`, serialized with start/cancel publication.
    /// Lock order: publication -> kept Store -> feedback hide. Never await or
    /// synchronously hop to the UI thread in this critical section.
    pub(crate) fn admit_retry<T>(
        &self,
        state: &AppState,
        setup: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        let mut requests = self.0.lock().unwrap_or_else(|e| e.into_inner());
        // A take still finishing after the newest was cancelled lands first.
        if !state.update_handoff.allows_start()
            || !matches!(
                state.get_current_state(),
                RecordingState::Idle | RecordingState::Error
            )
            || crate::recording::queue::older_unfinished(state)
        {
            return Err("Dictation is busy".into());
        }
        let retry = setup()?;
        if let Some(pending) = requests.take() {
            pending.cancellation.cancel();
        }
        Ok(retry)
    }

    /// Synchronous start effects and replacement publication share this lock.
    /// Never await or synchronously hop to the UI thread inside `work`.
    pub(crate) fn with_active<T>(
        &self,
        state: &AppState,
        generation: u64,
        work: impl FnOnce() -> T,
    ) -> Option<T> {
        let _requests = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if !state.capture_interrupts.is_active(generation)
            || state.is_cancellation_requested()
            || !matches!(
                state.get_current_state(),
                RecordingState::Starting | RecordingState::Recording
            )
        {
            return None;
        }
        Some(work())
    }

    /// Runs `work` under the publication lock, so it never lands between a
    /// `with_active` publication's checks and its effects.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn serialized<T>(&self, work: impl FnOnce() -> T) -> T {
        let _requests = self.0.lock().unwrap_or_else(|e| e.into_inner());
        work()
    }

    /// Cleanup may run after interruption, but never against a replacement.
    /// The current take and its phase, read together in the publication lock
    /// so a stop never pairs one take's phase with another take's generation.
    pub(crate) fn current_take(&self, state: &AppState) -> (u64, RecordingState) {
        let _requests = self.0.lock().unwrap_or_else(|e| e.into_inner());
        (
            audio::current_recording_generation(),
            state.get_current_state(),
        )
    }

    /// Runs `work` while this take's result is still wanted: it is in the
    /// dictation queue or is the current take. Serialized with publication.
    pub(crate) fn with_live<T>(&self, generation: u64, work: impl FnOnce() -> T) -> Option<T> {
        let _requests = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if crate::recording::take::abandoned(generation) {
            return None;
        }
        Some(work())
    }

    pub(crate) fn with_latest_action<T>(
        &self,
        generation: u64,
        work: impl FnOnce() -> T,
    ) -> Option<T> {
        let requests = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if requests.is_some() || audio::recording_generation_is_stale(generation) {
            return None;
        }
        Some(work())
    }

    pub(crate) fn with_current<T>(&self, generation: u64, work: impl FnOnce() -> T) -> Option<T> {
        let _requests = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if audio::recording_generation_is_stale(generation) {
            return None;
        }
        Some(work())
    }

    fn cancel_if<T>(
        &self,
        matches: impl FnOnce(&Pending) -> bool,
        work: impl FnOnce() -> T,
    ) -> Option<T> {
        let mut requests = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if !matches(requests.as_ref()?) {
            return None;
        }
        let pending = requests.take()?;
        let result = work();
        pending.cancellation.cancel();
        Some(result)
    }
}

impl StartRequest<'_> {
    pub(crate) async fn validate<T>(&self, validation: impl Future<Output = T>) -> Option<T> {
        tokio::select! {
            biased;
            () = self.pending.cancellation.cancelled() => None,
            result = validation => Some(result),
        }
    }

    fn commit<T>(&self, work: impl FnOnce() -> T) -> Option<T> {
        let mut requests = self.owner.0.lock().unwrap_or_else(|e| e.into_inner());
        if requests
            .as_ref()
            .is_none_or(|pending| !Arc::ptr_eq(pending, &self.pending))
        {
            return None;
        }
        *requests = None;
        // Never await here. Cancel cannot invalidate ownership between this
        // check and clearing stale flags/publishing Starting.
        Some(work())
    }

    #[cfg(test)]
    pub(crate) fn publish<R: crate::commands::recording_runtime::RecordingRuntime>(
        self,
        app: &AppHandle<R>,
    ) -> Result<Option<(u64, CaptureInterrupt)>, crate::outcome::Told> {
        self.publish_with_command(app, None)
    }
    pub(crate) fn publish_with_command<R: crate::commands::recording_runtime::RecordingRuntime>(
        self,
        app: &AppHandle<R>,
        command: Option<Arc<crate::command_mode::Command>>,
    ) -> Result<Option<(u64, CaptureInterrupt)>, crate::outcome::Told> {
        let published = self.commit(|| {
            let state = app.state::<AppState>();
            let source = self.pending.source;
            if (source == StartSource::CommandHotkey) != command.is_some()
                || !state.update_handoff.allows_start()
                || !self.pending.permit.is_current_state(&state)
                || ptt_key_released(&state, source)
                || super::onboarding_try::active()
                || matches!(
                    state.get_current_state(),
                    RecordingState::Starting | RecordingState::Recording
                )
            {
                return Ok(None);
            }
            if super::queue::command_busy(&state)
                || (source == StartSource::CommandHotkey && super::queue::has_unfinished(&state))
            {
                return Ok(None);
            }
            // A new start supersedes an in-flight kept retry, settling its phase.
            if source != crate::recording::start_source::StartSource::FileTake {
                super::kept::cancel_active_retry_owned(app);
            }
            // Only a settled mic admits Starting, and only while the dictation
            // queue has room; check before the take changes so a busy take is
            // never made stale by a start that loses.
            if !super::queue::admits_publication(&state) {
                return Ok(None);
            }
            if state.get_current_state() == RecordingState::Error {
                crate::update_recording_state(app, RecordingState::Idle, Some("recover".into()));
            }
            state
                .pointer_recording
                .store(source.is_toggle(), std::sync::atomic::Ordering::SeqCst);
            // The hold's take is recorded under the hold lock, so a hold ended
            // without its key-up either retired this start or will stop its take.
            let generation = {
                let _holds = state
                    .active_custom_hold_bindings
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if !self.pending.permit.is_current_state(&state) || ptt_key_released(&state, source)
                {
                    return Ok(None);
                }
                let generation = audio::begin_recording_generation();
                let _ = self.pending.published.set(generation);
                *state.hold_take.lock().unwrap_or_else(|e| e.into_inner()) = (source
                    == crate::recording::start_source::StartSource::HoldHotkey)
                    .then_some(generation);
                if source == crate::recording::start_source::StartSource::SendHotkey {
                    crate::insertion::send::mark_send_take(generation);
                }
                generation
            };
            state.current_recording_path.begin(generation);
            state.capture_files.begin(generation);
            crate::perf::begin_take(generation);
            if source == crate::recording::start_source::StartSource::FileTake {
                crate::recording::headless::bind(generation);
            }
            let hold = !source.is_toggle()
                && state
                    .recording_mode
                    .lock()
                    .map(|m| *m == crate::RecordingMode::PushToTalk)
                    .unwrap_or(false);
            crate::observability::update(
                generation,
                "mode",
                serde_json::json!(if matches!(source, StartSource::HybridHotkey(_)) {
                    "hybrid"
                } else if hold {
                    "hold"
                } else {
                    "toggle"
                }),
            );
            crate::observability::update(
                generation,
                "start_source",
                serde_json::json!(source.telemetry_label()),
            );
            // Only this owned request replaces the mic's cancellation; the
            // take's record keeps its own token from here on.
            state.begin_take_cancellation(generation);
            super::queue::claim(
                &state,
                generation,
                state.cancellation_for(generation),
                source,
            );
            super::queue::with_record(generation, |r| r.command = command);
            audio::clear_pending_stop_after_start(&state);
            let interrupt = state.capture_interrupts.begin(generation);
            // Native hint capture is dispatched after the early island is scheduled.
            let _ = state.take_recording_app_context();
            crate::update_recording_state(app, RecordingState::Starting, None);
            if state.get_current_state() != RecordingState::Starting {
                return Err(crate::outcome::fail(
                    app,
                    crate::outcome::Scope::take(generation),
                    crate::outcome::Outcome::StartFailed(crate::outcome::StartFailure::Other),
                    "Cannot start recording in current state",
                ));
            }
            Ok(Some((generation, interrupt)))
        });
        if matches!(published, Some(Ok(Some(_)))) {
            crate::audio::mic_test::stop_all();
        }
        published.unwrap_or(Ok(None))
    }
}

impl Drop for StartRequest<'_> {
    fn drop(&mut self) {
        let mut requests = self.owner.0.lock().unwrap_or_else(|e| e.into_inner());
        if requests
            .as_ref()
            .is_some_and(|pending| Arc::ptr_eq(pending, &self.pending))
        {
            *requests = None;
        }
        drop(requests);
        crate::runtime_pressure::activity_changed();
    }
}

#[cfg(test)]
mod tests;
