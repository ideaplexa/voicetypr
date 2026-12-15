//! Hands-free listening in shadow mode (MOI-1317). Armed only by a hidden switch,
//! it listens on the dictation microphone and counts the takes it *would* have
//! started at several voice thresholds. It never starts a take, never writes or
//! keeps audio beyond a one-second pre-roll in memory, and logs counts only.
use std::path::Path;
use tauri::Manager;

mod capture;
mod detector;
mod listener;

#[cfg(test)]
mod tests;

/// Present in the app data folder: the listener runs. Read once at launch, so
/// creating or deleting it takes effect when the app restarts.
pub(crate) const SWITCH_FILE: &str = "hands-free-shadow";
/// Counts only, kept across launches so a week of shadow listening adds up.
pub(crate) const COUNTS_FILE: &str = "hands-free-shadow.json";

pub(crate) fn armed(data_dir: &Path) -> bool {
    data_dir.join(SWITCH_FILE).is_file()
}

/// Called once from setup. Does nothing unless the hidden switch is on, and
/// never asks for the microphone: without permission it stays off.
pub(crate) fn start_if_armed(app: &tauri::AppHandle) {
    let Ok(dir) = app.path().app_data_dir() else {
        return;
    };
    if !armed(&dir) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        #[cfg(target_os = "macos")]
        if !tauri_plugin_macos_permissions::check_microphone_permission().await {
            log::info!("HANDS_FREE_SHADOW not_started reason=microphone_permission");
            return;
        }
        listener::spawn(app, dir);
    });
}
