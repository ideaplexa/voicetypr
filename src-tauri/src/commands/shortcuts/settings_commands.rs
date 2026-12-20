use tauri::{AppHandle, Emitter};

use super::lifecycle::rebuild_after_shortcut_save;
use super::model::ShortcutSettings;
use super::storage::load_shortcut_settings;

#[tauri::command]
pub fn get_shortcut_settings(app: AppHandle) -> Result<ShortcutSettings, String> {
    load_shortcut_settings(&app)
}

#[tauri::command]
pub fn update_shortcut_settings(
    app: AppHandle,
    settings: ShortcutSettings,
    expected: Option<ShortcutSettings>,
) -> Result<ShortcutSettings, String> {
    save_shortcut_settings(&app, settings, expected)
}

/// Saves the shortcut list and applies it: [`update_shortcut_settings`].
/// `expected` is the list the change was made to; when the saved list is no
/// longer that one, the whole-list write would undo a newer save, so it is
/// refused and nothing changes.
pub(crate) fn save_shortcut_settings<R: crate::commands::recording_runtime::RecordingRuntime>(
    app: &AppHandle<R>,
    settings: ShortcutSettings,
    expected: Option<ShortcutSettings>,
) -> Result<ShortcutSettings, String> {
    let written = crate::trigger::policy::write_recording_keys(app, |saved| {
        if expected
            .as_ref()
            .is_some_and(|expected| expected.bindings != saved.bindings)
        {
            return Err(crate::trigger::policy::SHORTCUTS_CHANGED.to_string());
        }
        Ok(crate::trigger::policy::RecordingKeys {
            bindings: settings.bindings,
            ..saved.clone()
        })
    })?;
    let sanitized = ShortcutSettings {
        bindings: written.bindings,
    };

    // Apply after the settings commit so runtime state reflects the durable source of truth.
    rebuild_after_shortcut_save(app);

    // Notify the frontend so an in-session binding change refreshes the in-app
    // bare-modifier fallback (and any other shortcut-derived state) without an
    // app restart.
    let _ = app.emit("shortcut-settings-changed", ());
    Ok(sanitized)
}
