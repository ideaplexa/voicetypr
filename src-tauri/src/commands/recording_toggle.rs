use crate::recording::{start_source::StartSource, toggle::ToggleRoute};
use tauri::AppHandle;

/// Frontend toggles route through the backend so a pending start is cancelled
/// before the state is read; `start_recording` keeps its idempotent semantics.
#[tauri::command]
pub async fn toggle_recording(
    app: AppHandle,
    source: Option<StartSource>,
) -> Result<ToggleRoute, String> {
    let source = source.unwrap_or_default();
    // Only the main window's in-app hotkey fallback sends Hotkey here.
    if source == StartSource::Hotkey {
        use tauri::Manager;
        let state = app.state::<crate::AppState>();
        if crate::recording::hotkeys::in_window_hybrid(&app, keytrigger::KeyPhase::Pressed) {
            return Ok(ToggleRoute::NoChange);
        }
        match crate::recording::hotkeys::claim_toggle_window(
            &state,
            crate::recording::hotkeys::PressRoute::InWindow,
        ) {
            crate::recording::hotkeys::PressClaim::Won => {}
            crate::recording::hotkeys::PressClaim::Repeat
                if !crate::recording::onboarding_try::step_in_front(&app) =>
            {
                // A repeat still takes back a start waiting for the mic.
                if state.pending_start.deferred().cancel() {
                    return Ok(ToggleRoute::CancelledPendingStart);
                }
                if !crate::recording::hotkeys::defer_window_stop(&app, &state, None)
                    && crate::recording::hotkeys::window_repeat_ignored(state.get_current_state())
                        == crate::outcome::Ignored::StillFinishing
                {
                    crate::outcome::present_now(
                        &app,
                        crate::outcome::Outcome::Ignored(crate::outcome::Ignored::StillFinishing),
                    );
                }
                return Ok(ToggleRoute::NoChange);
            }
            _ => {
                log::info!("Toggle: in-app hotkey ignored; this press was already handled");
                return Ok(ToggleRoute::NoChange);
            }
        }
        if crate::recording::onboarding_try::claim_hotkey(&app, keytrigger::KeyPhase::Pressed) {
            return Ok(ToggleRoute::NoChange);
        }
        log::info!("Toggle: in-app hotkey fallback");
    }
    crate::recording::toggle::toggle_recording(app, source).await
}

/// The main window's shortcut release on Windows, where the low-level hook is
/// blind while our window has focus: it ends a First try held to talk.
#[tauri::command]
pub fn in_app_hotkey_released(app: AppHandle) {
    if !crate::recording::hotkeys::in_window_hybrid(&app, keytrigger::KeyPhase::Released) {
        crate::recording::onboarding_try::claim_hotkey(&app, keytrigger::KeyPhase::Released);
    }
}

/// The main window's Esc on Windows, where the low-level hook is blind while
/// our window has focus. Shares the double-press cancel with the hook.
#[tauri::command]
pub async fn in_app_escape(app: AppHandle) {
    use tauri::Manager;
    let state = app.state::<crate::AppState>();
    crate::recording::escape_handler::handle_escape_key_press(
        &state,
        &app,
        keytrigger::KeyPhase::Pressed,
        crate::recording::escape_handler::EscapeSource::InApp,
    )
    .await;
}
