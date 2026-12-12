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
fn a_real_release_only_stops_the_take_published_by_its_hold() {
    let _lifecycle = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let current = crate::commands::audio::begin_recording_generation();
    for owned in [None, Some(current.wrapping_sub(1)), Some(current)] {
        let state = take(current, false);
        *state.hold_take.lock().unwrap() = owned;
        assert_eq!(
            released_hold_take(&state),
            (owned == Some(current)).then_some((current, RecordingState::Recording))
        );
        assert!(!state.ptt_key_held.load(Ordering::SeqCst));
        assert_eq!(released_hold_take(&state), None);
        assert_eq!(post_roll_of(&state, current), STOP_POST_ROLL);
    }
}

#[test]
fn a_real_release_before_publication_cannot_borrow_the_next_press() {
    use crate::recording::{secure_input::StartPermit, start_source::StartSource};
    let state = AppState::new();
    install(&state, HOLD);
    let (_, a) = hold_transition(&state, HOLD, KeyPhase::Pressed);
    assert!(hold_press_admitted(&state, Some(a)));
    let old = StartPermit::capture_state(&state).for_hold(Some(a));
    assert_eq!(
        hold_transition(&state, HOLD, KeyPhase::Released).0,
        CustomHoldTransition::Stop
    );
    assert_eq!(released_hold_take(&state), None);
    let (_, b) = hold_transition(&state, HOLD, KeyPhase::Pressed);
    assert!(hold_press_admitted(&state, Some(b)));
    assert!(state
        .pending_start
        .claim(&state, StartSource::HoldHotkey, old)
        .is_none());
    let fresh = StartPermit::capture_state(&state).for_hold(Some(b));
    assert!(state
        .pending_start
        .claim(&state, StartSource::HoldHotkey, fresh)
        .is_some());
}

#[test]
fn a_hold_already_released_by_the_user_is_left_alone() {
    let state = take(7, true);
    state.ptt_key_held.store(false, Ordering::SeqCst);

    assert_eq!(release_all_holds_without_key_up(&state), None);
    assert!(state.capture_interrupts.is_active(7));
}

fn install(state: &AppState, id: &str) {
    state
        .engine_bindings
        .lock()
        .unwrap()
        .push(crate::trigger::EngineBinding {
            id: id.into(),
            engine_id: id.into(),
            action: ShortcutAction::HoldToRecord,
            trigger: ShortcutTrigger::Hold,
            key: keytrigger::Trigger::SingleKey {
                key: keytrigger::KeySpec::Named(keytrigger::NamedKey::F13),
            },
        });
}

#[test]
fn a_press_whose_binding_is_retired_before_it_is_marked_held_starts_nothing() {
    let state = AppState::new();
    install(&state, HOLD);
    // The press is admitted under the hold lock...
    let (transition, admitted) = hold_transition(&state, HOLD, KeyPhase::Pressed);
    assert_eq!(transition, CustomHoldTransition::Start);
    // ...then a save retires its binding before it marks the key held.
    assert_eq!(release_hold_binding_without_key_up(&state, HOLD), None);

    assert!(!hold_press_admitted(&state, Some(admitted)));
    assert!(!state.ptt_key_held.load(Ordering::SeqCst));
    // Without a retirement in between, a press holds.
    let (_, fresh) = hold_transition(&state, HOLD, KeyPhase::Pressed);
    assert!(hold_press_admitted(&state, Some(fresh)));
}

#[test]
fn a_press_looked_up_before_its_binding_was_removed_is_not_admitted() {
    let state = AppState::new();
    // The engine resolved the press from the old map; the save has since
    // swapped the map without it.
    assert_eq!(
        hold_transition(&state, HOLD, KeyPhase::Pressed).0,
        CustomHoldTransition::Noop
    );
    assert!(state.active_custom_hold_bindings.lock().unwrap().is_empty());
}

#[test]
fn ending_one_hold_never_touches_a_hold_that_joins_afterwards() {
    let state = take(7, true);
    install(&state, "other-hold");
    // Hold A's end is captured under the hold lock...
    let ended = {
        let mut holds = state.active_custom_hold_bindings.lock().unwrap();
        holds.clear();
        end_hold_locked(&state)
    };
    assert_eq!(
        ended,
        EndedHold {
            held: true,
            take: Some(7)
        }
    );
    // ...then hold B is pressed and its own take is published.
    let (_, epoch) = hold_transition(&state, "other-hold", KeyPhase::Pressed);
    assert!(hold_press_admitted(&state, Some(epoch)));
    let _ = state.capture_interrupts.begin(8);
    *state.hold_take.lock().unwrap() = Some(8);

    assert_eq!(finish_ended_hold(&state, ended), None);
    assert!(state.ptt_key_held.load(Ordering::SeqCst));
    assert_eq!(*state.hold_take.lock().unwrap(), Some(8));
    assert!(state.capture_interrupts.is_active(8));
}

#[test]
fn a_press_from_a_binding_moved_to_another_key_is_not_admitted() {
    let state = AppState::new();
    // The save moved the hold to another key: same id, new engine id. The
    // old matcher's press arrives afterwards.
    install(&state, "custom#2");
    assert_eq!(
        hold_transition(&state, "custom#1", KeyPhase::Pressed).0,
        CustomHoldTransition::Noop
    );
    assert_eq!(
        hold_transition(&state, "custom#2", KeyPhase::Pressed).0,
        CustomHoldTransition::Start
    );
}

#[test]
fn a_queued_start_of_a_retired_hold_never_borrows_the_next_holds_latch() {
    use crate::recording::{secure_input::StartPermit, start_source::StartSource};
    let state = AppState::new();
    install(&state, HOLD);
    install(&state, "other-hold");
    let (_, a) = hold_transition(&state, HOLD, KeyPhase::Pressed);
    assert!(hold_press_admitted(&state, Some(a)));
    let a_permit = StartPermit::capture_state(&state).for_hold(Some(a));
    // A's start is queued; A is retired before it runs, then B is pressed.
    assert_eq!(release_hold_binding_without_key_up(&state, HOLD), None);
    let (_, b) = hold_transition(&state, "other-hold", KeyPhase::Pressed);
    assert!(hold_press_admitted(&state, Some(b)));

    assert!(state
        .pending_start
        .claim(&state, StartSource::HoldHotkey, a_permit)
        .is_none());
    let b_permit = StartPermit::capture_state(&state).for_hold(Some(b));
    assert!(state
        .pending_start
        .claim(&state, StartSource::HoldHotkey, b_permit)
        .is_some());
}

#[test]
fn a_validating_start_of_a_retired_hold_is_cancelled_even_if_another_hold_is_held() {
    use crate::recording::{secure_input::StartPermit, start_source::StartSource};
    let state = AppState::new();
    let epoch = state.hold_epoch.load(Ordering::SeqCst);
    state.ptt_key_held.store(true, Ordering::SeqCst);
    let request = state
        .pending_start
        .claim(
            &state,
            StartSource::HoldHotkey,
            StartPermit::capture_state(&state).for_hold(Some(epoch)),
        )
        .unwrap();
    // The hold is retired and another hold has re-latched before the
    // retirement reaches the pending start.
    state.hold_epoch.fetch_add(1, Ordering::SeqCst);
    assert!(state.pending_start.cancel_released_hold(&state));
    assert!(!state.pending_start.cancel_released_hold(&state));
    drop(request);
}

/// MOI-1249: a gap in the key stream (the Windows hook reinstalling, or input
/// on the secure desktop) reports lost key-ups; a hold start still validating
/// then never opens the mic, and a pointer start is left to finish.
#[test]
fn lost_key_ups_cancel_a_hold_start_that_is_still_validating() {
    use crate::recording::{secure_input::StartPermit, start_source::StartSource};
    let state = AppState::new();
    install(&state, HOLD);
    let (_, epoch) = hold_transition(&state, HOLD, KeyPhase::Pressed);
    assert!(hold_press_admitted(&state, Some(epoch)));
    let permit = StartPermit::capture_state(&state).for_hold(Some(epoch));
    let validating = state
        .pending_start
        .claim(&state, StartSource::HoldHotkey, permit)
        .expect("claimed");

    assert_eq!(release_all_holds_without_key_up(&state), None);

    assert!(!permit.is_current_state(&state));
    assert!(!state.pending_start.cancel_released_hold(&state));
    drop(validating);
    let pointer = state
        .pending_start
        .claim(
            &state,
            StartSource::Pointer,
            StartPermit::capture_state(&state),
        )
        .expect("the slot is free");
    assert_eq!(release_all_holds_without_key_up(&state), None);
    assert!(
        state.pending_start.cancel(),
        "the pointer start is still pending"
    );
    drop(pointer);
}

#[test]
fn a_hold_the_recorder_took_stops_on_release_with_the_first_try_in_front() {
    // Held in another app, then setup's First try came in front before the key-up.
    let state = AppState::new();
    assert_eq!(
        ptt_route(&state, false, KeyPhase::Pressed),
        PttRoute::Recorder
    );
    assert!(hold_press_admitted(&state, None));

    assert_eq!(
        ptt_route(&state, true, KeyPhase::Released),
        PttRoute::Recorder
    );
    assert!(!first_try_owns_hold(&state, true));
}

#[test]
fn the_first_try_keeps_the_release_of_the_press_it_took() {
    let state = AppState::new();
    assert_eq!(
        ptt_route(&state, true, KeyPhase::Pressed),
        PttRoute::FirstTry
    );
    assert_eq!(
        ptt_route(&state, true, KeyPhase::Released),
        PttRoute::FirstTry
    );
    assert!(first_try_owns_hold(&state, true));
}

#[test]
fn a_second_press_inside_the_toggle_window_is_dropped_with_the_first_try_in_front() {
    let state = AppState::new();
    assert_eq!(
        ptt_route(&state, true, KeyPhase::Pressed),
        PttRoute::FirstTry
    );
    assert_eq!(
        ptt_route(&state, true, KeyPhase::Pressed),
        PttRoute::Dropped
    );
}

#[test]
fn custom_cancel_retires_the_wait_or_validation_before_dispatch() {
    use crate::recording::{secure_input::StartPermit, start_source::StartSource};
    let state = AppState::new();
    let pending = &state.pending_start;
    let waiting = pending.deferred().defer();
    assert_eq!(shortcut_cancel_target(&state), None);
    assert!(!pending.deferred().claim(waiting));

    let validating = pending
        .claim(
            &state,
            StartSource::Hotkey,
            StartPermit::capture_state(&state),
        )
        .unwrap();
    assert_eq!(shortcut_cancel_target(&state), None);
    let next = pending
        .claim(
            &state,
            StartSource::Pointer,
            StartPermit::capture_state(&state),
        )
        .unwrap();
    drop(validating);
    assert!(pending.cancel());
    drop(next);
}

#[test]
fn cancelling_a_queued_hold_prevents_it_from_claiming_after_cancel() {
    use crate::recording::{secure_input::StartPermit, start_source::StartSource};
    let state = AppState::new();
    install(&state, HOLD);
    let (_, epoch) = hold_transition(&state, HOLD, KeyPhase::Pressed);
    assert!(hold_press_admitted(&state, Some(epoch)));
    let permit = StartPermit::capture_state(&state).for_hold(Some(epoch));
    assert_eq!(shortcut_cancel_target(&state), None);
    assert!(!state.ptt_key_held.load(Ordering::SeqCst));
    assert!(state
        .pending_start
        .claim(&state, StartSource::HoldHotkey, permit)
        .is_none());
}

#[test]
fn a_hold_that_lost_to_a_validating_toggle_does_not_swallow_cancel() {
    use crate::recording::{secure_input::StartPermit, start_source::StartSource};
    let state = AppState::new();
    let permit = StartPermit::capture_state(&state);
    let _toggle = state
        .pending_start
        .claim(&state, StartSource::Hotkey, permit)
        .unwrap();
    assert!(hold_press_admitted(&state, None));
    assert!(state
        .pending_start
        .claim(&state, StartSource::HoldHotkey, permit)
        .is_none());
    assert_eq!(shortcut_cancel_target(&state), None);
    assert!(!state.pending_start.cancel());
}

#[test]
fn a_cancel_of_a_finishing_take_spares_a_validating_hold() {
    use crate::recording::{secure_input::StartPermit, start_source::StartSource};
    let state = AppState::new();
    for phase in [
        RecordingState::Starting,
        RecordingState::Recording,
        RecordingState::Stopping,
        RecordingState::Transcribing,
    ] {
        state.transition_recording_state(phase).unwrap();
    }
    install(&state, HOLD);
    let (_, epoch) = hold_transition(&state, HOLD, KeyPhase::Pressed);
    assert!(hold_press_admitted(&state, Some(epoch)));
    let permit = StartPermit::capture_state(&state).for_hold(Some(epoch));
    let _request = state
        .pending_start
        .claim(&state, StartSource::HoldHotkey, permit)
        .unwrap();
    assert!(shortcut_cancel_target(&state).is_some());
    assert!(permit.is_current_state(&state));
    assert!(state.pending_start.cancel());
}
