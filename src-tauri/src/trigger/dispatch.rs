//! Route `keytrigger::TriggerEvent`s to the shared shortcut dispatch path.

use std::sync::atomic::{AtomicBool, Ordering};

use keytrigger::{KeyPhase, TriggerEvent};
use tauri::{AppHandle, Emitter, Manager};

use crate::commands::shortcuts::ShortcutAction;
use crate::state::app_state::AppState;

/// Set while a hotkey field in the main window is capturing keys: its presses
/// belong to the field, so recording shortcuts and Escape fire nothing.
static HOTKEY_CAPTURE: AtomicBool = AtomicBool::new(false);

pub(crate) fn set_hotkey_capture(active: bool) {
    HOTKEY_CAPTURE.store(active, Ordering::SeqCst);
}

/// A press a capturing field owns. Releases always pass, so a hold or a held
/// toggle key from before the capture still ends.
fn capture_owns(
    capturing: bool,
    id: &str,
    action: Option<ShortcutAction>,
    phase: KeyPhase,
) -> bool {
    capturing
        && phase == KeyPhase::Pressed
        && (matches!(id, "escape-cancel" | "island-escape-observer")
            || matches!(
                action,
                Some(
                    ShortcutAction::ToggleRecording
                        | ShortcutAction::HoldToRecord
                        | ShortcutAction::CancelRecording
                )
            ))
}

/// Invoked on the engine dispatcher thread for every emitted trigger event.
pub fn on_engine_event(app: &AppHandle, ev: TriggerEvent) {
    let capturing = HOTKEY_CAPTURE.load(Ordering::SeqCst);
    if ev.id == "island-escape-observer" {
        if capture_owns(capturing, &ev.id, None, ev.phase) {
            return;
        }
        if ev.phase == keytrigger::KeyPhase::Pressed {
            let _ = app.emit_to("pill", "island-escape", ());
        }
        return;
    }
    let app_state = app.state::<AppState>();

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
    log::debug!("keytrigger: trigger {} {:?}", ev.id, ev.phase);
    let Some(binding) = binding else {
        log::debug!("keytrigger: no engine binding for id {}", ev.id);
        return;
    };
    if capture_owns(capturing, &ev.id, Some(binding.action), ev.phase) {
        log::debug!("keytrigger: press left to the capturing hotkey field");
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
                crate::recording::escape_handler::EscapeSource::Hook,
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

    #[test]
    fn a_capturing_field_owns_recording_presses_and_escape() {
        for action in [
            ShortcutAction::ToggleRecording,
            ShortcutAction::HoldToRecord,
            ShortcutAction::CancelRecording,
        ] {
            assert!(capture_owns(
                true,
                "primary",
                Some(action),
                KeyPhase::Pressed
            ));
        }
        assert!(capture_owns(true, "escape-cancel", None, KeyPhase::Pressed));
        assert!(capture_owns(
            true,
            "island-escape-observer",
            None,
            KeyPhase::Pressed
        ));
    }

    #[test]
    fn releases_other_actions_and_idle_fields_pass() {
        assert!(!capture_owns(
            true,
            "primary",
            Some(ShortcutAction::HoldToRecord),
            KeyPhase::Released
        ));
        assert!(!capture_owns(
            true,
            "copy",
            Some(ShortcutAction::CopyLastTranscription),
            KeyPhase::Pressed
        ));
        assert!(!capture_owns(
            false,
            "primary",
            Some(ShortcutAction::ToggleRecording),
            KeyPhase::Pressed
        ));
        assert!(!capture_owns(
            false,
            "escape-cancel",
            None,
            KeyPhase::Pressed
        ));
    }
}
