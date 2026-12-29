mod dispatch;
mod hold;
mod hybrid;
pub(crate) use hybrid::{in_window_hybrid, retire_hybrid, settle_hybrid, HybridPress};
mod shared;
mod toggle;

use crate::recording::{deferred_start, onboarding_try, queue, secure_input, start_source};

pub(crate) use dispatch::dispatch_action;
#[cfg(test)]
pub(crate) use hold::release_all_holds_without_key_up;
pub(crate) use hold::{
    end_hold_without_key_up, first_try_owns_hold, key_ups_lost,
    release_hold_binding_without_key_up, stop_take_without_post_roll,
};
pub(crate) use shared::{
    claim_toggle_window, defer_window_stop, window_repeat_ignored, LastTogglePress, PressClaim,
    PressRoute,
};

#[cfg(test)]
use crate::commands::shortcuts::{
    hold_shortcut_transition, CustomHoldTransition, ShortcutAction, ShortcutTrigger,
};
#[cfg(test)]
use crate::{AppState, RecordingState};
#[cfg(test)]
use dispatch::{shortcut_cancel_target, should_dispatch_custom_pressed_binding};
#[cfg(test)]
use hold::{
    end_hold_locked, finish_ended_hold, hold_press_admitted, hold_transition, ptt_route,
    released_hold_take, EndedHold, PttRoute,
};
#[cfg(test)]
use keytrigger::KeyPhase;
#[cfg(test)]
use shared::{
    claim_toggle_at, claim_toggle_press, hotkey_stop_needs_dispatch, note_queued_stop,
    request_hotkey_stop, still_finishing, still_recording,
};
#[cfg(test)]
use std::sync::atomic::Ordering;
#[cfg(test)]
use toggle::takes_back_waiting_start;

#[cfg(test)]
#[path = "hotkeys/hold_release_tests.rs"]
mod hold_release_tests;

#[cfg(test)]
mod tests;
