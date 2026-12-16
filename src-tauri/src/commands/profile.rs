use tauri::AppHandle;
use tauri_plugin_dialog::DialogExt;

use crate::profile::{self, ImportMode, ProfileImportResult, ProfilePreview};

#[tauri::command]
pub async fn export_profile_json(app: AppHandle) -> Result<String, String> {
    profile::export_profile_json(&app)
}

#[tauri::command]
pub async fn inspect_profile_json(
    app: AppHandle,
    raw_json: String,
) -> Result<ProfilePreview, String> {
    profile::inspect_profile(&app, &raw_json)
}

#[tauri::command]
pub async fn import_profile_json(
    app: AppHandle,
    raw_json: String,
    mode: ImportMode,
) -> Result<ProfileImportResult, String> {
    profile::import_profile_desktop(app, &raw_json, mode).await
}

/// Shows the save panel in Rust and writes only the chosen profile path. The
/// frontend never receives a path and never needs filesystem permissions.
/// Returns false when the user cancels.
#[tauri::command]
pub async fn save_profile_file(app: AppHandle) -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let Some(path) = app
            .dialog()
            .file()
            .add_filter("Voicetypr profile", &["json"])
            .set_file_name("voicetypr-profile.json")
            .blocking_save_file()
        else {
            return Ok(false);
        };
        let path = path
            .into_path()
            .map_err(|_| "The selected profile could not be saved.".to_string())?;
        let raw = profile::export_profile_json(&app)?;
        profile::write_profile_file(&path, &raw)?;
        Ok(true)
    })
    .await
    .map_err(|_| "The profile dialog could not be opened.".to_string())?
}

/// Shows the open panel in Rust and reads only the chosen profile candidate.
/// The raw payload still has to pass `inspect_profile_json` before import.
#[tauri::command]
pub async fn open_profile_file(app: AppHandle) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let Some(path) = app
            .dialog()
            .file()
            .add_filter("Voicetypr profile", &["json"])
            .blocking_pick_file()
        else {
            return Ok(None);
        };
        let path = path
            .into_path()
            .map_err(|_| "The selected profile could not be read.".to_string())?;
        profile::read_profile_file(&path).map(Some)
    })
    .await
    .map_err(|_| "The profile dialog could not be opened.".to_string())?
}
