use super::*;
use crate::recording::deferred_start::as_deferred;
use crate::{
    commands::{
        audio::RecordingLicenseState,
        license::{CachedLicense, RuntimeLicenseCache},
    },
    license::{recording_readiness::wait_for_recording_license, LicenseState, LicenseStatus},
};
use std::sync::atomic::{AtomicBool, Ordering};

fn claim(state: &AppState) -> Option<StartRequest<'_>> {
    state.pending_start.claim(
        state,
        StartSource::Hotkey,
        StartPermit::capture_state(state),
    )
}

#[test]
fn quit_retires_validation_and_keeps_every_later_start_out() {
    let state = AppState::new();
    let validating = claim(&state).unwrap();
    state.close_dictation_for_exit();
    assert!(validating.pending.cancellation.is_cancelled());
    assert!(validating
        .commit(|| panic!("published after quit"))
        .is_none());
    assert!(claim(&state).is_none());
    assert!(state.pending_start.admit_retry(&state, || Ok(())).is_err());
}

#[test]
fn quit_interrupts_a_published_take_including_its_stop_tail() {
    use crate::recording::secure_input::post_roll;
    use std::time::Duration;
    for live in [
        RecordingState::Starting,
        RecordingState::Recording,
        RecordingState::Stopping,
    ] {
        let state = AppState::new();
        let signal = state.capture_interrupts.begin(7);
        for phase in [
            RecordingState::Starting,
            RecordingState::Recording,
            RecordingState::Stopping,
        ] {
            state.transition_recording_state(phase).unwrap();
            if phase == live {
                break;
            }
        }
        state.close_dictation_for_exit();
        assert!(signal.is_interrupted());
        assert!(state.is_cancellation_requested());
        assert_eq!(
            post_roll(&state, 7, Duration::from_millis(300)),
            Duration::ZERO
        );
    }
}
fn ready() -> RuntimeLicenseCache {
    RuntimeLicenseCache::Ready(CachedLicense::new(LicenseStatus {
        status: LicenseState::Licensed,
        trial_days_left: None,
        license_type: None,
        expires_at: None,
        verification_state: None,
        verification_expires_at: None,
    }))
}

#[tokio::test]
async fn second_toggle_during_loading_never_opens_the_mic() {
    let state = AppState::new();
    let request = claim(&state).unwrap();
    let opened = AtomicBool::new(false);
    let (result, ()) = tokio::join!(
        async {
            let validation = request
                .validate(wait_for_recording_license(&state.license_cache))
                .await;
            if validation.is_some() {
                request.commit(|| opened.store(true, Ordering::SeqCst));
            }
            validation
        },
        async {
            tokio::task::yield_now().await;
            // The debounced toggle/stop path cancels the pending request while Idle.
            assert!(state.pending_start.cancel());
            *state.license_cache.write().await = ready();
        }
    );
    assert!(result.is_none());
    assert!(!opened.load(Ordering::SeqCst));
    assert_eq!(state.get_current_state(), RecordingState::Idle);
}

#[tokio::test]
async fn cancel_during_loading_cannot_be_cleared_by_a_late_start() {
    let state = AppState::new();
    let request = claim(&state).unwrap();
    let opened = AtomicBool::new(false);
    let (result, ()) = tokio::join!(
        request.validate(wait_for_recording_license(&state.license_cache)),
        async {
            tokio::task::yield_now().await;
            assert!(state.pending_start.begin_cancel(&state).1);
            *state.license_cache.write().await = ready();
        }
    );
    assert!(result.is_none());
    assert!(request
        .commit(|| {
            state.begin_take_cancellation(crate::commands::audio::current_recording_generation());
            opened.store(true, Ordering::SeqCst);
        })
        .is_none());
    assert!(state.is_cancellation_requested());
    assert!(!opened.load(Ordering::SeqCst));
}

#[tokio::test]
async fn ready_start_commits_once_and_keeps_duplicate_calls_idempotent() {
    let state = AppState::new();
    state.request_cancellation(); // Stale cancellation from a previous take.
    *state.license_cache.write().await = ready();
    let request = claim(&state).unwrap();
    assert!(claim(&state).is_none());
    assert_eq!(
        request
            .validate(wait_for_recording_license(&state.license_cache))
            .await,
        Some(RecordingLicenseState::Ready)
    );
    assert_eq!(
        request.commit(|| {
            state.begin_take_cancellation(crate::commands::audio::current_recording_generation());
            state
                .transition_recording_state(RecordingState::Starting)
                .unwrap();
        }),
        Some(())
    );
    assert!(!state.is_cancellation_requested());
    assert!(!state.pending_start.cancel());
    assert!(claim(&state).is_none());
    assert!(request.commit(|| panic!("cannot commit twice")).is_none());
}

#[tokio::test]
async fn cancel_after_ready_validation_still_prevents_publication() {
    let state = AppState::new();
    *state.license_cache.write().await = ready();
    let request = claim(&state).unwrap();
    assert!(request
        .validate(wait_for_recording_license(&state.license_cache))
        .await
        .is_some());
    assert!(state.pending_start.begin_cancel(&state).1);
    assert!(request
        .commit(|| state
            .begin_take_cancellation(crate::commands::audio::current_recording_generation()))
        .is_none());
    assert!(state.is_cancellation_requested());
    assert_eq!(state.get_current_state(), RecordingState::Idle);
}

#[test]
fn cancelling_a_pending_request_with_an_existing_take_still_requires_cleanup() {
    let state = AppState::new();
    for phase in [
        RecordingState::Starting,
        RecordingState::Recording,
        RecordingState::Stopping,
        RecordingState::Transcribing,
    ] {
        state.transition_recording_state(phase).unwrap();
    }
    let request = claim(&state).unwrap();
    assert!(!state.pending_start.begin_cancel(&state).1);
    assert!(state.is_cancellation_requested());
    assert!(request.commit(|| panic!("cancelled")).is_none());
}

#[test]
fn stale_request_drop_and_commit_cannot_touch_a_new_request() {
    let state = AppState::new();
    let old = claim(&state).unwrap();
    assert!(state.pending_start.cancel());
    let new = claim(&state).unwrap();
    assert!(old.commit(|| panic!("stale")).is_none());
    drop(old);
    assert_eq!(new.commit(|| true), Some(true));
}

#[tokio::test]
async fn license_pending_start_is_retired_by_secure_input_even_after_exit() {
    use std::time::Duration;
    let state = Arc::new(AppState::new());
    let request = claim(&state).unwrap();
    let callback_state = state.clone();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let (validation, transitions) = tokio::join!(
        tokio::time::timeout(
            Duration::from_secs(2),
            request.validate(wait_for_recording_license(&state.license_cache))
        ),
        async {
            tokio::task::yield_now().await;
            state
                .trigger_engine
                .start_with_source_and_status(
                    Arc::new(keytrigger::engine::MockSource::new(vec![
                        (
                            keytrigger::Msg::Control(keytrigger::Control::SecureInput(true)),
                            Duration::ZERO,
                        ),
                        (
                            keytrigger::Msg::Control(keytrigger::Control::SecureInput(false)),
                            Duration::ZERO,
                        ),
                    ])),
                    |_| {},
                    move |route| {
                        super::super::secure_input::interrupt_capture(
                            &callback_state,
                            audio::current_recording_generation(),
                            route.enabled,
                            false,
                        );
                        let _ = tx.send(route);
                    },
                )
                .unwrap();
            tokio::time::timeout(Duration::from_secs(2), async {
                (rx.recv().await, rx.recv().await)
            })
            .await
        }
    );
    state.trigger_engine.stop();
    assert_eq!(validation.unwrap(), None);
    let (entered, exited) = transitions.unwrap();
    assert!(entered.unwrap().enabled);
    assert!(!exited.unwrap().enabled);
    *state.license_cache.write().await = ready();
    assert!(request
        .commit(|| panic!("late license readiness cannot construct a mic"))
        .is_none());
    assert!(!state.is_cancellation_requested());
    assert!(state.pending_stop_requested.lock().unwrap().is_none());

    // A delayed notification must not retire a request made in the new route.
    let replacement = claim(&state).unwrap();
    super::super::secure_input::interrupt_capture(
        &state,
        audio::current_recording_generation(),
        true,
        false,
    );
    drop(request);
    assert_eq!(replacement.commit(|| true), Some(true));
}

#[test]
fn hold_release_cancels_only_pending_hold_sources() {
    for mode in [
        crate::RecordingMode::Toggle,
        crate::RecordingMode::PushToTalk,
    ] {
        for source in [
            StartSource::Hotkey,
            StartSource::HoldHotkey,
            StartSource::Pointer,
            StartSource::Tray,
        ] {
            let state = AppState::new();
            *state.recording_mode.lock().unwrap() = mode;
            state.ptt_key_held.store(true, Ordering::SeqCst);
            let request = state
                .pending_start
                .claim(&state, source, StartPermit::capture_state(&state))
                .unwrap();
            state.ptt_key_held.store(false, Ordering::SeqCst);
            let should_cancel =
                source.blocked_after_release(mode == crate::RecordingMode::PushToTalk, false);
            assert_eq!(
                state.pending_start.cancel_released_hold(&state),
                should_cancel
            );
            assert_eq!(
                request.commit(|| true),
                if should_cancel { None } else { Some(true) }
            );
        }
    }
}

#[test]
fn a_window_stop_cancels_the_start_it_was_pressed_for() {
    let state = AppState::new();
    let request = claim(&state).unwrap();
    let target = state.pending_start.stop_target(&state).unwrap();
    assert_eq!(
        state.pending_start.resolve_stop(&target),
        ResolvedStop::Cancelled
    );
    assert!(request.pending.cancellation.is_cancelled());
    assert!(request.commit(|| ()).is_none());
}

#[test]
fn a_window_stop_never_cancels_a_later_start() {
    let state = AppState::new();
    let _first = claim(&state).unwrap();
    let target = state.pending_start.stop_target(&state).unwrap();
    assert!(state.pending_start.cancel());
    let second = claim(&state).unwrap();
    assert_eq!(
        state.pending_start.resolve_stop(&target),
        ResolvedStop::Gone
    );
    assert!(!second.pending.cancellation.is_cancelled());
    assert!(second.commit(|| ()).is_some());
}

#[test]
fn a_window_stop_follows_its_start_into_the_take_it_began() {
    let state = AppState::new();
    let request = claim(&state).unwrap();
    let target = state.pending_start.stop_target(&state).unwrap();
    request
        .commit(|| request.pending.published.set(9).unwrap())
        .unwrap();
    assert_eq!(
        state.pending_start.resolve_stop(&target),
        ResolvedStop::Take(9)
    );
}

#[test]
fn a_window_stop_has_no_target_without_a_start_or_take() {
    let state = AppState::new();
    assert!(state.pending_start.stop_target(&state).is_none());
}

#[test]
fn a_press_while_a_waiting_start_hands_over_keeps_the_mic_shut() {
    let state = AppState::new();
    let deferred = state.pending_start.deferred();
    let id = deferred.defer();
    assert!(deferred.claim(id), "the mic freed");
    assert!(deferred.cancel(), "the press takes the start back");
    assert!(
        as_deferred(id, || claim(&state)).is_none(),
        "the start never registers"
    );
    assert!(claim(&state).is_some(), "the next start is not refused");
}

#[test]
fn a_press_after_a_waiting_start_registered_cancels_its_request() {
    let state = AppState::new();
    let deferred = state.pending_start.deferred();
    let id = deferred.defer();
    assert!(deferred.claim(id));
    let request = as_deferred(id, || claim(&state)).expect("the start registers its request");
    assert!(!deferred.cancel(), "nothing waits any more");
    assert!(state.pending_start.cancel(), "the press finds the request");
    assert!(request.commit(|| ()).is_none(), "the mic never opens");
}

#[test]
fn another_start_never_takes_a_cancelled_handover_for_its_own() {
    let state = AppState::new();
    let deferred = state.pending_start.deferred();
    let id = deferred.defer();
    assert!(deferred.claim(id));
    assert!(deferred.cancel(), "a press takes the waiting start back");
    let other = claim(&state);
    assert!(
        other.is_some(),
        "another route's start is not refused for it"
    );
    assert!(state.pending_start.cancel());
    drop(other);
    assert!(
        as_deferred(id, || claim(&state)).is_none(),
        "the cancelled start still never registers"
    );
}
