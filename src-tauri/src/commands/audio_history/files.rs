use super::super::*;

/// Get the full path to the recordings directory
#[tauri::command]
pub async fn get_recordings_directory(app: AppHandle) -> Result<String, String> {
    let recordings_dir = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("recordings");

    // Create with private permissions if it doesn't exist
    super::audio::ensure_private_dir(&recordings_dir)
        .map_err(|e| format!("Failed to create recordings directory: {}", e))?;

    Ok(recordings_dir.to_string_lossy().to_string())
}

/// Open the recordings directory in the system file manager
#[tauri::command]
pub async fn open_recordings_folder(app: AppHandle) -> Result<(), String> {
    let recordings_dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Failed to get app data directory: {}", e))?
        .join("recordings");

    // Create directory with private permissions if it doesn't exist
    super::audio::ensure_private_dir(&recordings_dir)
        .map_err(|e| format!("Failed to create recordings directory: {}", e))?;

    // Open the directory using the system's file manager
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&recordings_dir)
            .spawn()
            .map_err(|e| format!("Failed to open folder: {}", e))?;
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;

        std::process::Command::new("explorer")
            .arg(&recordings_dir)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("Failed to open folder: {}", e))?;
    }

    Ok(())
}

/// Validate that a recording filename is safe (no path traversal)
fn validate_recording_filename(filename: &str) -> Result<(), String> {
    use std::path::Component;
    let path = std::path::Path::new(filename);

    // Reject empty filenames
    if filename.is_empty() {
        return Err("Empty filename".to_string());
    }

    // Reject absolute paths
    if path.is_absolute() {
        return Err("Absolute paths are not allowed".to_string());
    }

    // Reject any non-Normal components (../, ./, prefix, root)
    for component in path.components() {
        match component {
            Component::Normal(_) => {}
            other => {
                return Err(format!("Invalid path component: {:?}", other));
            }
        }
    }

    Ok(())
}

/// Check if a recording file exists in the recordings directory
#[tauri::command]
pub async fn check_recording_exists(app: AppHandle, filename: String) -> Result<bool, String> {
    validate_recording_filename(&filename)?;
    let recordings_dir = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("recordings");
    Ok(recordings_dir.join(&filename).exists())
}

/// Get the full path to a recording file for playback
#[tauri::command]
pub async fn get_recording_path(app: AppHandle, filename: String) -> Result<String, String> {
    validate_recording_filename(&filename)?;
    let recordings_dir = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("recordings");
    let file_path = recordings_dir.join(&filename);
    if !file_path.exists() {
        return Err(format!("Recording file not found: {}", filename));
    }
    Ok(file_path.to_string_lossy().to_string())
}

fn validate_allowed_reveal_path(
    path: &std::path::Path,
    allowed_roots: &[std::path::PathBuf],
) -> Result<std::path::PathBuf, String> {
    let canonical = std::fs::canonicalize(path).map_err(|_| "File not found".to_string())?;
    let permitted = allowed_roots.iter().any(|root| {
        std::fs::canonicalize(root)
            .is_ok_and(|canonical_root| canonical.starts_with(&canonical_root))
    });
    if !permitted {
        return Err("Path is outside allowed directories".to_string());
    }
    Ok(canonical)
}

/// Open the file explorer with the specified file selected.
/// Confined to `app_data_dir` and the user's Downloads folder so the webview
/// cannot probe or reveal arbitrary filesystem paths.
#[tauri::command]
pub async fn show_in_folder(app: AppHandle, path: String) -> Result<(), String> {
    let mut allowed_roots = Vec::new();
    if let Ok(app_data) = app.path().app_data_dir() {
        allowed_roots.push(app_data);
    }
    let downloads = if cfg!(target_os = "macos") {
        dirs::download_dir().or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
    } else {
        dirs::download_dir()
    };
    if let Some(download_dir) = downloads {
        allowed_roots.push(download_dir);
    }

    let canonical = validate_allowed_reveal_path(std::path::Path::new(&path), &allowed_roots)?;

    #[cfg(target_os = "windows")]
    {
        // Use explorer.exe /select to open folder with file selected
        std::process::Command::new("explorer.exe")
            .args(["/select,", &canonical.to_string_lossy()])
            .spawn()
            .map_err(|e| format!("Failed to open explorer: {}", e))?;
    }

    #[cfg(target_os = "macos")]
    {
        // Use open -R to reveal file in Finder
        std::process::Command::new("open")
            .args(["-R", &canonical.to_string_lossy()])
            .spawn()
            .map_err(|e| format!("Failed to open Finder: {}", e))?;
    }

    #[cfg(target_os = "linux")]
    {
        // Try xdg-open on the parent directory
        if let Some(parent) = canonical.parent() {
            std::process::Command::new("xdg-open")
                .arg(parent)
                .spawn()
                .map_err(|e| format!("Failed to open file manager: {}", e))?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn show_in_folder_confines_paths_to_allowed_roots() {
        let root = tempfile::tempdir().unwrap();
        let app_data = root.path().join("app-data");
        let recordings = app_data.join("recordings");
        let downloads = root.path().join("downloads");
        let outside = root.path().join("outside");
        std::fs::create_dir_all(&recordings).unwrap();
        std::fs::create_dir_all(&downloads).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let rec_file = recordings.join("take.wav");
        let export_file = downloads.join("export.json");
        let secret_file = outside.join("secret.txt");
        std::fs::write(&rec_file, b"wav").unwrap();
        std::fs::write(&export_file, b"{}").unwrap();
        std::fs::write(&secret_file, b"secret").unwrap();

        let allowed = vec![app_data.clone(), downloads.clone()];
        assert!(validate_allowed_reveal_path(&rec_file, &allowed).is_ok());
        assert!(validate_allowed_reveal_path(&export_file, &allowed).is_ok());
        assert!(validate_allowed_reveal_path(&secret_file, &allowed).is_err());

        // Traversal out of app_data must be rejected after canonicalization.
        let traversal = recordings.join("../../outside/secret.txt");
        assert!(validate_allowed_reveal_path(&traversal, &allowed).is_err());

        // Symlink inside app_data pointing outside must also be rejected.
        #[cfg(unix)]
        {
            let link = recordings.join("escape.wav");
            std::os::unix::fs::symlink(&secret_file, &link).unwrap();
            assert!(validate_allowed_reveal_path(&link, &allowed).is_err());
        }
    }
}
