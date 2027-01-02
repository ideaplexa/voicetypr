use crate::commands::license::check_license_status_internal;
use crate::license::LicenseState;
use crate::parakeet::ParakeetManager;
use crate::whisper::manager::WhisperManager;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use tauri::async_runtime::{Mutex as AsyncMutex, RwLock};
use tauri::{AppHandle, Emitter, Manager, State};
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
use tauri_plugin_store::StoreExt;

use super::downloads::{
    clear_active_download, determine_model_engine, register_active_download, ActiveDownloadsState,
    ModelEngine,
};

pub(super) async fn ensure_model_is_not_currently_shared(
    app: &AppHandle,
    model_name: &str,
) -> Result<(), String> {
    let Some(server_manager) =
        app.try_state::<AsyncMutex<crate::remote::lifecycle::RemoteServerManager>>()
    else {
        return Ok(());
    };

    let status = server_manager.lock().await.get_status();
    if status.enabled && status.model_name.as_deref() == Some(model_name) {
        return Err(format!(
            "Cannot change model '{}' while it is being shared. Stop network sharing or switch the shared model first.",
            model_name
        ));
    }

    Ok(())
}

#[tauri::command]
pub async fn delete_model(
    app: AppHandle,
    model_name: String,
    whisper_state: State<'_, RwLock<WhisperManager>>,
    parakeet_manager: State<'_, ParakeetManager>,
    active_downloads: ActiveDownloadsState<'_>,
) -> Result<(), String> {
    let operation_flag = Arc::new(AtomicBool::new(false));
    register_active_download(&active_downloads, &model_name, operation_flag)?;
    let result = async {
        let engine = determine_model_engine(&model_name, &whisper_state, &parakeet_manager).await?;
        ensure_model_is_not_currently_shared(&app, &model_name).await?;

        match engine {
            ModelEngine::Whisper => {
                let mut manager = whisper_state.write().await;
                manager.delete_model_file(&model_name)?;
            }
            ModelEngine::Parakeet => {
                parakeet_manager.delete_model(&app, &model_name).await?;
            }
        }

        Ok::<ModelEngine, String>(engine)
    }
    .await;

    let engine = match result {
        Ok(engine) => engine,
        Err(error) => {
            clear_active_download(&active_downloads, &model_name);
            return Err(error);
        }
    };

    // Emit model-deleted event
    use tauri::Emitter;
    let _ = app.emit(
        "model-deleted",
        serde_json::json!({
            "model": model_name.clone(),
            "engine": engine.as_str()
        }),
    );

    // Refresh tray menu so the deleted model is removed from tray selection
    if let Err(e) = crate::commands::settings::update_tray_menu(app.clone()).await {
        log::warn!("Failed to update tray menu after model deletion: {}", e);
    }

    clear_active_download(&active_downloads, &model_name);
    Ok(())
}

#[tauri::command]
pub async fn list_downloaded_models(
    state: State<'_, RwLock<WhisperManager>>,
) -> Result<Vec<String>, String> {
    let manager = state.read().await;
    Ok(manager.list_downloaded_files())
}

#[tauri::command]
pub async fn verify_model(
    app: AppHandle,
    model_name: String,
    state: State<'_, RwLock<WhisperManager>>,
) -> Result<(), String> {
    log::info!("Verifying model: {}", model_name);

    // Get model info and check if it exists
    let (model_info, model_path) = {
        let manager = state.read().await;
        let info = manager
            .get_models_status()
            .get(&model_name)
            .ok_or(format!("Model '{}' not found", model_name))?
            .clone();
        let path = manager
            .get_model_path(&model_name)
            .ok_or(format!("Model '{}' path not found", model_name))?;
        (info, path)
    };

    // Check if file exists
    if !model_path.exists() {
        log::warn!("Model file does not exist");
        return Err(format!("Model file not found: {}", model_name));
    }

    // Check file size
    let metadata = tokio::fs::metadata(&model_path)
        .await
        .map_err(|e| format!("Cannot read model file metadata: {}", e))?;

    let file_size = metadata.len();
    let expected_size = model_info.size;

    // Allow 5% tolerance for size differences
    let size_tolerance = (expected_size as f64 * 0.05) as u64;
    let min_size = expected_size.saturating_sub(size_tolerance);

    if file_size < min_size {
        log::warn!(
            "Model '{}' file size {} is less than expected minimum {}",
            model_name,
            file_size,
            min_size
        );

        // Delete the corrupted file
        if let Err(e) = tokio::fs::remove_file(&model_path).await {
            log::error!("Failed to delete corrupted model file: {}", e);
        }

        // Update manager status
        {
            let mut manager = state.write().await;
            manager.refresh_downloaded_status();
        }

        return Err(format!(
            "Model '{}' is corrupted and has been deleted. Please re-download.",
            model_name
        ));
    }

    // File looks good - mark as downloaded
    {
        let mut manager = state.write().await;
        if let Some(info) = manager.get_models_status_mut().get_mut(&model_name) {
            info.downloaded = true;
        }
    }

    log::info!("Model '{}' verified successfully", model_name);

    // Emit verification success event
    let _ = app.emit("model-verified", model_name.clone());

    Ok(())
}

#[tauri::command]
pub async fn preload_model(
    app: AppHandle,
    model_name: String,
    state: State<'_, RwLock<WhisperManager>>,
) -> Result<(), String> {
    use crate::whisper::cache::TranscriberCache;
    use tauri::async_runtime::Mutex as AsyncMutex;

    // Check license status before preloading
    log::info!("[Preload] Checking license status before preload_model");
    let license_status = check_license_status_internal(&app).await?;
    if matches!(
        license_status.status,
        LicenseState::Expired | LicenseState::None
    ) {
        return Err("License required to preload models".to_string());
    }

    log::info!("Preloading model: {}", model_name);

    // Get model path
    let model_path = {
        let manager = state.read().await;
        manager
            .get_model_path(&model_name)
            .ok_or(format!("Model '{}' not found", model_name))?
    };

    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    let _local_model_gate = crate::parakeet::onnx::LOCAL_MODEL_GATE.lock().await;
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    let still_selected = || {
        app.store("settings").ok().is_some_and(|store| {
            let engine = store
                .get("current_model_engine")
                .and_then(|v| v.as_str().map(str::to_owned));
            let model = store
                .get("current_model")
                .and_then(|v| v.as_str().map(str::to_owned));
            crate::parakeet::onnx::selected_model_matches(
                engine.as_deref(),
                model.as_deref(),
                "whisper",
                &model_name,
            )
        })
    };
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    if !still_selected() {
        return Err("Whisper preload was superseded by another model selection".into());
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    app.state::<crate::parakeet::ParakeetManager>()
        .unload_onnx()
        .await;

    // On Windows with GPU acceleration, warm the Vulkan sidecar so the first transcription
    // after a manual preload isn't slow. No-op on non-Windows / CPU mode; when it does not
    // warm, fall through to loading the CPU transcriber cache.
    if crate::transcription::engines::warm_whisper_gpu_sidecar_on_model_preload(&app, &model_path)
        .await
    {
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        if !still_selected() {
            app.state::<crate::whisper::gpu_sidecar::GpuSidecarClient>()
                .abort_active_process()
                .await;
            return Err("Whisper preload was superseded by another model selection".into());
        }
        log::info!(
            "Model '{}' preloaded successfully in Vulkan sidecar",
            model_name
        );
        return Ok(());
    }

    // Load the model into the CPU transcriber cache.
    {
        let cache_state = app.state::<AsyncMutex<TranscriberCache>>();
        let mut cache = cache_state.lock().await;
        let speed_mode = crate::commands::settings::read_whisper_speed_mode(&app);
        cache.get_or_create(&model_path, speed_mode)?;
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        if !still_selected() {
            cache.clear();
            return Err("Whisper preload was superseded by another model selection".into());
        }
    }

    log::info!("Model '{}' preloaded successfully", model_name);

    Ok(())
}
