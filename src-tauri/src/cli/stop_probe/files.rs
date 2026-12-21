use std::path::PathBuf;

use tauri::{AppHandle, Manager};

use super::failed;

/// The take's audio files, removed when the take ends however it ends.
pub(super) struct TakeFiles(pub(super) Vec<PathBuf>);

impl Drop for TakeFiles {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// A fresh path for one of the probe's own audio files.
pub(super) fn probe_file(app: &AppHandle) -> Result<PathBuf, String> {
    let data = app.path().app_data_dir().map_err(failed("app data"))?;
    let dir = crate::recording::file_jobs::cli_directory(&data).map_err(failed("audio folder"))?;
    let path = dir.join(format!("stop-probe-{}.wav", uuid::Uuid::new_v4().simple()));
    Ok(path)
}
