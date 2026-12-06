//! A hold that ends without the user's key-up stops only the take it started,
//! with no post-roll.

use super::*;
use crate::audio::recorder::STOP_POST_ROLL;
use crate::recording::secure_input::post_roll;
use std::time::Duration;

const HOLD: &str = "custom-hold";

/// Take `generation` in `state`, started by a key the user is holding when
/// `by_hold`, otherwise by the pointer or tray.
fn take(generation: u64, by_hold: bool) -> AppState {
    let state = AppState::new();
    let _ = state.capture_interrupts.begin(generation);
    state
        .transition_recording_state(RecordingState::Starting)
        .unwrap();
    state
        .transition_recording_state(RecordingState::Recording)
        .unwrap();
    if by_hold {
        *state.hold_take.lock().unwrap() = Some(generation);
    }
    press(&state);
    state
}

fn press(state: &AppState) {
    state.ptt_key_held.store(true, Ordering::SeqCst);
    state
        .active_custom_hold_bindings
        .lock()
        .unwrap()
        .insert(HOLD.into());
}

fn post_roll_of(state: &AppState, generation: u64) -> Duration {
    post_roll(state, generation, STOP_POST_ROLL)
}

#[test]
fn a_binding_edit_during_a_hold_stops_that_take_with_zero_post_roll() {
    let state = take(7, true);
    assert_eq!(post_roll_of(&state, 7), STOP_POST_ROLL);

    assert_eq!(release_hold_binding_without_key_up(&state, HOLD), Some(7));
    assert_eq!(post_roll_of(&state, 7), Duration::ZERO);
    assert!(!state.ptt_key_held.load(Ordering::SeqCst));
    assert!(state.active_custom_hold_bindings.lock().unwrap().is_empty());
}

#[test]
fn a_binding_edit_keeps_the_take_while_another_hold_binding_is_held() {
    let state = take(7, true);
    state
        .active_custom_hold_bindings
        .lock()
        .unwrap()
        .insert("primary".into());

    assert_eq!(release_hold_binding_without_key_up(&state, HOLD), None);
    assert_eq!(post_roll_of(&state, 7), STOP_POST_ROLL);
    assert!(state.ptt_key_held.load(Ordering::SeqCst));
}

#[test]
fn lost_key_ups_stop_the_held_take_with_zero_post_roll() {
    let state = take(7, true);
    state.toggle_key_held.store(true, Ordering::SeqCst);

    assert_eq!(release_all_holds_without_key_up(&state), Some(7));
    assert_eq!(post_roll_of(&state, 7), Duration::ZERO);
    assert!(!state.toggle_key_held.load(Ordering::SeqCst));
    // The engine's reset releases that follow find nothing held.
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
    *state.hold_take.lock().unwrap() = Some(7);
    press(&state);

    assert_eq!(release_all_holds_without_key_up(&state), None);
    assert!(!state.capture_interrupts.is_active(7));
}

#[test]
fn a_take_the_hold_did_not_start_is_never_stopped() {
    // A key held during a pointer or tray take, or after its own take was
    // cancelled and another one started.
    let state = take(8, false);
    *state.hold_take.lock().unwrap() = Some(7);

    assert_eq!(release_all_holds_without_key_up(&state), None);
    assert!(state.capture_interrupts.is_active(8));
    assert_eq!(post_roll_of(&state, 8), STOP_POST_ROLL);
}

#[test]
fn a_hold_already_released_by_the_user_is_left_alone() {
    let state = take(7, true);
    state.ptt_key_held.store(false, Ordering::SeqCst);

    assert_eq!(release_all_holds_without_key_up(&state), None);
    assert!(state.capture_interrupts.is_active(7));
}

#[test]
fn a_press_whose_binding_is_retired_before_it_is_marked_held_starts_nothing() {
    let state = AppState::new();
    // The press is admitted under the hold lock...
    let admitted = {
        let mut holds = state.active_custom_hold_bindings.lock().unwrap();
        hold_shortcut_transition(&mut holds, HOLD, KeyPhase::Pressed);
        state.hold_epoch.load(Ordering::SeqCst)
    };
    // ...then a save retires its binding before it marks the key held.
    assert_eq!(release_hold_binding_without_key_up(&state, HOLD), None);

    assert!(!hold_press_admitted(&state, Some(admitted)));
    assert!(!state.ptt_key_held.load(Ordering::SeqCst));
    // Without a retirement in between, the press holds.
    let fresh = state.hold_epoch.load(Ordering::SeqCst);
    assert!(hold_press_admitted(&state, Some(fresh)));
}
