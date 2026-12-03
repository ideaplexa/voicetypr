//! Route `keytrigger::TriggerEvent`s to the shared shortcut dispatch path.

use std::time::{Duration, Instant};

use keytrigger::{KeyPhase, TriggerEvent};
use tauri::{AppHandle, Emitter, Manager};

use crate::commands::shortcuts::ShortcutAction;
use crate::state::app_state::AppState;

/// How long one arm of the setup hotkey check lasts. The hotkey step re-arms
/// while it waits, so a disarm that never arrives cannot keep recording blocked.
pub const HOTKEY_CHECK_TTL: Duration = Duration::from_secs(120);

/// While the setup hotkey check is armed, a recording shortcut is reported to
/// the hotkey step instead of being run, so the check never records.
fn hotkey_check_claims(action: ShortcutAction, armed_at: Option<Instant>, now: Instant) -> bool {
    matches!(
        action,
        ShortcutAction::ToggleRecording | ShortcutAction::HoldToRecord
    ) && armed_at.is_some_and(|at| now.saturating_duration_since(at) < HOTKEY_CHECK_TTL)
}

/// Invoked on the engine dispatcher thread for every emitted trigger event.
pub fn on_engine_event(app: &AppHandle, ev: TriggerEvent) {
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
    let Some(binding) = binding else {
        log::debug!("keytrigger: no engine binding for id {}", ev.id);
        return;
    };

    let armed_at = app_state
        .hotkey_check_armed_at
        .lock()
        .map(|guard| *guard)
        .unwrap_or(None);
    if hotkey_check_claims(binding.action, armed_at, Instant::now()) {
        if ev.phase == KeyPhase::Pressed {
            log::info!("keytrigger: hotkey check heard the recording shortcut");
            let _ = app.emit_to("main", "hotkey-check-heard", ());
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

    #[test]
    fn armed_check_hears_recording_shortcuts_instead_of_recording() {
        let now = Instant::now();
        assert!(hotkey_check_claims(
            ShortcutAction::ToggleRecording,
            Some(now),
            now
        ));
        assert!(hotkey_check_claims(
            ShortcutAction::HoldToRecord,
            Some(now),
            now
        ));
    }

    #[test]
    fn unarmed_or_expired_check_leaves_recording_alone() {
        let now = Instant::now();
        assert!(!hotkey_check_claims(
            ShortcutAction::ToggleRecording,
            None,
            now
        ));
        let later = now + HOTKEY_CHECK_TTL;
        assert!(!hotkey_check_claims(
            ShortcutAction::ToggleRecording,
            Some(now),
            later
        ));
    }

    #[test]
    fn armed_check_never_claims_other_shortcuts() {
        let now = Instant::now();
        assert!(!hotkey_check_claims(
            ShortcutAction::CancelRecording,
            Some(now),
            now
        ));
    }
}
