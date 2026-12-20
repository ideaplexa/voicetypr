use std::collections::HashSet;

use tauri::{AppHandle, Manager};

use crate::AppState;

/// Rebuild after a shortcut save without orphaning a key that is still held.
/// The rebuild ends holds of removed or changed bindings itself; a hold of an
/// unchanged binding keeps its owner, so the user's key-up still stops the
/// take normally. Owners of ids no longer installed are dropped, and a live
/// hold left with none ends without its key-up.
pub(super) fn rebuild_after_shortcut_save<
    R: crate::commands::recording_runtime::RecordingRuntime,
>(
    app: &AppHandle<R>,
) {
    crate::trigger::engine_host::rebuild_engine_bindings(app);
    let app_state = app.state::<AppState>();
    if let Some(take) = forget_uninstalled_shortcut_owners(&app_state) {
        if let Some(app) = R::native(app) {
            crate::recording::hotkeys::stop_take_without_post_roll(app, take);
        }
    }
}

/// Drops hold and press owners whose binding is no longer installed. When that
/// leaves a live hold with no owner, it ends as [`end_hold_without_key_up`]
/// says and the take to stop is returned.
///
/// [`end_hold_without_key_up`]: crate::recording::hotkeys::end_hold_without_key_up
fn forget_uninstalled_shortcut_owners(app_state: &AppState) -> Option<u64> {
    let installed = |app_state: &AppState| -> HashSet<String> {
        app_state
            .engine_bindings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|binding| binding.engine_id.clone())
            .collect()
    };
    let pressed = installed(app_state);
    app_state
        .active_custom_pressed_bindings
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|id| pressed.contains(id));
    // Read the live map under the hold lock: a newer save's hold is never
    // judged against this save's bindings.
    crate::recording::hotkeys::end_hold_without_key_up(app_state, |holds| {
        let installed = installed(app_state);
        let was_held = !holds.is_empty();
        holds.retain(|id| installed.contains(id));
        was_held && holds.is_empty()
    })
}
