use super::*;
use crate::{
    commands::{
        audio::RecordingLicenseState,
        license::{CachedLicense, RuntimeLicenseCache},
    },
    license::{recording_readiness::wait_for_recording_license, LicenseState, LicenseStatus},
    recording::secure_input::StartPermit,
};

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
async fn toggle_cancels_after_ready_validation_and_routes_published_states() {
    let state = AppState::new();
    *state.license_cache.write().await = ready();
    let request = state
        .pending_start
        .claim(
            &state,
            StartSource::Pointer,
            StartPermit::capture_state(&state),
        )
        .unwrap();
    assert_eq!(
        request
            .validate(wait_for_recording_license(&state.license_cache))
            .await,
        Some(RecordingLicenseState::Ready)
    );
    // A toggle after validation but before publication still cancels.
    assert_eq!(route(&state), ToggleRoute::CancelledPendingStart);
    drop(request);

    for (current, expected) in [
        (RecordingState::Starting, ToggleRoute::Stop),
        (RecordingState::Recording, ToggleRoute::Stop),
        (RecordingState::Stopping, ToggleRoute::Finishing),
        (RecordingState::Transcribing, ToggleRoute::Finishing),
        (RecordingState::Error, ToggleRoute::Start),
    ] {
        state.transition_recording_state(current).unwrap();
        assert_eq!(route(&state), expected, "{current:?}");
    }
}

#[test]
fn route_serializes_as_closed_snake_case_codes() {
    for (value, code) in [
        (
            ToggleRoute::CancelledPendingStart,
            "cancelled_pending_start",
        ),
        (ToggleRoute::Start, "start"),
        (ToggleRoute::Stop, "stop"),
        (ToggleRoute::Finishing, "finishing"),
        (ToggleRoute::NoChange, "no_change"),
    ] {
        assert_eq!(serde_json::to_value(value).unwrap(), code);
    }
}

#[test]
fn a_cancelled_or_retired_start_is_not_reported_as_started() {
    assert_eq!(start_result(false), ToggleRoute::NoChange);
    assert_eq!(start_result(true), ToggleRoute::Start);
}

/// MOI-1309 (final review #8): the tray, Pointer and in-app toggles share the
/// hotkey's deferred start, so their next press takes a start waiting for the
/// mic back instead of letting it open the mic.
#[test]
fn a_toggle_takes_back_a_start_waiting_for_the_mic() {
    let state = AppState::new();
    let waiting = state.pending_start.deferred().defer();
    assert_eq!(route(&state), ToggleRoute::CancelledPendingStart);
    assert!(
        !state.pending_start.deferred().claim(waiting),
        "the mic never opens for it"
    );
}

#[test]
fn stop_decision_names_the_take_that_was_recording() {
    let _lifecycle = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let state = AppState::new();
    let a = crate::commands::audio::begin_recording_generation();
    state
        .transition_recording_state(RecordingState::Starting)
        .unwrap();
    let (route_a, owner) = route_with_take(&state);
    assert_eq!(route_a, ToggleRoute::Stop);
    assert_eq!(stop_phase(&state, owner), Some(RecordingState::Starting));
    state
        .transition_recording_state(RecordingState::Idle)
        .unwrap();
    let b = crate::commands::audio::begin_recording_generation();
    state
        .transition_recording_state(RecordingState::Starting)
        .unwrap();
    state
        .transition_recording_state(RecordingState::Recording)
        .unwrap();
    assert_eq!(owner, a);
    assert_eq!(stop_phase(&state, owner), None);
    assert_eq!(stop_phase(&state, b), Some(RecordingState::Recording));
    assert_eq!(route_with_take(&state), (ToggleRoute::Stop, b));
}
