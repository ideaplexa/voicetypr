use std::io::Write;
use std::path::Path;
use tauri::AppHandle;
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_store::StoreExt;

#[cfg(any(target_os = "macos", target_os = "windows"))]
#[path = "application_icon.rs"]
mod application_icon;

/// Write bytes to `path`, enforcing owner-only `0600` permissions on Unix so
/// exported transcripts and history never become group/world readable.
pub(crate) fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Err("No file path provided".to_string());
    }
    let mut options = std::fs::OpenOptions::new();
    options.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|e| format!("Failed to open file: {}", e))?;
    file.write_all(bytes)
        .and_then(|_| file.sync_all())
        .map_err(|e| format!("Failed to write file: {}", e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("Failed to set file permissions: {}", e))?;
    }
    Ok(())
}

fn sanitize_default_filename(name: &str, fallback: &str) -> String {
    let candidate = Path::new(name)
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::trim)
        .filter(|n| !n.is_empty() && !n.contains('\0') && *n != "." && *n != "..");
    candidate.unwrap_or(fallback).to_string()
}

fn select_transcript_content<'a>(
    path: &Path,
    content: &'a str,
    markdown_content: Option<&'a str>,
) -> &'a str {
    let is_markdown = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md"));
    if is_markdown {
        markdown_content.unwrap_or(content)
    } else {
        content
    }
}

#[tauri::command]
pub async fn get_application_icon(
    app: AppHandle,
    process_path: String,
) -> Result<Option<String>, String> {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        application_icon::load(app, process_path).await
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (app, process_path);
        Ok(None)
    }
}

#[tauri::command]
pub async fn export_transcriptions(app: AppHandle) -> Result<String, String> {
    log::info!("Exporting transcriptions to JSON");

    // Get transcription history from the store
    let store = app.store("transcriptions").map_err(|e| e.to_string())?;

    let mut entries: Vec<(String, serde_json::Value)> = Vec::new();

    // Collect all entries with their timestamps
    for key in store.keys() {
        if let Some(value) = store.get(&key) {
            entries.push((key.to_string(), value));
        }
    }

    // Sort by timestamp (newest first)
    entries.sort_by(|a, b| b.0.cmp(&a.0));

    let history: Vec<serde_json::Value> = entries.into_iter().map(|(_, v)| v).collect();

    if history.is_empty() {
        return Err("No transcriptions to export".to_string());
    }

    // Create export data structure
    let export_data = serde_json::json!({
        "app": "Voicetypr",
        "exportDate": chrono::Utc::now().to_rfc3339(),
        "totalTranscriptions": history.len(),
        "transcriptions": history
    });

    // Get the Downloads folder path
    let download_dir = if cfg!(target_os = "macos") {
        // macOS specific
        dirs::download_dir().or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
    } else {
        // Windows/Linux
        dirs::download_dir()
    };

    let download_path =
        download_dir.ok_or_else(|| "Could not find Downloads folder".to_string())?;

    // Create filename with current date
    let filename = format!(
        "voicetypr-transcriptions-{}.json",
        chrono::Local::now().format("%Y-%m-%d")
    );

    let file_path = download_path.join(&filename);

    // Write to file with pretty formatting and private permissions
    let json_string = serde_json::to_string_pretty(&export_data)
        .map_err(|e| format!("Failed to serialize data: {}", e))?;

    write_private_file(&file_path, json_string.as_bytes())?;

    log::info!("Exported {} transcriptions", history.len());

    // Return the full path as string
    Ok(file_path.to_string_lossy().to_string())
}

/// Shows the native save dialog in Rust and writes only the user-selected path.
/// The webview cannot supply an arbitrary filesystem destination.
/// Returns `Ok(false)` if the user cancels the dialog.
#[tauri::command]
pub async fn save_transcript_file(
    app: AppHandle,
    default_file_name: Option<String>,
    content: String,
    markdown_content: Option<String>,
    filters: Option<Vec<String>>,
) -> Result<bool, String> {
    if content.is_empty() {
        return Err("Nothing to save".to_string());
    }
    let file_name = sanitize_default_filename(
        default_file_name.as_deref().unwrap_or("transcript.txt"),
        "transcript.txt",
    );
    let requested_filters = filters.unwrap_or_else(|| vec!["txt".to_string(), "md".to_string()]);

    tauri::async_runtime::spawn_blocking(move || {
        let mut dialog = app.dialog().file().set_file_name(&file_name);
        let mut added_any = false;
        for ext in &requested_filters {
            match ext.to_ascii_lowercase().as_str() {
                "txt" => {
                    dialog = dialog.add_filter("Text", &["txt"]);
                    added_any = true;
                }
                "md" => {
                    dialog = dialog.add_filter("Markdown", &["md"]);
                    added_any = true;
                }
                _ => {}
            }
        }
        if !added_any {
            dialog = dialog
                .add_filter("Text", &["txt"])
                .add_filter("Markdown", &["md"]);
        }

        let Some(chosen) = dialog.blocking_save_file() else {
            return Ok(false);
        };
        let path = chosen
            .into_path()
            .map_err(|_| "The selected transcript could not be saved.".to_string())?;
        let selected = select_transcript_content(&path, &content, markdown_content.as_deref());
        write_private_file(&path, selected.as_bytes())?;
        log::info!("Saved transcript file");
        Ok(true)
    })
    .await
    .map_err(|_| "The save dialog could not be opened.".to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_private_file_writes_content_with_owner_only_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("export.txt");
        let content = "Hello, transcript!";

        write_private_file(&path, content.as_bytes()).expect("write should succeed");

        let written = std::fs::read_to_string(&path).expect("file should exist after write");
        assert_eq!(written, content);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "exported transcript must be mode 0600");

            // Overwriting an existing world-readable file must tighten it to 0600.
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            write_private_file(&path, b"updated").expect("overwrite should succeed");
            let tightened = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(tightened, 0o600);
        }
    }

    #[test]
    fn sanitize_default_filename_strips_paths_and_falls_back() {
        assert_eq!(
            sanitize_default_filename("../../etc/passwd", "transcript.txt"),
            "passwd"
        );
        assert_eq!(
            sanitize_default_filename("meeting.txt", "transcript.txt"),
            "meeting.txt"
        );
        assert_eq!(
            sanitize_default_filename("   ", "transcript.txt"),
            "transcript.txt"
        );
        assert_eq!(
            sanitize_default_filename("..", "transcript.txt"),
            "transcript.txt"
        );
    }

    #[test]
    fn select_transcript_content_picks_markdown_only_for_md_extension() {
        assert_eq!(
            select_transcript_content(Path::new("/tmp/a.md"), "plain", Some("# Title\n\nplain")),
            "# Title\n\nplain"
        );
        assert_eq!(
            select_transcript_content(Path::new("/tmp/a.MD"), "plain", Some("# Title\n\nplain")),
            "# Title\n\nplain"
        );
        assert_eq!(
            select_transcript_content(Path::new("/tmp/a.txt"), "plain", Some("# Title\n\nplain")),
            "plain"
        );
        assert_eq!(
            select_transcript_content(Path::new("/tmp/a.md"), "plain", None),
            "plain"
        );
    }
}
