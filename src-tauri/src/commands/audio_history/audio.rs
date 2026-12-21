use super::super::*;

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

    // Create recordings directory if it doesn't exist
    if let Err(e) = std::fs::create_dir_all(&recordings_dir) {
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
                std::fs::copy(audio_path, &dest_path)
            })
        }
        None => Some(std::fs::copy(audio_path, &dest_path)),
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

    if let Err(e) = std::fs::create_dir_all(&recordings_dir) {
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
                std::fs::copy(audio_path, &dest_path)
            })
        }
        None => Some(std::fs::copy(audio_path, &dest_path)),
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
