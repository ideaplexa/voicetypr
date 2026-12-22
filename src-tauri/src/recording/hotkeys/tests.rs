mod send_on_stop {
    use super::super::note_queued_stop;
    use crate::insertion::send::{for_take, mark_send_take, pin_take, SendRequest, SendSkipped};
    use crate::recording::start_source::StartSource::{Hotkey, SendHotkey};
    use crate::writing::ContextHint;

    fn lifecycle() -> std::sync::MutexGuard<'static, ()> {
        crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// A take that started in `app`.
    fn take(app: &str, started_by_send: bool) -> u64 {
        let generation = crate::recording::queue::test_take().generation();
        let hint = ContextHint {
            app_name: Some(app.into()),
            ..ContextHint::default()
        };
        crate::recording::queue::set_hint(generation, hint);
        pin_take(generation, vec![]);
        if started_by_send {
            mark_send_take(generation);
        }
        generation
    }

    fn enter(app: &str) -> SendRequest {
        SendRequest::Enter {
            app_name: app.into(),
            matched_domain: None,
        }
    }

    #[test]
    fn started_and_stopped_with_the_normal_shortcut_never_sends() {
        let _lifecycle = lifecycle();
        let slack = take("Slack", false);
        note_queued_stop(Some(Hotkey), slack);
        assert_eq!(for_take(slack), SendRequest::Never);
    }

    #[test]
    fn started_normally_and_stopped_with_send_sends() {
        let _lifecycle = lifecycle();
        let slack = take("Slack", false);
        note_queued_stop(Some(SendHotkey), slack);
        assert_eq!(for_take(slack), enter("Slack"));
    }

    #[test]
    fn started_with_send_and_stopped_normally_still_sends() {
        let _lifecycle = lifecycle();
        let slack = take("Slack", true);
        note_queued_stop(Some(Hotkey), slack);
        assert_eq!(for_take(slack), enter("Slack"));
    }

    #[test]
    fn started_and_stopped_with_send_sends_once() {
        let _lifecycle = lifecycle();
        let slack = take("Slack", true);
        note_queued_stop(Some(SendHotkey), slack);
        assert_eq!(for_take(slack), enter("Slack"));
        assert_eq!(for_take(slack), SendRequest::Never);
    }

    #[test]
    fn a_send_stop_keeps_the_terminal_and_unknown_app_refusals() {
        let _lifecycle = lifecycle();
        let terminal = take("Terminal", false);
        note_queued_stop(Some(SendHotkey), terminal);
        assert_eq!(
            for_take(terminal),
            SendRequest::Refused(SendSkipped::Terminal)
        );
        let unknown = crate::recording::queue::test_take().generation();
        note_queued_stop(Some(SendHotkey), unknown);
        assert_eq!(
            for_take(unknown),
            SendRequest::Refused(SendSkipped::UnknownApp)
        );
    }

    #[test]
    fn a_send_stop_marks_only_the_take_it_stops() {
        let _lifecycle = lifecycle();
        let first = take("Slack", false);
        let second = take("Slack", false);
        note_queued_stop(Some(SendHotkey), second);
        assert_eq!(for_take(first), SendRequest::Never);
        assert_eq!(for_take(second), enter("Slack"));
    }
}

#[test]
fn a_press_seen_by_both_routes_toggles_once() {
    use super::{PressClaim, PressRoute};
    let start = std::time::Instant::now();
    let mut last = None;
    assert_eq!(
        super::claim_toggle_at(&mut last, start, PressRoute::Hook),
        PressClaim::Won
    );
    assert_ne!(
        super::claim_toggle_at(
            &mut last,
            start + std::time::Duration::from_millis(40),
            PressRoute::InWindow
        ),
        PressClaim::Won
    );
    assert_eq!(
        super::claim_toggle_at(
            &mut last,
            start + std::time::Duration::from_millis(340),
            PressRoute::Hook
        ),
        PressClaim::Won
    );
}

#[test]
fn the_other_routes_copy_of_a_press_is_silent_and_a_real_second_press_is_throttled() {
    use super::{PressClaim, PressRoute};
    let start = std::time::Instant::now();
    let at = |ms| start + std::time::Duration::from_millis(ms);
    for (first, second) in [
        (PressRoute::InWindow, PressRoute::Hook),
        (PressRoute::Hook, PressRoute::InWindow),
    ] {
        let mut last = None;
        assert_eq!(
            super::claim_toggle_at(&mut last, at(0), first),
            PressClaim::Won
        );
        assert_eq!(
            super::claim_toggle_at(&mut last, at(30), second),
            PressClaim::OtherRoute
        );
        assert_eq!(
            super::claim_toggle_at(&mut last, at(120), first),
            PressClaim::Repeat
        );
    }
}

#[test]
fn a_repeat_inside_the_window_takes_back_a_start_waiting_for_the_mic() {
    use super::{PressClaim, PressRoute};
    let state = crate::AppState::new();
    let start = std::time::Instant::now();
    let mut last = None;
    assert_eq!(
        super::claim_toggle_at(&mut last, start, PressRoute::Hook),
        PressClaim::Won
    );
    let waiting = state.pending_start.deferred().defer();
    let repeat = super::claim_toggle_at(
        &mut last,
        start + std::time::Duration::from_millis(120),
        PressRoute::Hook,
    );
    assert_eq!(repeat, PressClaim::Repeat);
    assert!(super::takes_back_waiting_start(&state, repeat));
    assert!(
        !state.pending_start.deferred().claim(waiting),
        "the mic never opens for the start the repeat took back"
    );

    let waiting = state.pending_start.deferred().defer();
    assert!(!super::takes_back_waiting_start(
        &state,
        PressClaim::OtherRoute
    ));
    assert!(state.pending_start.deferred().claim(waiting));
}

#[test]
fn a_repeat_while_the_last_take_finishes_says_so() {
    use crate::outcome::Ignored;
    for state in [RecordingState::Stopping, RecordingState::Transcribing] {
        assert_eq!(super::window_repeat_ignored(state), Ignored::StillFinishing);
    }
    for state in [RecordingState::Idle, RecordingState::Error] {
        assert_eq!(super::window_repeat_ignored(state), Ignored::Throttled);
    }
}

#[test]
fn only_a_stopped_take_that_is_not_done_counts_as_still_finishing() {
    for state in [RecordingState::Stopping, RecordingState::Transcribing] {
        assert!(super::still_finishing(state));
    }
    for state in [
        RecordingState::Idle,
        RecordingState::Error,
        RecordingState::Starting,
        RecordingState::Recording,
    ] {
        assert!(!super::still_finishing(state));
    }
}

#[test]
fn delayed_stop_yields_while_a_replacement_validates_and_after_it_begins() {
    use crate::recording::{secure_input::StartPermit, start_source::StartSource};
    let _lifecycle = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let state = crate::AppState::new();
    let a = crate::commands::audio::begin_recording_generation();
    let validating = state
        .pending_start
        .claim(
            &state,
            StartSource::Pointer,
            StartPermit::capture_state(&state),
        )
        .unwrap();
    assert!(!super::still_recording(&state, a));
    assert!(state.pending_start.cancel());
    drop(validating);
    let b = crate::commands::audio::begin_recording_generation();
    state
        .transition_recording_state(RecordingState::Starting)
        .unwrap();
    state
        .transition_recording_state(RecordingState::Recording)
        .unwrap();
    assert!(!super::still_recording(&state, a));
    assert!(super::still_recording(&state, b));
}

#[test]
fn optional_warm_sees_the_stop_after_consume_or_reclaim_before_dispatch() {
    let state = crate::AppState::new();
    assert!(!state.stop_intended(0));
    assert!(!super::request_hotkey_stop(&state, RecordingState::Idle, 6));
    assert!(!state.stop_intended(6));
    state
        .transition_recording_state(RecordingState::Starting)
        .unwrap();
    assert!(!super::request_hotkey_stop(
        &state,
        RecordingState::Starting,
        7
    ));
    let first = state.pending_stop_requested.lock().unwrap().unwrap();
    assert!(!super::request_hotkey_stop(
        &state,
        RecordingState::Starting,
        7
    ));
    assert_eq!(
        state.pending_stop_requested.lock().unwrap().take(),
        Some(first)
    );
    assert!(state.stop_intended(7));
    assert!(!state.stop_intended(8));

    state
        .transition_recording_state(RecordingState::Recording)
        .unwrap();
    assert!(super::request_hotkey_stop(
        &state,
        RecordingState::Starting,
        8
    ));
    assert!(state.pending_stop_requested.lock().unwrap().is_none());
    assert!(state.stop_intended(8));
    assert!(super::request_hotkey_stop(
        &state,
        RecordingState::Recording,
        9
    ));
    state.note_stop_intent(7, RecordingState::Recording);
    assert!(state.stop_intended(9));
    assert!(!state.stop_intended(10));
}

#[test]
fn a_window_stop_while_starting_is_queued_for_its_own_take_only() {
    let requested = std::sync::Mutex::new(None);
    assert!(!hotkey_stop_needs_dispatch(
        RecordingState::Starting,
        &requested,
        7,
        || RecordingState::Starting,
    ));
    assert_eq!(requested.lock().unwrap().map(|(owner, _)| owner), Some(7));
    // Once start has published Recording, the stop dispatches now instead.
    let requested = std::sync::Mutex::new(None);
    assert!(hotkey_stop_needs_dispatch(
        RecordingState::Recording,
        &requested,
        7,
        || RecordingState::Recording,
    ));
    assert!(requested.lock().unwrap().is_none());
}

use super::{
    claim_toggle_press, hotkey_stop_needs_dispatch, should_dispatch_custom_pressed_binding,
};
use crate::commands::shortcuts::ShortcutAction;
use crate::RecordingState;
use keytrigger::KeyPhase;
use std::{
    collections::HashSet,
    sync::atomic::{AtomicBool, Ordering},
};

#[test]
fn claim_toggle_press_blocks_repeats_until_release() {
    let held = AtomicBool::new(false);

    assert!(claim_toggle_press(&held));
    assert!(!claim_toggle_press(&held));

    held.store(false, Ordering::SeqCst);
    assert!(claim_toggle_press(&held));
}

#[test]
fn hotkey_release_reclaims_stop_after_start_consumed_empty_flag() {
    let requested = std::sync::Mutex::new(None);
    // Start published Recording and consumed the empty flag after the
    // hotkey captured Starting, but before it queued the release.
    assert!(requested.lock().unwrap().take().is_none());
    assert!(hotkey_stop_needs_dispatch(
        RecordingState::Starting,
        &requested,
        7,
        || {
            assert!(requested.lock().unwrap().is_some());
            RecordingState::Recording
        },
    ));
    assert!(requested.lock().unwrap().is_none());
}

#[test]
fn hotkey_release_leaves_queued_stop_for_start_to_consume() {
    let requested = std::sync::Mutex::new(None);
    assert!(!hotkey_stop_needs_dispatch(
        RecordingState::Starting,
        &requested,
        7,
        || RecordingState::Starting,
    ));
    assert!(requested
        .lock()
        .unwrap()
        .is_some_and(|(owner, _)| owner == 7));
}

#[test]
fn hotkey_release_does_not_dispatch_when_start_consumes_queued_stop() {
    let requested = std::sync::Mutex::new(None);
    assert!(!hotkey_stop_needs_dispatch(
        RecordingState::Starting,
        &requested,
        7,
        || {
            assert!(requested.lock().unwrap().take().is_some());
            RecordingState::Recording
        },
    ));
    assert!(requested.lock().unwrap().is_none());
}

#[test]
fn custom_toggle_release_clears_held_state_for_next_press() {
    let mut active_bindings = HashSet::new();
    let held = AtomicBool::new(false);
    let binding_id = "custom-toggle";

    assert!(should_dispatch_custom_pressed_binding(
        &mut active_bindings,
        binding_id,
        ShortcutAction::ToggleRecording,
        KeyPhase::Pressed,
    ));
    assert!(claim_toggle_press(&held));

    assert!(!should_dispatch_custom_pressed_binding(
        &mut active_bindings,
        binding_id,
        ShortcutAction::ToggleRecording,
        KeyPhase::Pressed,
    ));

    assert!(should_dispatch_custom_pressed_binding(
        &mut active_bindings,
        binding_id,
        ShortcutAction::ToggleRecording,
        KeyPhase::Released,
    ));
    held.store(false, Ordering::SeqCst);

    assert!(should_dispatch_custom_pressed_binding(
        &mut active_bindings,
        binding_id,
        ShortcutAction::ToggleRecording,
        KeyPhase::Pressed,
    ));
    assert!(claim_toggle_press(&held));
}

#[test]
fn dictate_and_send_release_clears_its_held_state_like_the_toggle() {
    let mut active_bindings = HashSet::new();
    let binding_id = "send";
    assert!(should_dispatch_custom_pressed_binding(
        &mut active_bindings,
        binding_id,
        ShortcutAction::DictateAndSend,
        KeyPhase::Pressed,
    ));
    assert!(should_dispatch_custom_pressed_binding(
        &mut active_bindings,
        binding_id,
        ShortcutAction::DictateAndSend,
        KeyPhase::Released,
    ));
}
