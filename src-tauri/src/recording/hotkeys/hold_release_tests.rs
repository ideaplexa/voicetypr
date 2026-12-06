//! A hold that ends without the user's key-up stops only its own take, with
//! no post-roll; a key-up after a shortcut save still stops it normally.

use super::*;
use crate::audio::recorder::STOP_POST_ROLL;
use crate::recording::secure_input::post_roll;
use std::time::Duration;

const HOLD: &str = "custom-hold";

/// A take `generation` recording while `HOLD` is held.
fn held_take(generation: u64) -> AppState {
    let state = AppState::new();
    let _ = state.capture_interrupts.begin(generation);
    state
        .transition_recording_state(RecordingState::Starting)
        .unwrap();
    state
        .transition_recording_state(RecordingState::Recording)
        .unwrap();
    state.ptt_key_held.store(true, Ordering::SeqCst);
    state
        .active_custom_hold_bindings
        .lock()
        .unwrap()
        .insert(HOLD.into());
    state
}

fn post_roll_of(state: &AppState, generation: u64) -> Duration {
    post_roll(state, generation, STOP_POST_ROLL)
}

#[test]
fn a_binding_edit_during_a_hold_stops_that_take_with_zero_post_roll() {
    let state = held_take(7);
    assert_eq!(post_roll_of(&state, 7), STOP_POST_ROLL);

    assert_eq!(
        release_hold_binding_without_key_up(&state, HOLD, 7),
        Some(7)
    );
    assert_eq!(post_roll_of(&state, 7), Duration::ZERO);
    assert!(!state.ptt_key_held.load(Ordering::SeqCst));
    assert!(state.active_custom_hold_bindings.lock().unwrap().is_empty());
}

#[test]
fn a_binding_edit_keeps_the_take_while_another_hold_binding_is_held() {
    let state = held_take(7);
    state
        .active_custom_hold_bindings
        .lock()
        .unwrap()
        .insert("primary".into());

    assert_eq!(release_hold_binding_without_key_up(&state, HOLD, 7), None);
    assert_eq!(post_roll_of(&state, 7), STOP_POST_ROLL);
    assert!(state.ptt_key_held.load(Ordering::SeqCst));
}

#[test]
fn a_dead_key_source_stops_the_held_take_with_zero_post_roll() {
    let state = held_take(7);
    state.toggle_key_held.store(true, Ordering::SeqCst);

    assert_eq!(release_all_holds_without_key_up(&state, 7), Some(7));
    assert_eq!(post_roll_of(&state, 7), Duration::ZERO);
    assert!(state.active_custom_hold_bindings.lock().unwrap().is_empty());
    assert!(!state.toggle_key_held.load(Ordering::SeqCst));
    // The reset's synthetic key-up that follows finds nothing held.
    let mut holds = state.active_custom_hold_bindings.lock().unwrap();
    assert_eq!(
        hold_shortcut_transition(&mut holds, HOLD, KeyPhase::Released),
        CustomHoldTransition::Noop
    );
}

#[test]
fn a_hold_ended_while_its_take_starts_aborts_the_start() {
    let state = AppState::new();
    let _ = state.capture_interrupts.begin(7);
    state
        .transition_recording_state(RecordingState::Starting)
        .unwrap();
    state.ptt_key_held.store(true, Ordering::SeqCst);

    assert_eq!(release_all_holds_without_key_up(&state, 7), None);
    assert!(!state.capture_interrupts.is_active(7));
}

#[test]
fn a_stale_release_never_stops_a_newer_take() {
    let state = held_take(8);

    assert_eq!(release_all_holds_without_key_up(&state, 7), None);
    assert!(state.capture_interrupts.is_active(8));
    assert_eq!(post_roll_of(&state, 8), STOP_POST_ROLL);
}

#[test]
fn a_hold_already_released_by_the_user_is_left_alone() {
    let state = held_take(7);
    state.ptt_key_held.store(false, Ordering::SeqCst);

    assert_eq!(release_all_holds_without_key_up(&state, 7), None);
    assert!(state.capture_interrupts.is_active(7));
}
