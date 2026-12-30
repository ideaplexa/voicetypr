use super::super::*;

use super::entries::{
    apply_retranscription_status, sync_retranscription_failure_metadata, transcription_status_value,
};

/// Save a re-transcription to history, linking to the original recording
#[tauri::command]
pub async fn save_retranscription(
    app: AppHandle,
    text: String,
    model: String,
    recording_file: String,
    source_recording_id: String,
    status: Option<TranscriptionStatus>,
) -> Result<String, String> {
    // Save transcription to store with current timestamp
    let store = app
        .store("transcriptions")
        .map_err(|e| format!("Failed to get transcriptions store: {}", e))?;

    let timestamp = chrono::Utc::now().to_rfc3339();
    let mut transcription_data = serde_json::json!({
        "text": text.clone(),
        "model": model,
        "timestamp": timestamp.clone(),
        "recording_file": recording_file.clone(),
        "source_recording_id": source_recording_id.clone(),
        "is_retranscription": true,
    });

    let effective_status = transcription_data
        .as_object_mut()
        .ok_or_else(|| "Failed to build retranscription payload".to_string())
        .map(|map| apply_retranscription_status(map, status))?;

    store.set(&timestamp, transcription_data.clone());
    crate::commands::history_index::note_added(&app, &timestamp);

    super::rows::save_store_blocking(store)
        .await
        .map_err(|e| format!("Failed to save retranscription: {}", e))?;

    // Emit the new transcription data to frontend for append-only update
    let _ = emit_to_window(&app, "main", "transcription-added", transcription_data);

    // Refresh tray menu (best-effort) so Recent Transcriptions stays updated
    if let Err(e) = crate::commands::settings::update_tray_menu(app.clone()).await {
        log::warn!(
            "Failed to update tray menu after saving retranscription: {}",
            e
        );
    }

    log::info!(
        "Saved retranscription with {} characters (source: {}, status: {})",
        text.len(),
        source_recording_id,
        effective_status.as_str()
    );
    Ok(timestamp)
}

/// Update an existing transcription entry in place (for re-transcription)
#[tauri::command]
pub async fn update_transcription(
    app: AppHandle,
    timestamp: String,
    text: String,
    model: String,
    status: Option<TranscriptionStatus>,
) -> Result<(), String> {
    let store = app
        .store("transcriptions")
        .map_err(|e| format!("Failed to get transcriptions store: {}", e))?;

    // Get the existing entry
    let existing = store
        .get(&timestamp)
        .ok_or_else(|| format!("Transcription not found: {}", timestamp))?;

    // Preserve original fields, update text, model, and status.
    let mut updated = existing.clone();
    let effective_status = updated
        .as_object_mut()
        .ok_or_else(|| "Transcription entry is not an object".to_string())
        .map(|map| {
            map.insert("text".to_string(), serde_json::Value::String(text.clone()));
            map.insert(
                "model".to_string(),
                serde_json::Value::String(model.clone()),
            );
            let effective_status = apply_retranscription_status(map, status);
            sync_retranscription_failure_metadata(map, effective_status, &text);
            effective_status
        })?;

    store.set(&timestamp, updated.clone());
    crate::commands::history_index::note_updated(&app);

    super::rows::save_store_blocking(store)
        .await
        .map_err(|e| format!("Failed to save updated transcription: {}", e))?;

    // Emit update event to frontend
    let _ = emit_to_window(
        &app,
        "main",
        "transcription-updated",
        serde_json::json!({
            "timestamp": timestamp,
            "text": text,
            "model": model,
            "status": transcription_status_value(effective_status)
        }),
    );

    // Refresh tray menu (best-effort)
    if let Err(e) = crate::commands::settings::update_tray_menu(app.clone()).await {
        log::warn!(
            "Failed to update tray menu after updating transcription: {}",
            e
        );
    }

    log::info!(
        "Updated transcription {} with {} characters",
        timestamp,
        text.len()
    );
    Ok(())
}
