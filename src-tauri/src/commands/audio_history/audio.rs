use super::super::*;

/// Ensure a directory exists with owner-only `0700` permissions on Unix.
pub(super) fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    crate::recording::file_jobs::private_directory(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Copy an audio file to `dest` via a private (`0600`) temporary file in the
/// same directory, syncing and tightening permissions before atomically
/// persisting it to `dest`. On any error the temp file is cleaned up and `dest`
/// is never left behind as an untracked file on disk.
fn copy_private_file(source: &Path, dest: &Path) -> std::io::Result<u64> {
    let parent = dest.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    let mut reader = std::fs::File::open(source)?;
    let mut staged = tempfile::Builder::new()
        .prefix(".recording-")
        .tempfile_in(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        staged
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    let written = std::io::copy(&mut reader, staged.as_file_mut())?;
    staged.as_file().sync_all()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        staged
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    staged.persist(dest).map_err(|err| err.error)?;
    Ok(written)
}

/// Decide whether the audio for a just-finished transcription should be
/// persisted to the recordings directory.
///
/// `discard` is true when the result must NOT reach the user — either because
/// they cancelled, or because a newer recording started beneath this task
/// (stale generation). PRIVACY: discarded audio is never written to disk, even
/// on a success or a normally-saveable (retryable) failure.
///
/// - `discard == true`           ⇒ never save.
/// - `Ok` (failure is `None`)    ⇒ save (preserves re-transcribable speech).
/// - retryable failure           ⇒ save (preserves the clip for History retry).
/// - non-retryable failure       ⇒ don't save (too-short clip, cancelled engine…).
pub(crate) fn should_save_recording_audio(
    discard: bool,
    failure: Option<&TranscriptionFailure>,
) -> bool {
    if discard {
        return false;
    }
    match failure {
        None => true,
        Some(failure) => failure.is_retryable_failure(),
    }
}

pub(in crate::commands::audio) async fn maybe_save_recording_if_current(
    app: &AppHandle,
    generation: u64,
    audio_path: &Path,
) -> Option<String> {
    if crate::recording::headless::is(generation)
        && !crate::recording::headless::persists(generation)
    {
        return None;
    }
    save_recording_internal(app, audio_path, true, Some(generation)).await
}

/// Internal function to save recording with optional settings check
async fn save_recording_internal(
    app: &AppHandle,
    audio_path: &Path,
    check_settings: bool,
    generation: Option<u64>,
) -> Option<String> {
    // Get settings store for retention policy and save_recordings check.
    let store = match app.store("settings") {
        Ok(s) => s,
        Err(e) => {
            log::warn!("Failed to get settings store: {}", e);
            // If we can't get settings, still save for preservation purposes
            if check_settings {
                return None;
            }
            // For forced saves (preserve on failure), continue without store
            // We'll skip retention cleanup in this case
            return save_recording_without_cleanup(app, audio_path, generation).await;
        }
    };

    if check_settings {
        let save_recordings = store
            .get("save_recordings")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        if !save_recordings {
            log::debug!("save_recordings is disabled, skipping recording persistence");
            return None;
        }
    }

    // Get recordings directory
    let recordings_dir = match app.path().app_data_dir() {
        Ok(dir) => dir.join("recordings"),
        Err(e) => {
            log::error!("Failed to get app data directory: {}", e);
            return None;
        }
    };

    // Create recordings directory with private permissions if it doesn't exist
    if let Err(e) = ensure_private_dir(&recordings_dir) {
        log::error!("Failed to create recordings directory: {}", e);
        return None;
    }

    // Generate filename: timestamp_uuid.wav
    let timestamp = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S");
    let uuid_part = uuid::Uuid::new_v4().to_string()[..8].to_string();
    let filename = format!("{}_{}.wav", timestamp, uuid_part);
    let dest_path = recordings_dir.join(&filename);

    // Copy the file to persistent storage. The gated production path enters the
    // chokepoint immediately before the synchronous copy.
    let copy_result = match generation {
        Some(generation) => {
            let app_state = app.state::<AppState>();
            persist_if_current(&app_state, generation, || {
                copy_private_file(audio_path, &dest_path)
            })
        }
        None => Some(copy_private_file(audio_path, &dest_path)),
    };

    match copy_result {
        None => {
            log::info!(
                "Skipped recording persistence for stale/cancelled generation {}",
                generation.unwrap_or_default()
            );
            None
        }
        Some(Ok(_)) => {
            log::info!("Saved recording");

            // Do not yield between the copy and the caller's late-cancel check.
            crate::recording::storage::schedule_maintenance(app.clone());

            Some(filename)
        }
        Some(Err(e)) => {
            log::error!("Failed to save recording: {}", e);
            None
        }
    }
}

/// Save recording without cleanup (fallback when store is unavailable)
async fn save_recording_without_cleanup(
    app: &AppHandle,
    audio_path: &Path,
    generation: Option<u64>,
) -> Option<String> {
    let recordings_dir = match app.path().app_data_dir() {
        Ok(dir) => dir.join("recordings"),
        Err(e) => {
            log::error!("Failed to get app data directory: {}", e);
            return None;
        }
    };

    if let Err(e) = ensure_private_dir(&recordings_dir) {
        log::error!("Failed to create recordings directory: {}", e);
        return None;
    }

    let timestamp = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S");
    let uuid_part = uuid::Uuid::new_v4().to_string()[..8].to_string();
    let filename = format!("{}_{}.wav", timestamp, uuid_part);
    let dest_path = recordings_dir.join(&filename);

    let copy_result = match generation {
        Some(generation) => {
            let app_state = app.state::<AppState>();
            persist_if_current(&app_state, generation, || {
                copy_private_file(audio_path, &dest_path)
            })
        }
        None => Some(copy_private_file(audio_path, &dest_path)),
    };

    match copy_result {
        None => {
            log::info!(
                "Skipped recording persistence fallback for stale/cancelled generation {}",
                generation.unwrap_or_default()
            );
            None
        }
        Some(Ok(_)) => {
            log::info!("Saved recording (no cleanup)");
            Some(filename)
        }
        Some(Err(e)) => {
            log::error!("Failed to save recording: {}", e);
            None
        }
    }
}

#[cfg(all(test, unix))]
mod permission_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn recordings_dir_and_saved_wav_enforce_owner_only_permissions() {
        let root = tempfile::tempdir().unwrap();
        let recordings = root.path().join("recordings");
        ensure_private_dir(&recordings).unwrap();
        let dir_mode = std::fs::metadata(&recordings).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);

        let src = root.path().join("source.wav");
        std::fs::write(&src, b"RIFFdata").unwrap();
        std::fs::set_permissions(&src, std::fs::Permissions::from_mode(0o644)).unwrap();

        let dest = recordings.join("take.wav");
        copy_private_file(&src, &dest).unwrap();
        let file_mode = std::fs::metadata(&dest).unwrap().permissions().mode() & 0o777;
        assert_eq!(file_mode, 0o600);
        assert_eq!(std::fs::read(&dest).unwrap(), b"RIFFdata");
        // No staging temp files remain after atomic persist.
        let entries: Vec<_> = std::fs::read_dir(&recordings)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["take.wav".to_string()]);
    }

    #[test]
    fn failed_copy_cleans_up_staging_file_without_leaving_untracked_audio() {
        let root = tempfile::tempdir().unwrap();
        let recordings = root.path().join("recordings");
        ensure_private_dir(&recordings).unwrap();

        let src = root.path().join("source.wav");
        std::fs::write(&src, b"RIFFdata").unwrap();

        // Destination is an existing directory, forcing atomic persist to fail.
        let blocking_dir = recordings.join("occupied.wav");
        std::fs::create_dir(&blocking_dir).unwrap();
        assert!(copy_private_file(&src, &blocking_dir).is_err());

        // No stray `.recording-*` temp files remain in recordings/.
        let entries: Vec<_> = std::fs::read_dir(&recordings)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["occupied.wav".to_string()]);

        // Missing source fails without creating destination or staging files.
        let missing_dest = recordings.join("missing.wav");
        assert!(copy_private_file(&root.path().join("nope.wav"), &missing_dest).is_err());
        assert!(!missing_dest.exists());
    }
}
