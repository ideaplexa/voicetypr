use super::{
    get_settings, normalize_stored_transcription_acceleration, save_quick_setting, save_settings,
    sync_running_sharing_server_to_model, QuickSetting,
};
use crate::parakeet::ParakeetManager;
use crate::remote::lifecycle::RemoteServerManager;
use crate::remote::settings::RemoteSettings;
use crate::whisper::manager::WhisperManager;
use serde_json::json;
use std::sync::atomic::{AtomicU64, Ordering};
use tauri::async_runtime::Mutex as AsyncMutex;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_store::StoreExt;

/// Generation counter for tray menu updates to prevent race conditions.
/// Each update increments this and checks if it's still current before applying.
static TRAY_MENU_GENERATION: AtomicU64 = AtomicU64::new(0);

#[tauri::command]
pub async fn set_global_shortcut(app: AppHandle, shortcut: String) -> Result<(), String> {
    log::info!(
        "Updating global shortcut ({})",
        if shortcut.is_empty() { "clear" } else { "set" }
    );

    if shortcut.len() > 100 {
        log::error!("Invalid shortcut format: too long");
        return Err("Invalid shortcut format".to_string());
    }

    // Saves inside the writer lock; a failed save is rolled back there, so
    // rebuild_engine_bindings cannot apply a change that was not persisted.
    crate::trigger::policy::write_recording_keys(&app, |saved| {
        Ok(crate::trigger::policy::RecordingKeys {
            hotkey: shortcut,
            ..saved.clone()
        })
    })?;

    crate::trigger::engine_host::rebuild_engine_bindings(&app);
    log::info!("Successfully updated global shortcut");

    Ok(())
}

#[tauri::command]
pub async fn set_model_from_tray(app: AppHandle, model_name: String) -> Result<(), String> {
    use crate::commands::remote::selection::{select, Selection};
    let target = match model_name.strip_prefix("remote_") {
        Some(id) => Selection::TrayPeer(id),
        None => Selection::TrayModel(&model_name),
    };
    select(
        &app,
        &app.state::<AsyncMutex<RemoteSettings>>(),
        app.try_state::<AsyncMutex<RemoteServerManager>>()
            .as_deref(),
        target,
    )
    .await?;
    if matches!(target, Selection::TrayPeer(_)) {
        return Ok(());
    }

    // Get current settings
    let mut settings = get_settings(app.clone()).await?;

    let engine = if model_name == "tinyasr" {
        "tinyasr".to_owned()
    } else if let Some(p) = crate::cloud_stt::CloudProvider::from_id(&model_name) {
        p.id().to_string()
    } else {
        let whisper_state = app.state::<tauri::async_runtime::RwLock<WhisperManager>>();
        let whisper_has = {
            let guard = whisper_state.read().await;
            guard.get_models_status().contains_key(&model_name)
        };

        if whisper_has {
            "whisper".to_string()
        } else {
            let parakeet_manager = app.state::<ParakeetManager>();
            let is_parakeet = parakeet_manager
                .list_models()
                .into_iter()
                .any(|m| m.name == model_name);
            if is_parakeet {
                "parakeet".to_string()
            } else {
                log::warn!(
                    "set_model_from_tray: model '{}' not found in registries; defaulting to whisper",
                    model_name
                );
                "whisper".to_string()
            }
        }
    };

    // Update the model
    settings.current_model = model_name.clone();
    settings.current_model_engine = engine.clone();
    // Save settings (this will also preload the model)
    save_settings(
        app.clone(),
        settings,
        None,
        Some(vec!["current_model".into(), "current_model_engine".into()]),
    )
    .await?;

    // Keep a running sharing server truthful after the selected model changes
    sync_running_sharing_server_to_model(&app, &model_name, &engine).await?;

    // Update the tray menu to reflect the new selection
    update_tray_menu(app.clone()).await?;

    // Emit event to update UI only after successful tray menu update
    if let Err(e) = app.emit(
        "model-changed",
        json!({
            "model": model_name,
            "engine": engine
        }),
    ) {
        log::warn!("Failed to emit model-changed event: {}", e);
        // Return error to caller so they know the UI might be out of sync
        return Err(format!("Failed to emit model-changed event: {}", e));
    }

    Ok(())
}

/// Increment the tray menu generation and return the new value.
/// Used by callers who want to spawn background updates.
#[cfg(test)]
pub(super) fn save_pill_indicator_mode<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
    mode: &str,
) {
    store.set("pill_indicator_mode", json!(mode));
    store.delete("show_pill_indicator");
}

pub fn next_tray_menu_generation() -> u64 {
    TRAY_MENU_GENERATION.fetch_add(1, Ordering::SeqCst) + 1
}

/// Get the current tray menu generation.
pub fn current_tray_menu_generation() -> u64 {
    TRAY_MENU_GENERATION.load(Ordering::SeqCst)
}

#[tauri::command]
pub async fn update_tray_menu(app: AppHandle) -> Result<(), String> {
    update_tray_menu_with_generation(app, Some(next_tray_menu_generation())).await
}

/// Update tray menu with optional generation check.
/// If generation is provided, the update will be skipped if a newer generation was requested.
pub async fn update_tray_menu_with_generation(
    app: AppHandle,
    my_generation: Option<u64>,
) -> Result<(), String> {
    use std::time::Instant;
    let start_time = Instant::now();

    let gen_info = my_generation
        .map(|g| format!(" (gen={})", g))
        .unwrap_or_default();
    log::debug!("⏱️ [TRAY TIMING] update_tray_menu called{}", gen_info);

    let generation = my_generation.unwrap_or_else(next_tray_menu_generation);
    if !crate::menu::refresh::wait_for_latest(&TRAY_MENU_GENERATION, generation).await {
        return Ok(());
    }

    // Build the new menu
    log::debug!(
        "⏱️ [TRAY TIMING] Building tray menu...{} (+{}ms)",
        gen_info,
        start_time.elapsed().as_millis()
    );
    let Some(new_menu) = crate::menu::tray::build_tray_menu_if_current(&app, generation)
        .await
        .map_err(|e| format!("Failed to build tray menu: {}", e))?
    else {
        return Ok(());
    };
    log::debug!(
        "⏱️ [TRAY TIMING] Tray menu built{} (+{}ms)",
        gen_info,
        start_time.elapsed().as_millis()
    );

    // Check if this update is still current (if generation was provided)
    if let Some(my_gen) = my_generation {
        let current_gen = current_tray_menu_generation();
        if my_gen < current_gen {
            log::debug!(
                "⏱️ [TRAY TIMING] Skipping stale tray menu update (gen={} < current={})",
                my_gen,
                current_gen
            );
            return Ok(());
        }
    }

    if generation != current_tray_menu_generation() {
        return Ok(());
    }

    // Marshal tray lookup, menu replacement, runtime install, and TrayIcon drop
    // onto the main UI thread: `tray-icon` holds a non-atomic `Rc<RefCell<...>>`
    // that must never be cloned or dropped from async worker threads.
    let (tx, rx) = tokio::sync::oneshot::channel();
    let main_app = app.clone();
    let menu_for_main = new_menu;
    app.run_on_main_thread(move || {
        if my_generation.is_some_and(|my_gen| my_gen < current_tray_menu_generation())
            || generation != current_tray_menu_generation()
        {
            let _ = tx.send(Ok(()));
            return;
        }
        let result = if let Some(tray) = main_app.tray_by_id("main") {
            log::debug!(
                "⏱️ [TRAY TIMING] Setting tray menu...{} (+{}ms)",
                gen_info,
                start_time.elapsed().as_millis()
            );
            match tray.set_menu(Some(menu_for_main.clone())) {
                Ok(()) => {
                    crate::menu::runtime::install(&menu_for_main);
                    log::debug!(
                        "⏱️ [TRAY TIMING] Tray menu set{} - total: {}ms",
                        gen_info,
                        start_time.elapsed().as_millis()
                    );
                    Ok(())
                }
                Err(e) => Err(format!("Failed to set tray menu: {}", e)),
            }
        } else {
            log::warn!("Tray icon not found");
            Ok(())
        };
        let _ = tx.send(result);
    })
    .map_err(|e| format!("Failed to schedule tray menu update: {}", e))?;

    rx.await
        .map_err(|_| "Tray menu update ended before returning a result".to_string())?
}

/// Set the selected microphone device
#[tauri::command]
pub async fn set_audio_device(app: AppHandle, device_name: Option<String>) -> Result<(), String> {
    log::info!("Changing audio device");

    if get_settings(app.clone()).await?.selected_microphone == device_name {
        return Ok(());
    }

    // Use generation-bound cancellation, not a bare recorder stop: it owns
    // capture-file release, writer finalization, media restoration and ensures
    // a newer take started concurrently can never be cancelled.
    let recorder_state = app.state::<crate::commands::audio::RecorderState>();
    let active_take = {
        let recorder = recorder_state
            .inner()
            .0
            .lock()
            .map_err(|e| format!("Failed to acquire recorder lock: {}", e))?;
        if recorder.is_recording() {
            let generation = crate::commands::audio::current_recording_generation();
            Some((generation, recorder.audio_observed()))
        } else {
            None
        }
    };
    if let Some((generation, audio_observed)) = active_take {
        // Only cancel if this exact generation is still current. A take that
        // has not heard real audio yet loses nothing — a dead-mic take the user
        // is switching away from — so it gets a ready-to-retry cue instead of
        // the failure notice; restarting capture in place would have to
        // re-enter the hotkey/generation contract (invariants 3-4).
        log::info!("Cancelling the current take because the microphone changed");
        if crate::recording::take::TakeId::new(generation)
            .cancel_if_current(app.clone())
            .await?
        {
            crate::outcome::present(
                &app,
                crate::outcome::Scope::take(generation),
                if audio_observed {
                    crate::outcome::Outcome::TakeEnded(crate::outcome::TakeEnded::MicrophoneChanged)
                } else {
                    crate::outcome::Outcome::Note(crate::recording::island::Note::MicSwitched)
                },
            );
        }
    }

    save_quick_setting(&app, QuickSetting::Microphone(device_name)).await?;

    // Update tray menu to reflect the change
    update_tray_menu(app.clone()).await?;

    // Emit event to notify frontend - just emit a signal, frontend will reload settings
    if let Err(e) = app.emit("audio-device-changed", ()) {
        log::warn!("Failed to emit audio-device-changed event: {}", e);
    }

    log::info!("Audio device changed");
    Ok(())
}

/// Get the current autostart status from the OS.
/// Returns the actual OS-level autostart enabled state.
#[tauri::command]
pub async fn get_autostart_status(app: AppHandle) -> Result<bool, String> {
    use tauri_plugin_autostart::ManagerExt;
    let autolaunch = app.autolaunch();
    autolaunch.is_enabled().map_err(|e| {
        log::warn!("Failed to check autostart status: {}", e);
        e.to_string()
    })
}

/// Set autostart enabled/disabled at the OS level and persist the actual state.
/// Returns the actual OS-level state after the mutation (may differ from requested
/// if the OS call failed).
#[tauri::command]
pub async fn set_autostart(app: AppHandle, enabled: bool) -> Result<bool, String> {
    use tauri_plugin_autostart::ManagerExt;
    let autolaunch = app.autolaunch();

    if enabled {
        if let Err(e) = autolaunch.enable() {
            log::warn!("Failed to enable autostart: {}", e);
        }
    } else if let Err(e) = autolaunch.disable() {
        log::warn!("Failed to disable autostart: {}", e);
    }

    // Query actual state — the OS mutation may have failed silently.
    let actual = autolaunch.is_enabled().map_err(|e| {
        log::warn!("Failed to verify autostart state after mutation: {}", e);
        e.to_string()
    })?;

    // Persist actual state to settings store.
    let store = app.store("settings").map_err(|e| e.to_string())?;
    store.set("launch_at_startup", json!(actual));

    log::info!("Autostart set: requested={}, actual={}", enabled, actual);

    Ok(actual)
}

#[tauri::command]
pub async fn get_transcription_acceleration_status(
    app: AppHandle,
) -> Result<crate::whisper::gpu_sidecar::AccelerationRuntimeStatus, String> {
    let settings = get_settings(app.clone()).await?;
    let mode =
        normalize_stored_transcription_acceleration(Some(&settings.transcription_acceleration));

    if mode == "cpu" {
        return Ok(crate::whisper::gpu_sidecar::AccelerationRuntimeStatus {
            mode,
            effective_backend: "cpu".to_string(),
            gpu_available: None,
            message: "CPU mode is selected. GPU acceleration will not be used.".to_string(),
            last_error: None,
            diagnostic_code: "cpu_selected".to_string(),
            recommended_action: "none".to_string(),
        });
    }

    #[cfg(not(target_os = "windows"))]
    {
        Ok(crate::whisper::gpu_sidecar::AccelerationRuntimeStatus {
            mode,
            effective_backend: if cfg!(target_os = "macos") {
                "metal".to_string()
            } else {
                "cpu".to_string()
            },
            gpu_available: None,
            message: "This acceleration setting applies to Windows Vulkan builds.".to_string(),
            last_error: None,
            diagnostic_code: "unsupported_platform".to_string(),
            recommended_action: "none".to_string(),
        })
    }

    #[cfg(target_os = "windows")]
    {
        let client = app.state::<crate::whisper::gpu_sidecar::GpuSidecarClient>();
        let mut status = client.status().await;
        status.mode = mode;
        Ok(status)
    }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn should_return_structured_refusal_status(
    status: &crate::whisper::gpu_sidecar::AccelerationRuntimeStatus,
) -> bool {
    crate::whisper::gpu_sidecar::is_permanent_gpu_refusal_code(&status.diagnostic_code)
}

#[tauri::command]
pub async fn test_transcription_acceleration(
    app: AppHandle,
) -> Result<crate::whisper::gpu_sidecar::AccelerationRuntimeStatus, String> {
    #[cfg(not(target_os = "windows"))]
    {
        get_transcription_acceleration_status(app).await
    }

    #[cfg(target_os = "windows")]
    {
        let settings = get_settings(app.clone()).await?;
        if settings.current_model_engine != "whisper" {
            return Err(
                "GPU acceleration testing is only available for local Whisper models.".to_string(),
            );
        }

        let whisper_state = app.state::<tauri::async_runtime::RwLock<WhisperManager>>();
        let model_path = {
            let manager = whisper_state.read().await;
            manager
                .get_model_path(&settings.current_model)
                .ok_or_else(|| {
                    "Select or download a local Whisper model before testing GPU acceleration."
                        .to_string()
                })?
        };

        let mode =
            normalize_stored_transcription_acceleration(Some(&settings.transcription_acceleration));
        let client = app.state::<crate::whisper::gpu_sidecar::GpuSidecarClient>();
        // Unload the failed sidecar (mirror transcription/warm-preload) so its model doesn't stay resident.
        if let Err(error) = client.probe(&app, &model_path, &mode).await {
            client.abort_active_process().await;
            let status = client.status().await;
            if should_return_structured_refusal_status(&status) {
                return Ok(status);
            }
            return Err(error);
        }
        Ok(client.status().await)
    }
}

#[cfg(test)]
mod tests {
    use super::should_return_structured_refusal_status;
    use crate::whisper::gpu_sidecar::AccelerationRuntimeStatus;

    fn status_with_code(code: &str) -> AccelerationRuntimeStatus {
        AccelerationRuntimeStatus {
            mode: "auto".into(),
            effective_backend: "cpu".into(),
            gpu_available: Some(false),
            message: "refused".into(),
            last_error: Some(code.into()),
            diagnostic_code: code.into(),
            recommended_action: "gpu_refused".into(),
        }
    }

    #[test]
    fn permanent_gpu_and_isa_refusals_return_structured_status_to_ui() {
        for code in ["no_suitable_gpu", "gpu_unsuitable", "cpu_isa_unsupported"] {
            assert!(
                should_return_structured_refusal_status(&status_with_code(code)),
                "expected structured refusal return for {code}"
            );
        }
        for code in ["sidecar_timeout", "vulkan_loader_missing", "ready"] {
            assert!(
                !should_return_structured_refusal_status(&status_with_code(code)),
                "did not expect structured refusal return for {code}"
            );
        }
    }
}
