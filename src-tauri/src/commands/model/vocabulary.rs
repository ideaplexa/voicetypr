use crate::emit_to_all;
use crate::parakeet::{messages::ParakeetResponse, ParakeetManager};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, State};

use super::downloads::{clear_active_download, register_active_download, ActiveDownloadsState};

#[tauri::command]
pub async fn download_parakeet_vocabulary_model(
    app: AppHandle,
    parakeet_manager: State<'_, ParakeetManager>,
    active_downloads: ActiveDownloadsState<'_>,
) -> Result<(), String> {
    if !cfg!(target_os = "macos") {
        return Err("Parakeet CTC vocabulary is available only on macOS.".into());
    }
    const MODEL_ID: &str = "parakeet-vocabulary-ctc-110m";

    let cancel_flag = Arc::new(AtomicBool::new(false));
    register_active_download(&active_downloads, MODEL_ID, cancel_flag.clone())?;

    let _ = emit_to_all(
        &app,
        "download-progress",
        serde_json::json!({
            "model": MODEL_ID,
            "engine": "parakeet",
            "downloaded": 0,
            "total": 1,
            "progress": 0.0,
            "requestId": null,
            "phase": "starting",
        }),
    );

    // The CTC sidecar command is currently a single request without a public cancel hook.
    // Register the flag anyway so cancel_download sees the same active model id and this
    // path can report cancellation consistently once the sidecar returns.
    let download_result = parakeet_manager.download_ctc_models(&app).await;

    clear_active_download(&active_downloads, MODEL_ID);

    if cancel_flag.load(Ordering::Relaxed) {
        let _ = emit_to_all(
            &app,
            "download-cancelled",
            serde_json::json!({
                "model": MODEL_ID,
                "engine": "parakeet",
                "requestId": null,
            }),
        );
        return Err("Download cancelled by user".to_string());
    }

    match download_result {
        Ok(ParakeetResponse::Ok { .. }) | Ok(ParakeetResponse::Status { .. }) => {
            let _ = emit_to_all(
                &app,
                "model-downloaded",
                serde_json::json!({
                    "model": MODEL_ID,
                    "engine": "parakeet",
                    "requestId": null,
                }),
            );
            Ok(())
        }
        Ok(ParakeetResponse::Error { code, message, .. }) => {
            let error = format!("Failed to download Parakeet vocabulary model: {code}: {message}");
            let _ = emit_to_all(
                &app,
                "download-error",
                serde_json::json!({
                    "model": MODEL_ID,
                    "engine": "parakeet",
                    "requestId": null,
                    "error": &error,
                }),
            );
            Err(error)
        }
        Ok(other) => {
            let error = format!("Unexpected Parakeet response: {:?}", other);
            let _ = emit_to_all(
                &app,
                "download-error",
                serde_json::json!({
                    "model": MODEL_ID,
                    "engine": "parakeet",
                    "requestId": null,
                    "error": &error,
                }),
            );
            Err(error)
        }
        Err(err) => {
            let error = format!("Failed to download Parakeet vocabulary model: {}", err);
            let _ = emit_to_all(
                &app,
                "download-error",
                serde_json::json!({
                    "model": MODEL_ID,
                    "engine": "parakeet",
                    "requestId": null,
                    "error": &error,
                }),
            );
            Err(error)
        }
    }
}
