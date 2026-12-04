//! Route `keytrigger::TriggerEvent`s to the shared shortcut dispatch path.

use std::collections::HashSet;
use std::time::Duration;

use keytrigger::{KeyPhase, TriggerEvent};
use tauri::{AppHandle, Emitter, Manager};

use crate::commands::shortcuts::ShortcutAction;
use crate::state::app_state::AppState;
use crate::trigger::EngineBinding;

/// How long one arm of the setup hotkey check lasts. The hotkey step re-arms
/// while it waits, so a disarm that never arrives cannot keep recording blocked.
pub const HOTKEY_CHECK_TTL: Duration = Duration::from_secs(120);

/// Whether the setup hotkey check takes this event instead of the recorder.
///
/// A recording press is taken only while the check is armed, and its release
/// follows the press: a recording that started before arming still stops, and
/// a press the check heard never reaches the recorder, whenever the arm flips.
fn hotkey_check_takes(
    action: ShortcutAction,
    phase: KeyPhase,
    id: &str,
    armed: bool,
    claimed: &mut HashSet<String>,
) -> bool {
    if !matches!(
        action,
        ShortcutAction::ToggleRecording | ShortcutAction::HoldToRecord
    ) {
        return false;
    }
    match phase {
        KeyPhase::Pressed => {
            if armed {
                claimed.insert(id.to_string());
            }
            armed
        }
        KeyPhase::Released => claimed.remove(id),
    }
}

/// A binding removed or changed while the check held its press will never send
/// that release through the same binding, so its claim must not outlive it: a
/// restored binding with the same id would otherwise lose its next release.
pub(crate) fn forget_retired_claims(claimed: &mut HashSet<String>, retired: &[EngineBinding]) {
    for binding in retired {
        claimed.remove(&binding.id);
    }
}

/// Armed means a fresh arm from the setup window while that window is on screen,
/// so closing setup to the tray gives the shortcut back to the recorder.
fn hotkey_check_armed(app: &AppHandle, app_state: &AppState) -> bool {
    let fresh = app_state
        .hotkey_check_armed_at
        .lock()
        .map(|guard| guard.is_some_and(|at| at.elapsed() < HOTKEY_CHECK_TTL))
        .unwrap_or(false);
    fresh
        && app
            .get_webview_window("main")
            .and_then(|window| window.is_visible().ok())
            .unwrap_or(false)
}

/// Invoked on the engine dispatcher thread for every emitted trigger event.
pub fn on_engine_event(app: &AppHandle, ev: TriggerEvent) {
    let app_state = app.state::<AppState>();

    if ev.phase == KeyPhase::Released {
        let held_by_check = app_state
            .hotkey_check_claimed
            .lock()
            .map(|mut claimed| claimed.remove(&ev.id))
            .unwrap_or(false);
        if held_by_check {
            return;
        }
    }

    let binding = match app_state.engine_bindings.lock() {
        Ok(guard) => guard.iter().find(|b| b.id == ev.id).cloned(),
        Err(error) => {
            log::error!("keytrigger: engine_bindings lock poisoned: {}", error);
            return;
        }
    };

    // Transient window: the matcher may emit a synthetic Released for a binding
    // the app map no longer holds (it was just removed). The removal path
    // already released it, so this is safe to ignore.
    let Some(binding) = binding else {
        log::debug!("keytrigger: no engine binding for id {}", ev.id);
        return;
    };

    let armed = ev.phase == KeyPhase::Pressed && hotkey_check_armed(app, &app_state);
    let taken = match app_state.hotkey_check_claimed.lock() {
        Ok(mut claimed) => {
            hotkey_check_takes(binding.action, ev.phase, &binding.id, armed, &mut claimed)
        }
        Err(_) => false,
    };
    if taken {
        if ev.phase == KeyPhase::Pressed {
            log::info!("keytrigger: hotkey check heard a recording shortcut");
            let _ = app.emit_to("main", "hotkey-check-heard", binding.id.clone());
        }
        return;
    }

    if ev.id == "escape-cancel" {
        let app_handle = app.clone();
        tauri::async_runtime::spawn(async move {
            let app_state = app_handle.state::<AppState>();
            crate::recording::escape_handler::handle_escape_key_press(
                &app_state,
                &app_handle,
                ev.phase,
            )
            .await;
        });
        return;
    }

    crate::recording::hotkeys::dispatch_action(
        app,
        app_state.inner(),
        &binding.id,
        binding.action,
        binding.trigger,
        ev.phase,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::shortcuts::ShortcutTrigger;

    const TOGGLE: ShortcutAction = ShortcutAction::ToggleRecording;
    const HOLD: ShortcutAction = ShortcutAction::HoldToRecord;

    #[test]
    fn armed_check_takes_the_whole_press_so_nothing_records() {
        for action in [TOGGLE, HOLD] {
            let mut claimed = HashSet::new();
            assert!(hotkey_check_takes(
                action,
                KeyPhase::Pressed,
                "primary",
                true,
                &mut claimed
            ));
            assert!(hotkey_check_takes(
                action,
                KeyPhase::Released,
                "primary",
                false,
                &mut claimed
            ));
            assert!(claimed.is_empty());
        }
    }

    #[test]
    fn release_of_a_press_from_before_arming_still_reaches_the_recorder() {
        for action in [TOGGLE, HOLD] {
            let mut claimed = HashSet::new();
            assert!(!hotkey_check_takes(
                action,
                KeyPhase::Pressed,
                "primary",
                false,
                &mut claimed
            ));
            assert!(!hotkey_check_takes(
                action,
                KeyPhase::Released,
                "primary",
                true,
                &mut claimed
            ));
        }
    }

    #[test]
    fn release_of_a_heard_press_stays_with_the_check_after_disarming() {
        for action in [TOGGLE, HOLD] {
            let mut claimed = HashSet::new();
            assert!(hotkey_check_takes(
                action,
                KeyPhase::Pressed,
                "primary",
                true,
                &mut claimed
            ));
            assert!(hotkey_check_takes(
                action,
                KeyPhase::Released,
                "primary",
                false,
                &mut claimed
            ));
        }
    }

    #[test]
    fn unarmed_check_leaves_recording_alone() {
        let mut claimed = HashSet::new();
        assert!(!hotkey_check_takes(
            TOGGLE,
            KeyPhase::Pressed,
            "primary",
            false,
            &mut claimed
        ));
        assert!(!hotkey_check_takes(
            TOGGLE,
            KeyPhase::Released,
            "primary",
            false,
            &mut claimed
        ));
    }

    #[test]
    fn retired_claim_leaves_the_restored_bindings_next_press_with_the_recorder() {
        let id = "onboarding-primary-hold";
        let mut claimed = HashSet::new();
        assert!(hotkey_check_takes(
            HOLD,
            KeyPhase::Pressed,
            id,
            true,
            &mut claimed
        ));
        let retired = EngineBinding {
            id: id.to_string(),
            action: HOLD,
            trigger: ShortcutTrigger::Hold,
        };
        forget_retired_claims(&mut claimed, &[retired]);
        assert!(!hotkey_check_takes(
            HOLD,
            KeyPhase::Pressed,
            id,
            false,
            &mut claimed
        ));
        assert!(!hotkey_check_takes(
            HOLD,
            KeyPhase::Released,
            id,
            false,
            &mut claimed
        ));
    }

    #[test]
    fn armed_check_never_takes_other_shortcuts() {
        let mut claimed = HashSet::new();
        let cancel = ShortcutAction::CancelRecording;
        assert!(!hotkey_check_takes(
            cancel,
            KeyPhase::Pressed,
            "escape-cancel",
            true,
            &mut claimed
        ));
    }
}
