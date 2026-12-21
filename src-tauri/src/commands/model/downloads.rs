use crate::emit_to_all;
use crate::parakeet::ParakeetManager;
use crate::utils::onboarding_logger;
#[cfg(debug_assertions)]
use crate::utils::system_monitor;
use crate::whisper::manager::{ActiveDownloads, WhisperManager};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
#[cfg(debug_assertions)]
use std::time::Instant;
use tauri::async_runtime::RwLock;
use tauri::{AppHandle, Manager, State};

pub(super) type ActiveDownloadsState<'a> = State<'a, Arc<ActiveDownloads>>;

pub(crate) fn is_model_operation_active(app: &AppHandle, model: &str) -> bool {
    app.try_state::<Arc<StdMutex<HashMap<String, Arc<AtomicBool>>>>>()
        .is_some_and(|downloads| {
            downloads
                .lock()
                .map_or(true, |downloads| downloads.contains_key(model))
        })
}

pub(crate) fn register_active_download(
    active_downloads: &Arc<StdMutex<HashMap<String, Arc<AtomicBool>>>>,
    model_name: &str,
    cancel_flag: Arc<AtomicBool>,
) -> Result<(), String> {
    let mut downloads = active_downloads.lock().map_err(|e| {
        log::error!("Failed to lock active downloads for inserting: {}", e);
        "Failed to initialize download tracking".to_string()
    })?;

    if downloads.contains_key(model_name) {
        return Err(format!(
            "A download or delete operation is already in progress for '{}'",
            model_name
        ));
    }

    downloads.insert(model_name.to_string(), cancel_flag);
    Ok(())
}

pub(crate) fn clear_active_download(
    active_downloads: &Arc<StdMutex<HashMap<String, Arc<AtomicBool>>>>,
    model_name: &str,
) {
    match active_downloads.lock() {
        Ok(mut downloads) => {
            downloads.remove(model_name);
        }
        Err(e) => {
            log::warn!("Failed to lock active downloads for cleanup: {}", e);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ModelEngine {
    Whisper,
    Parakeet,
}

impl ModelEngine {
    pub(super) fn as_str(&self) -> &'static str {
        match self {
            ModelEngine::Whisper => "whisper",
            ModelEngine::Parakeet => "parakeet",
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct DownloadTarget {
    engine: ModelEngine,
    size_bytes: u64,
}

#[tauri::command]
pub async fn download_model(
    app: AppHandle,
    model_name: String,
    request_id: Option<String>,
    whisper_state: State<'_, RwLock<WhisperManager>>,
    parakeet_manager: State<'_, ParakeetManager>,
    active_downloads: ActiveDownloadsState<'_>,
) -> Result<(), String> {
    #[cfg(debug_assertions)]
    let download_start = Instant::now();

    // Create and register cancellation flag before any await to avoid startup races.
    let cancel_flag = Arc::new(AtomicBool::new(false));
    register_active_download(&active_downloads, &model_name, cancel_flag.clone())?;

    let download_target =
        match identify_download_target(&model_name, &whisper_state, &parakeet_manager).await {
            Ok(target) => target,
            Err(error) => {
                clear_active_download(&active_downloads, &model_name);
                super::engine_switch::download_stopped(&app, &model_name);
                return Err(error);
            }
        };

    log::info!("Starting download for model: {}", model_name);

    // Monitor system resources at download start
    #[cfg(debug_assertions)]
    system_monitor::log_resources_before_operation("MODEL_DOWNLOAD");

    // Log to onboarding if in onboarding context
    let model_size_mb = download_target.size_bytes / (1024 * 1024); // bytes → MB
    onboarding_logger::with_onboarding_logger(|logger| {
        logger.log_model_download_start(&model_name, model_size_mb);
    });

    let app_handle = app.clone();

    let model_name_clone = model_name.clone();
    let request_id_for_progress = request_id.clone();

    // Create an async-safe wrapper for progress callback
    let (progress_tx, mut progress_rx) =
        tokio::sync::mpsc::unbounded_channel::<(u64, u64, Option<String>)>();

    // Spawn task to handle progress updates
    let progress_handle = tokio::spawn(async move {
        let mut verification_emitted = false;

        while let Some((downloaded, total, phase)) = progress_rx.recv().await {
            let progress = (downloaded as f64 / total as f64) * 100.0;
            log::debug!(
                "Download progress for {}: {:.1}%",
                model_name_clone,
                progress
            );

            // Log to onboarding if active
            onboarding_logger::with_onboarding_logger(|logger| {
                logger.log_model_download_progress(&model_name_clone, progress as u8);
            });

            super::engine_switch::download_progress(&app_handle, &model_name_clone, progress);

            if let Err(e) = emit_to_all(
                &app_handle,
                "download-progress",
                serde_json::json!({
                    "model": &model_name_clone,
                    "engine": download_target.engine.as_str(),
                    "downloaded": downloaded,
                    "total": total,
                    "progress": progress,
                    "requestId": request_id_for_progress.as_deref(),
                    "phase": phase.as_deref(),
                }),
            ) {
                log::warn!("Failed to emit download progress: {}", e);
            }

            // When download reaches 100%, emit verification event
            if progress >= 100.0 && !verification_emitted {
                verification_emitted = true;
                log::info!(
                    "Download complete, starting verification for model: {}",
                    model_name_clone
                );
                if let Err(e) = emit_to_all(
                    &app_handle,
                    "model-verifying",
                    serde_json::json!({
                        "model": &model_name_clone,
                        "engine": download_target.engine.as_str(),
                        "requestId": request_id_for_progress.as_deref()
                    }),
                ) {
                    log::warn!("Failed to emit model-verifying event: {}", e);
                }
            }
        }
    });

    // Execute download (no retry - user can click download again if it fails)
    let download_result = if cancel_flag.load(Ordering::Relaxed) {
        log::info!("Download cancelled for model: {}", model_name);
        Err("Download cancelled by user".to_string())
    } else {
        log::info!("Starting download for model: {}", model_name);

        let progress_tx_clone = progress_tx.clone();
        let result = match download_target.engine {
            ModelEngine::Whisper => {
                let (model_info, output_path, models_dir) = {
                    let manager = whisper_state.read().await;
                    let (model_info, output_path) = manager.get_model_info(&model_name)?;
                    (model_info, output_path, manager.models_dir())
                };

                WhisperManager::download_model_file(
                    &model_info,
                    &output_path,
                    &models_dir,
                    Some(active_downloads.inner().as_ref()),
                    move |downloaded, total| {
                        let _ = progress_tx_clone.send((downloaded, total, None));
                    },
                )
                .await
            }
            ModelEngine::Parakeet => {
                parakeet_manager
                    .download_model(
                        &app,
                        &model_name,
                        Some(cancel_flag.clone()),
                        move |downloaded, total, phase| {
                            let _ = progress_tx_clone.send((downloaded, total, phase));
                        },
                    )
                    .await
            }
        };

        match &result {
            Ok(_) => {
                log::info!(
                    "Download succeeded for model {} (engine={})",
                    model_name,
                    download_target.engine.as_str()
                );
            }
            Err(e) => {
                log::error!(
                    "Download failed for model {} (engine={}): {}",
                    model_name,
                    download_target.engine.as_str(),
                    download_error_class(e)
                );
            }
        }

        result
    };

    // Close the progress channel to signal completion
    drop(progress_tx);

    // Ensure progress handler completes
    let _ = progress_handle.await;

    log::info!("Processing download result for model: {}", model_name);
    match download_result {
        Err(ref e) if e.contains("cancelled") => {
            log::info!("Download was cancelled");
            // Emit download-cancelled event
            if let Err(e) = emit_to_all(
                &app,
                "download-cancelled",
                serde_json::json!({
                    "model": model_name,
                    "engine": download_target.engine.as_str(),
                    "requestId": request_id.as_deref()
                }),
            ) {
                log::warn!("Failed to emit download-cancelled event: {}", e);
            }
            clear_active_download(&active_downloads, &model_name);
            super::engine_switch::download_stopped(&app, &model_name);
            Err(e.clone())
        }
        Ok(_) => {
            log::info!("Download completed successfully for model: {}", model_name);

            // Monitor system resources after download completion
            #[cfg(debug_assertions)]
            system_monitor::log_resources_after_operation(
                "MODEL_DOWNLOAD",
                download_start.elapsed().as_millis() as u64,
            );

            // Log to onboarding if active
            onboarding_logger::with_onboarding_logger(|logger| {
                // Calculate duration if possible
                logger.log_model_download_complete(&model_name, 0); // TODO: track actual duration
            });

            // Refresh/verify downloaded status
            match download_target.engine {
                ModelEngine::Whisper => {
                    let verified = {
                        let mut manager = whisper_state.write().await;
                        manager.refresh_downloaded_status();
                        manager
                            .get_models_status()
                            .get(&model_name)
                            .map(|info| info.downloaded)
                            .unwrap_or(false)
                    };

                    if !verified {
                        let msg = format!(
                            "Whisper manager did not confirm '{}' as downloaded. Please try again.",
                            model_name
                        );
                        log::warn!("{}", msg);
                        if let Err(emit_err) = emit_to_all(
                            &app,
                            "download-error",
                            serde_json::json!({
                                "model": model_name,
                                "engine": download_target.engine.as_str(),
                                "requestId": request_id.as_deref(),
                                "error": msg
                            }),
                        ) {
                            log::warn!("Failed to emit download-error event: {}", emit_err);
                        }
                        clear_active_download(&active_downloads, &model_name);
                        super::engine_switch::download_stopped(&app, &model_name);
                        return Err("verification_failed".to_string());
                    }
                }
                ModelEngine::Parakeet => {
                    // Verify Parakeet reports the requested model as downloaded
                    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
                    let verified = parakeet_manager.is_onnx_downloaded(&model_name);
                    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
                    let verified = parakeet_manager
                        .list_models()
                        .into_iter()
                        .any(|m| m.name == model_name && m.downloaded);

                    if !verified {
                        let msg = format!(
                            "Parakeet did not confirm '{}' as downloaded. Please try again.",
                            model_name
                        );
                        log::warn!("{}", msg);
                        // Emit download-error event and return Err
                        if let Err(emit_err) = emit_to_all(
                            &app,
                            "download-error",
                            serde_json::json!({
                                "model": model_name,
                                "engine": download_target.engine.as_str(),
                                "requestId": request_id.as_deref(),
                                "error": msg
                            }),
                        ) {
                            log::warn!("Failed to emit download-error event: {}", emit_err);
                        }
                        clear_active_download(&active_downloads, &model_name);
                        super::engine_switch::download_stopped(&app, &model_name);
                        return Err("verification_failed".to_string());
                    }
                }
            }

            // Emit success event after verification
            log::info!("Emitting model-downloaded event for {}", model_name);
            if let Err(e) = emit_to_all(
                &app,
                "model-downloaded",
                serde_json::json!({
                    "model": model_name,
                    "engine": download_target.engine.as_str(),
                    "requestId": request_id.as_deref()
                }),
            ) {
                log::warn!("Failed to emit model-downloaded event: {}", e);
            }

            // Refresh tray menu so the new model appears in the tray immediately
            if let Err(e) = crate::commands::settings::update_tray_menu(app.clone()).await {
                log::warn!("Failed to update tray menu after model download: {}", e);
            }

            clear_active_download(&active_downloads, &model_name);
            super::engine_switch::model_downloaded(&app, &model_name).await;
            Ok(())
        }
        Err(e) => {
            log::error!(
                "Download failed for model {}: {}",
                model_name,
                download_error_class(&e)
            );

            // Log to onboarding if active
            onboarding_logger::with_onboarding_logger(|logger| {
                logger.log_model_download_failed(&model_name, download_error_class(&e));
            });

            // Emit download-error event
            if let Err(emit_err) = emit_to_all(
                &app,
                "download-error",
                serde_json::json!({
                    "model": model_name,
                    "engine": download_target.engine.as_str(),
                    "requestId": request_id.as_deref(),
                    "error": e.to_string()
                }),
            ) {
                log::warn!("Failed to emit download-error event: {}", emit_err);
            }

            // Progress tracking is event-based, no state cleanup needed

            clear_active_download(&active_downloads, &model_name);
            super::engine_switch::download_stopped(&app, &model_name);
            Err(e)
        }
    }
}

/// A model download error as a fixed class for the logs. The raw text can come
/// from the OS or the Parakeet sidecar and may hold file paths, so it never
/// reaches a log line.
pub(crate) fn download_error_class(error: &str) -> &'static str {
    let lower = error.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| lower.contains(word));
    if has(&["cancelled", "canceled"]) {
        "cancelled"
    } else if has(&[
        "verification",
        "checksum",
        "sha256",
        "did not confirm",
        "hash",
    ]) {
        "verification_failed"
    } else if has(&["no space", "disk full", "not enough space", "storage"]) {
        "disk_full"
    } else if has(&["permission", "access is denied", "read-only"]) {
        "permission_denied"
    } else if has(&[
        "network",
        "timed out",
        "timeout",
        "connect",
        "dns",
        "http",
        "request",
        "rate limit",
    ]) {
        "network"
    } else if has(&["sidecar"]) {
        "sidecar"
    } else if has(&["not available", "unknown"]) {
        "unavailable"
    } else {
        "other"
    }
}

async fn identify_download_target(
    model_name: &str,
    whisper_state: &State<'_, RwLock<WhisperManager>>,
    parakeet_manager: &ParakeetManager,
) -> Result<DownloadTarget, String> {
    let engine = determine_model_engine(model_name, whisper_state, parakeet_manager).await?;

    match engine {
        ModelEngine::Whisper => {
            let manager = whisper_state.read().await;
            if let Some(info) = manager.get_models_status().get(model_name) {
                Ok(DownloadTarget {
                    engine,
                    size_bytes: info.size,
                })
            } else {
                Err(format!(
                    "Model '{}' not found in Whisper registry",
                    model_name
                ))
            }
        }
        ModelEngine::Parakeet => {
            #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
            if let Some(model) = crate::parakeet::onnx::download::model(model_name) {
                return Ok(DownloadTarget {
                    engine,
                    size_bytes: model.size(),
                });
            }
            if let Some(definition) = parakeet_manager.get_model_definition(model_name) {
                Ok(DownloadTarget {
                    engine,
                    size_bytes: definition.estimated_size,
                })
            } else {
                Err(format!(
                    "Model '{}' not found in Parakeet registry",
                    model_name
                ))
            }
        }
    }
}

pub(super) async fn determine_model_engine(
    model_name: &str,
    whisper_state: &State<'_, RwLock<WhisperManager>>,
    parakeet_manager: &ParakeetManager,
) -> Result<ModelEngine, String> {
    {
        let manager = whisper_state.read().await;
        if manager.get_models_status().contains_key(model_name) {
            return Ok(ModelEngine::Whisper);
        }
    }

    if parakeet_manager.get_model_definition(model_name).is_some() {
        return Ok(ModelEngine::Parakeet);
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    if crate::parakeet::onnx::download::model(model_name).is_some() {
        return Ok(ModelEngine::Parakeet);
    }

    Err(format!("Invalid model name: {}", model_name))
}

#[tauri::command]
pub async fn cancel_download(
    app: AppHandle,
    model_name: String,
    active_downloads: ActiveDownloadsState<'_>,
) -> Result<(), String> {
    log::info!("Cancelling download for model: {}", model_name);
    super::engine_switch::download_stopped(&app, &model_name);

    // Set the cancellation flag
    {
        match active_downloads.lock() {
            Ok(downloads) => {
                if let Some(cancel_flag) = downloads.get(&model_name) {
                    cancel_flag.store(true, Ordering::Relaxed);
                    log::info!("Set cancellation flag for model: {}", model_name);
                } else {
                    log::warn!("No active download found for model: {}", model_name);
                    return Ok(()); // Not an error if download doesn't exist
                }
            }
            Err(e) => {
                log::error!("Failed to lock active downloads for cancellation: {}", e);
                return Err("Failed to access download tracking".to_string());
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod download_error_tests {
    use super::download_error_class;

    #[test]
    fn download_error_logs_never_carry_a_path() {
        for (raw, class) in [
            ("Failed to download model: io: No space left on device (os error 28) at /Users/jane/Library/Application Support/model.bin", "disk_full"),
            ("Failed to communicate with sidecar: Permission denied: C:\\Users\\jane\\AppData\\model", "permission_denied"),
            ("Failed to download model: http: error sending request for url /Users/jane/x", "network"),
            ("Failed to open /home/jane/.local/share/model.bin", "other"),
        ] {
            let logged = download_error_class(raw);
            assert_eq!(logged, class);
            assert!(!logged.contains('/') && !logged.contains('\\') && !logged.contains("jane"));
        }
    }
}
