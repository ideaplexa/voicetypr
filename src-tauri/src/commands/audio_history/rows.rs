use super::super::*;

use super::entries::{
    current_retranscription_session_marker, is_duplicate_transcription, page_history_keys,
    reconcile_transcription_history_entry, transcription_status_value, TranscriptionStatus,
};

/// A headless take writes no History row, unless it persists (a fault row in a
/// test profile), where a simulated full disk fails the write.
fn headless_history(generation: u64) -> Option<Option<Result<(), String>>> {
    if !crate::recording::headless::is(generation) {
        return None;
    }
    if !crate::recording::headless::persists(generation) {
        return Some(None);
    }
    crate::recording::headless::faults(generation)
        .history_write
        .then(|| {
            crate::recording::headless::stage(generation, "history_write_errors", 1);
            Some(Err(crate::audio::capture_file::disk_full().to_string()))
        })
}

#[tauri::command]
pub async fn cleanup_old_transcriptions(app: AppHandle, days: Option<u32>) -> Result<(), String> {
    if let Some(days) = days {
        let store = app.store("transcriptions").map_err(|e| e.to_string())?;

        let cutoff_date = chrono::Utc::now() - chrono::Duration::days(days as i64);

        // Get all keys
        let keys: Vec<String> = store.keys().into_iter().map(|k| k.to_string()).collect();

        // Remove old entries
        for key in keys {
            if let Ok(date) = chrono::DateTime::parse_from_rfc3339(&key) {
                if date < cutoff_date {
                    store.delete(&key);
                    crate::commands::history_index::note_removed(&app, &key);
                }
            }
        }

        store.save().map_err(|e| e.to_string())?;
    }

    Ok(())
}

/// Save transcription to history without a recording file
#[tauri::command]
pub async fn save_transcription(
    app: AppHandle,
    text: String,
    model: String,
    metadata: Option<serde_json::Value>,
) -> Result<(), String> {
    save_transcription_with_recording(app, text, model, None, metadata).await
}

/// Save transcription to history with optional recording file reference
pub async fn save_transcription_with_recording(
    app: AppHandle,
    text: String,
    model: String,
    recording_file: Option<String>,
    writing_metadata: Option<serde_json::Value>,
) -> Result<(), String> {
    save_transcription_with_recording_internal(
        app,
        text,
        model,
        recording_file,
        writing_metadata,
        None,
        || (),
    )
    .await
    .unwrap_or(Ok(()))
}

/// Records `copy` in History. The copy is disarmed inside the commit itself,
/// so no abort can land between a committed row and its ownership transfer.
pub(crate) async fn save_transcription_with_recording_if_current(
    app: AppHandle,
    take: (u64, crate::recording::delivery::Delivery),
    text: String,
    model: String,
    copy: &mut UnrecordedCopy,
    writing_metadata: Option<serde_json::Value>,
) -> Option<Result<(), String>> {
    if let Some(skipped) = headless_history(take.0) {
        return skipped;
    }
    let recording_file = copy.filename.clone();
    let result = save_transcription_with_recording_internal(
        app,
        text,
        model,
        recording_file,
        writing_metadata,
        Some(take),
        || copy.recorded(),
    )
    .await;
    copy.revoke_unlinked_post();
    result
}

/// Build a successful History row in the same shape reconciliation yields for
/// legacy rows, so a fresh row never needs a second whole-file save.
pub(crate) fn build_success_transcription_row(
    text: &str,
    model: &str,
    timestamp: &str,
    recording_file: Option<&str>,
    writing_metadata: Option<serde_json::Value>,
) -> serde_json::Value {
    let mut row = serde_json::json!({
        "text": text,
        "model": model,
        "timestamp": timestamp,
    });

    if let Some(file) = recording_file {
        row["recording_file"] = serde_json::json!(file);
    }
    if let Some(metadata) = writing_metadata {
        row["writing"] = metadata;
    }
    row["status"] = transcription_status_value(TranscriptionStatus::Completed);

    row
}

async fn save_transcription_with_recording_internal(
    app: AppHandle,
    text: String,
    model: String,
    recording_file: Option<String>,
    writing_metadata: Option<serde_json::Value>,
    take: Option<(u64, crate::recording::delivery::Delivery)>,
    recorded: impl FnOnce(),
) -> Option<Result<(), String>> {
    // De-dup guard: skip saving if the most recent entry matches the same text & model within a short window
    if let Ok(store) = app.store("transcriptions") {
        let latest_key = latest_history_key(&app, &store);

        if let Some(key) = latest_key {
            if let Some(value) = store.get(&key) {
                let pre_edit = writing_metadata
                    .as_ref()
                    .and_then(|writing| writing.get("pre_edit_text"))
                    .and_then(serde_json::Value::as_str);
                let now = chrono::Utc::now();
                if is_duplicate_transcription(&key, &value, &text, &model, pre_edit, now) {
                    log::info!("Skipping duplicate transcription save (same text/model within 2s)");
                    return Some(Ok(()));
                }
            }
        }
    }

    // Save transcription to store with current timestamp
    let store = match app.store("transcriptions") {
        Ok(store) => store,
        Err(e) => return Some(Err(format!("Failed to get transcriptions store: {}", e))),
    };

    let timestamp = chrono::Utc::now().to_rfc3339();
    if recording_file.is_some() {
        log::info!("Saving transcription with recording");
    }
    let transcription_data = build_success_transcription_row(
        &text,
        &model,
        &timestamp,
        recording_file.as_deref(),
        writing_metadata,
    );

    let commit_result = take
        .is_none_or(|(generation, delivery)| {
            delivery.history_eligible(&app.state::<AppState>(), generation)
        })
        .then(|| {
            commit_history_row(&store, &timestamp, transcription_data.clone(), recorded)
                .map_err(|e| format!("Failed to save transcription: {}", e))
        });

    match commit_result {
        None => {
            log::info!(
                "Skipped transcription history save for stale/cancelled generation {}",
                take.map_or(0, |(generation, _)| generation)
            );
            None
        }
        Some(Err(e)) => Some(Err(e)),
        Some(Ok(())) => {
            crate::commands::history_index::note_added(&app, &timestamp);
            // Emit the new transcription data to frontend for append-only update
            let _ = emit_to_window(&app, "main", "transcription-added", transcription_data);

            // Refresh tray menu (best-effort, off the take's critical path) so
            // Recent Transcriptions stays updated
            let tray_app = app.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(e) = crate::commands::settings::update_tray_menu(tray_app).await {
                    log::warn!(
                        "Failed to update tray menu after saving transcription: {}",
                        e
                    );
                }
            });

            log::info!("Saved transcription with {} characters", text.len());
            Some(Ok(()))
        }
    }
}

pub(in crate::commands::audio) async fn save_failed_transcription_if_current(
    app: &AppHandle,
    generation: u64,
    failure: &TranscriptionFailure,
    model: String,
    copy: &mut UnrecordedCopy,
) -> Option<Result<(), String>> {
    if let Some(skipped) = headless_history(generation) {
        return skipped;
    }
    let recording_file = copy.filename.clone()?;
    save_failed_transcription_internal(
        app,
        Some(generation),
        failure,
        model,
        recording_file,
        || copy.recorded(),
    )
    .await
}

/// Write one History row. `recorded` runs only once the row is on disk, in the
/// same synchronous step; a failed save takes the row back out so nothing in
/// memory names a copy that is about to be deleted.
pub(crate) fn commit_history_row<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
    key: &str,
    row: serde_json::Value,
    recorded: impl FnOnce(),
) -> Result<(), tauri_plugin_store::Error> {
    store.set(key, row);
    match store.save() {
        Ok(()) => {
            recorded();
            Ok(())
        }
        Err(e) => {
            store.delete(key);
            Err(e)
        }
    }
}

async fn save_failed_transcription_internal(
    app: &AppHandle,
    generation: Option<u64>,
    failure: &TranscriptionFailure,
    model: String,
    recording_file: String,
    recorded: impl FnOnce(),
) -> Option<Result<(), String>> {
    let store = match app.store("transcriptions") {
        Ok(store) => store,
        Err(e) => return Some(Err(format!("Failed to get transcriptions store: {}", e))),
    };

    let transcription_data = build_failed_transcription_row(failure, &model, &recording_file);
    let timestamp = match transcription_data["timestamp"].as_str() {
        Some(timestamp) => timestamp.to_string(),
        None => {
            return Some(Err(
                "Failed to build failed transcription timestamp".to_string()
            ))
        }
    };

    let commit_result = match generation {
        Some(generation) => {
            let app_state = app.state::<AppState>();
            persist_if_current(&app_state, generation, || {
                commit_history_row(&store, &timestamp, transcription_data.clone(), recorded)
                    .map_err(|e| format!("Failed to save failed transcription: {}", e))
            })
        }
        None => Some(
            commit_history_row(&store, &timestamp, transcription_data.clone(), recorded)
                .map_err(|e| format!("Failed to save failed transcription: {}", e)),
        ),
    };

    match commit_result {
        None => {
            log::info!(
                "Skipped failed-transcription history save for stale/cancelled generation {}",
                generation.unwrap_or_default()
            );
            None
        }
        Some(Err(e)) => Some(Err(e)),
        Some(Ok(())) => {
            crate::commands::history_index::note_added(app, &timestamp);
            // Emit the new transcription data to frontend
            let _ = emit_to_window(app, "main", "transcription-added", transcription_data);

            // Refresh tray menu
            if let Err(e) = crate::commands::settings::update_tray_menu(app.clone()).await {
                log::warn!(
                    "Failed to update tray menu after saving failed transcription: {}",
                    e
                );
            }

            log::info!("Saved failed transcription with recording file");
            Some(Ok(()))
        }
    }
}

/// Newest history key via the managed index (falls back to a full sort when the
/// index is not managed, e.g. in tests).
fn history_page_keys(
    app: &AppHandle,
    store: &tauri_plugin_store::Store<tauri::Wry>,
    limit: usize,
) -> Vec<String> {
    match app.try_state::<crate::commands::history_index::HistoryIndex>() {
        Some(index) => index.page(store.length(), |key| store.has(key), || store.keys(), limit),
        None => page_history_keys(store.keys(), limit),
    }
}

fn latest_history_key(
    app: &AppHandle,
    store: &tauri_plugin_store::Store<tauri::Wry>,
) -> Option<String> {
    history_page_keys(app, store, 1).into_iter().next()
}

#[tauri::command]
pub async fn get_transcription_history(
    app: AppHandle,
    limit: Option<usize>,
) -> Result<Vec<serde_json::Value>, String> {
    let store = app.store("transcriptions").map_err(|e| e.to_string())?;
    let current_session_marker = current_retranscription_session_marker();
    let limit = limit.unwrap_or(50);

    // Store reads and reconciliation run off the async runtime.
    let read_app = app.clone();
    let read_store = store.clone();
    let (entries, pending_updates) = tauri::async_runtime::spawn_blocking(move || {
        let keys = history_page_keys(&read_app, &read_store, limit);

        let mut entries: Vec<serde_json::Value> = Vec::with_capacity(limit.min(keys.len()));
        let mut pending_updates: Vec<(String, serde_json::Value)> = Vec::new();

        // Reconcile only the requested page; stale rows beyond this page are handled lazily.
        for key in keys {
            if let Some(value) = read_store.get(&key) {
                let reconciled =
                    reconcile_transcription_history_entry(value.clone(), &current_session_marker);
                if reconciled != value {
                    pending_updates.push((key, reconciled.clone()));
                }
                entries.push(reconciled);
            }
        }
        (entries, pending_updates)
    })
    .await
    .map_err(|e| format!("History read task failed: {e}"))?;

    if !pending_updates.is_empty() {
        for (key, value) in pending_updates {
            store.set(&key, value);
        }

        store
            .save()
            .map_err(|e| format!("Failed to save reconciled transcription history: {}", e))?;

        if let Err(e) = crate::commands::settings::update_tray_menu(app.clone()).await {
            log::warn!(
                "Failed to update tray menu after reconciling transcription history: {}",
                e
            );
        }
    }

    Ok(entries)
}

/// Get the total count of transcriptions in history
/// This is more efficient than loading all history when only the count is needed
#[tauri::command]
pub async fn get_transcription_count(app: AppHandle) -> Result<usize, String> {
    let store = app.store("transcriptions").map_err(|e| e.to_string())?;
    Ok(store.length())
}

#[tauri::command]
pub async fn delete_transcription_entry(app: AppHandle, timestamp: String) -> Result<(), String> {
    let store = app
        .store("transcriptions")
        .map_err(|e| format!("Failed to get transcriptions store: {}", e))?;

    // Delete the entry
    store.delete(&timestamp);
    crate::commands::history_index::note_removed(&app, &timestamp);

    // Save the store
    store
        .save()
        .map_err(|e| format!("Failed to save store after deletion: {}", e))?;

    // Emit event to update UI
    let _ = emit_to_window(&app, "main", "history-updated", ());

    // Refresh tray menu to reflect removal
    if let Err(e) = crate::commands::settings::update_tray_menu(app.clone()).await {
        log::warn!("Failed to update tray menu after deletion: {}", e);
    }

    log::info!("Deleted transcription entry: {}", timestamp);
    Ok(())
}

#[tauri::command]
pub async fn clear_all_transcriptions(app: AppHandle) -> Result<(), String> {
    log::info!("[Clear All] Clearing all transcriptions");

    let store = app
        .store("transcriptions")
        .map_err(|e| format!("Failed to get transcriptions store: {}", e))?;

    // Get all keys and delete them
    let keys: Vec<String> = store.keys().into_iter().map(|k| k.to_string()).collect();
    let count = keys.len();

    for key in keys {
        store.delete(&key);
    }
    crate::commands::history_index::note_reset(&app);

    // Save the store
    store
        .save()
        .map_err(|e| format!("Failed to save store after clearing: {}", e))?;

    // Emit event to update UI
    let _ = emit_to_window(&app, "main", "history-updated", ());

    // Refresh tray menu after clearing
    if let Err(e) = crate::commands::settings::update_tray_menu(app.clone()).await {
        log::warn!("Failed to update tray menu after clearing history: {}", e);
    }

    log::info!("Cleared all transcription entries: {} items", count);
    Ok(())
}
