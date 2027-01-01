use std::time::Instant;
use tauri::async_runtime::{Mutex as AsyncMutex, RwLock as AsyncRwLock};
use tauri::{Emitter, Manager};
use tauri_plugin_store::StoreExt;

use crate::recognition::auto_select_model_if_needed;
use crate::state::{emit_to_window, AppState};
#[cfg(target_os = "macos")]
use crate::titlebar;
use crate::utils::logger::*;
use crate::{cloud_stt, parakeet, whisper};

pub(crate) fn should_start_hidden(
    has_model: bool,
    onboarding_completed: bool,
    remote_active: bool,
) -> bool {
    has_model && onboarding_completed && !remote_active
}

/// What stops an enabled Polish from running at startup: the event the main
/// window already listens to, with its message.
fn startup_polish_problem(
    agent_cli: bool,
    has_api_key: bool,
    model: &str,
) -> Option<(&'static str, &'static str)> {
    if agent_cli {
        None
    } else if !has_api_key {
        Some((
            "ai-enhancement-auth-error",
            "Polish is on, but its API key is missing",
        ))
    } else if model.is_empty() {
        Some((
            "ai-enhancement-error",
            "Polish is on, but no model is selected. Choose one in Polish.",
        ))
    } else {
        None
    }
}

/// Show the main window and keep the macOS Dock icon in sync. Single entry point so
/// no caller forgets to reveal the Dock icon when the window becomes visible.
/// The single-instance callback and async startup checks can run on workers.
pub(crate) fn show_main_window(app: &tauri::AppHandle) {
    let main_thread_app = app.clone();
    if app
        .run_on_main_thread(move || {
            if let Some(window) = main_thread_app.get_webview_window("main") {
                let _ = window.unminimize();
                crate::utils::window_fit::fit_to_work_area(&window);
                if window.show().is_ok() {
                    crate::pill::level::main_window_visibility_changed(&window, true);
                }
                #[cfg(target_os = "macos")]
                titlebar::align(&window);
                let _ = window.set_focus();
                #[cfg(target_os = "macos")]
                show_dock_icon(&main_thread_app);
            }
        })
        .is_err()
    {
        log::warn!("Could not schedule main window display on the main thread");
    }
}

/// Hide the main window and the macOS Dock icon — back to the menubar/tray.
/// Startup model validation must not treat a cloud engine's selection (the
/// provider id stored as `current_model`) as an unknown Whisper model.
fn cloud_selection_is_kept(engine: &str) -> bool {
    cloud_stt::CloudProvider::from_id(engine).is_some()
}

pub(crate) fn hide_main_window(app: &tauri::AppHandle) -> bool {
    // If the system tray failed to create (e.g. the Windows shell notification
    // area wasn't ready at startup), hiding the window would leave the app
    // running with no way to bring it back. Keep the window visible instead.
    if !crate::app_tray::tray_is_available(app) {
        log::warn!("No tray icon present; keeping main window visible instead of hiding to tray");
        return false;
    }
    let Some(window) = app.get_webview_window("main") else {
        log::warn!("Main window is unavailable; could not hide it to the tray");
        return false;
    };
    if let Err(e) = window.hide() {
        log::error!("Failed to hide main window: {}", e);
        return false;
    }
    crate::pill::level::main_window_visibility_changed(&window, false);
    #[cfg(target_os = "macos")]
    hide_dock_icon(app);
    true
}

pub(crate) fn start_pill_startup(app: &tauri::App) {
    // Show pill on startup if pill_indicator_mode is "always"
    let app_handle_for_pill = app.handle().clone();
    tauri::async_runtime::spawn(async move {
        // Wait for frontend to be ready (Vite in dev mode, bundled files in prod)
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;

        // Check if pill_indicator_mode setting is "always"
        let pill_mode = if let Ok(store) = app_handle_for_pill.store("settings") {
            let stored_mode = store
                .get("pill_indicator_mode")
                .and_then(|v| v.as_str().map(|s| s.to_string()));
            let legacy_show = store.get("show_pill_indicator").and_then(|v| v.as_bool());
            let resolved = crate::commands::settings::resolve_pill_indicator_mode(
                stored_mode.clone(),
                legacy_show,
                crate::commands::settings::Settings::default().pill_indicator_mode,
            );
            log::info!(
                "Startup: pill_indicator_mode resolved='{}' stored={:?} legacy_show={:?}",
                resolved,
                stored_mode,
                legacy_show
            );
            resolved
        } else {
            let default_mode = crate::commands::settings::Settings::default().pill_indicator_mode;
            log::info!(
                "Startup: pill_indicator_mode using default='{}' (settings store unavailable)",
                default_mode
            );
            default_mode
        };

        log::info!(
            "Startup: pill_indicator_mode='{}', will show pill={}",
            pill_mode,
            pill_mode == "always"
        );

        // Pre-create the hidden pill window (idle, never focused) so the first
        // recording only shows it. Skipped for the "never" mode.
        let window_manager = app_handle_for_pill.state::<AppState>().get_window_manager();
        if let Some(window_manager) = window_manager {
            match window_manager.precreate_pill_window().await {
                Ok(true) => log::info!("Startup: pill window pre-created hidden"),
                Ok(false) => {}
                Err(e) => log::warn!("Failed to pre-create pill window: {}", e),
            }
        }

        // Only show pill on startup if mode is "always"
        if pill_mode == "always"
            && app_handle_for_pill
                .store("settings")
                .ok()
                .and_then(|store| store.get("onboarding_completed"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
        {
            log::info!("Startup: Showing pill because mode is 'always'");
            if let Err(e) = crate::commands::window::show_pill_widget(app_handle_for_pill).await {
                log::warn!("Failed to show pill on startup: {}", e);
            }
        }
    });
}

/// Perform essential startup checks
pub(crate) async fn perform_startup_checks(app: tauri::AppHandle) {
    let checks_start = Instant::now();
    log_start("STARTUP_CHECKS");
    log_with_context(
        log::Level::Debug,
        "Running startup checks",
        &[("stage", "comprehensive_validation")],
    );

    let app_for_license = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(err) =
            crate::commands::license::check_license_status_internal(&app_for_license).await
        {
            log::warn!(
                "Failed to warm runtime license cache during startup checks: {}",
                err
            );
        }
    });

    if let Some(remote_settings) =
        app.try_state::<AsyncMutex<crate::remote::settings::RemoteSettings>>()
    {
        if let Err(err) = crate::commands::remote::refresh_active_remote_server_status_impl(
            &app,
            &remote_settings,
        )
        .await
        {
            log::warn!(
                "Failed to refresh active remote status during startup checks: {}",
                err
            );
        }
    }

    parakeet::preload::recover_downloads(&app).await;

    let availability = crate::recognition::emit_recognition_availability(&app).await;

    log_model_operation(
        "AVAILABILITY_CHECK",
        "all",
        if availability.any_available() {
            "AVAILABLE"
        } else {
            "NONE_FOUND"
        },
        None,
    );

    if availability.any_available() {
        if let Err(e) = auto_select_model_if_needed(&app, &availability).await {
            log::warn!("Failed to auto-select default model: {}", e);
        }
        if availability.remote_available {
            let onboarding_completed = app
                .store("settings")
                .ok()
                .and_then(|store| store.get("onboarding_completed").and_then(|v| v.as_bool()))
                .unwrap_or(false);

            if onboarding_completed {
                hide_main_window(&app);
            }
        }
    }

    if !availability.any_available() {
        log::warn!("⚠️  No speech recognition engines are ready");
        let _ = app.emit("no-models-on-startup", ());
        show_main_window(&app);
    } else {
        log::info!("✅ At least one speech recognition engine is ready");
    }

    // Validate AI settings if enabled
    if let Ok(store) = app.store("settings") {
        let ai_enabled = store
            .get("ai_enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        if ai_enabled {
            let provider = store
                .get("ai_provider")
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .unwrap_or_default();

            let model = store
                .get("ai_model")
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .unwrap_or_default();

            // Local CLI providers need no API key and may use the CLI's default model.
            let agent_cli = crate::ai::catalog::runtime_kind(&provider) == Some("agent_cli");
            use crate::commands::ai::get_ai_settings;
            match get_ai_settings(app.clone()).await {
                Ok(settings) => {
                    match startup_polish_problem(agent_cli, settings.has_api_key, &model) {
                        // The key or model may be back in a moment (a locked
                        // keychain, say), so the user's choice stays saved;
                        // until then takes go out unpolished and the tray,
                        // like this message, says what is missing.
                        Some((event, message)) => {
                            log::warn!("Polish is on but not ready for provider: {}", provider);
                            let _ = emit_to_window(&app, "main", event, message);
                        }
                        None => log::info!("AI enhancement ready: {}", provider),
                    }
                }
                Err(e) => {
                    log::error!("Failed to check AI settings: {}", e);
                }
            }
        }
    }

    let mut autoload_parakeet_model: Option<String> = None;
    let mut selection_was_reset = false;

    // Pre-check recording settings
    if let Ok(store) = app.store("settings") {
        // Validate speech language setting and keep the legacy key in sync.
        let speech_language = store
            .get("speech_language")
            .or_else(|| store.get("language"))
            .and_then(|v| v.as_str().map(|s| s.to_string()));

        if let Some(lang) = speech_language {
            let engine = store.get("current_model_engine");
            let validated = crate::tinyasr::catalog::speech_code(
                engine
                    .as_ref()
                    .and_then(|v| v.as_str())
                    .unwrap_or("whisper"),
                &lang,
            );
            if validated != lang.as_str() {
                log::warn!(
                    "Invalid speech language '{}' in settings, resetting to '{}'",
                    lang,
                    validated
                );
                store.set(
                    "speech_language",
                    serde_json::Value::String(validated.to_string()),
                );
                store.set("language", serde_json::Value::String(validated.to_string()));
                let _ = store.save();
            }
        }

        // Check current model is still available based on engine type
        let mut _model_available = false;
        if let Some(current_model) = store
            .get("current_model")
            .and_then(|v| v.as_str().map(|s| s.to_string()))
        {
            if !current_model.is_empty() {
                // Get the engine type to determine which manager to check
                let engine = store
                    .get("current_model_engine")
                    .and_then(|v| v.as_str().map(|s| s.to_string()))
                    .unwrap_or_else(|| "whisper".to_string());

                if cloud_selection_is_kept(&engine) {
                    // Cloud engines (Soniox, Deepgram, …) store the provider id as
                    // the model; there is no local file to validate, and treating
                    // it as a Whisper id would reset the user's choice on every
                    // launch. Key readiness is checked before recording.
                    log::debug!("Keeping cloud model selection for engine '{}'", engine);
                } else if engine == "tinyasr" {
                    _model_available = crate::tinyasr::manager::ready(&app, "auto");
                } else if engine == "parakeet" {
                    // Check ParakeetManager for Parakeet models
                    if let Some(parakeet_manager) = app.try_state::<parakeet::ParakeetManager>() {
                        let models = parakeet_manager.list_models_for_selection(&current_model);
                        // Is the selected id a known catalog entry (downloaded or not)?
                        let model_known = models.iter().any(|m| m.name == current_model);
                        if let Some(status) = models.iter().find(|m| m.name == current_model) {
                            _model_available = status.downloaded;
                            if parakeet::preload::selected_parakeet_preload_candidate(
                                &engine,
                                &current_model,
                                status.downloaded,
                            )
                            .is_some()
                                && !parakeet::preload::coreml_preload_skipped(&app, &current_model)
                            {
                                autoload_parakeet_model = Some(current_model.clone());
                            }
                        }
                        if model_known {
                            // Registered model: keep the selection even when the
                            // on-disk file is missing, so the dashboard / Repair
                            // flow and `requires_setup` can recover it.
                            if !_model_available {
                                log::warn!(
                                    "Current Parakeet model '{}' is registered but not on disk; keeping selection",
                                    current_model
                                );
                            }
                        } else {
                            // Unknown id (e.g. removed from the registry): fall
                            // back to auto-select instead of being stuck on an
                            // unloadable model.
                            log::warn!(
                                "Current Parakeet model '{}' is not a known catalog entry; resetting selection",
                                current_model
                            );
                            store.set("current_model", serde_json::Value::String(String::new()));
                            store.set(
                                "current_model_engine",
                                serde_json::Value::String("whisper".to_string()),
                            );
                            let _ = store.save();
                            selection_was_reset = true;
                        }
                    }
                } else {
                    // Check WhisperManager for Whisper models (default)
                    if let Some(whisper_manager) =
                        app.try_state::<AsyncRwLock<whisper::manager::WhisperManager>>()
                    {
                        let guard = whisper_manager.read().await;
                        // Is the selected id a known registered Whisper model?
                        let model_known = guard.get_models_status().contains_key(&current_model);
                        let downloaded = guard.get_downloaded_model_names();
                        _model_available = downloaded.contains(&current_model);
                        if model_known {
                            // Registered model: keep the selection even when the
                            // on-disk file is missing, so the dashboard / Repair
                            // flow and `requires_setup` can recover it.
                            if !_model_available {
                                log::warn!(
                                    "Current Whisper model '{}' is registered but not on disk; keeping selection",
                                    current_model
                                );
                            }
                        } else {
                            // Unknown id (e.g. removed from the registry): fall
                            // back to auto-select instead of being stuck on an
                            // unloadable model.
                            log::warn!(
                                "Current Whisper model '{}' is not a known catalog entry; resetting selection",
                                current_model
                            );
                            store.set("current_model", serde_json::Value::String(String::new()));
                            let _ = store.save();
                            selection_was_reset = true;
                        }
                    }
                }
            }
        }
    }

    // A removed/unknown selection was cleared above. The earlier
    // `auto_select_model_if_needed` ran while the stale id was still set (so it
    // no-op'd); re-run it now that the selection is empty so a downloaded model
    // is chosen instead of leaving the user with no selection.
    if selection_was_reset && availability.any_available() {
        if let Err(e) = auto_select_model_if_needed(&app, &availability).await {
            log::warn!(
                "Failed to auto-select after clearing unknown model selection: {}",
                e
            );
        }
    }

    if let Some(model_name) = autoload_parakeet_model {
        if let Some(parakeet_manager) = app.try_state::<parakeet::ParakeetManager>() {
            let load_seq = parakeet::preload::begin_load(&app, &model_name);
            #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
            let load_result = parakeet_manager
                .preload_selected_onnx(&app, &model_name)
                .await;
            #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
            let load_result = parakeet_manager
                .load_model(&app, &model_name)
                .await
                .map(|()| parakeet::manager::PreloadOutcome::Loaded);
            match load_result {
                Ok(parakeet::manager::PreloadOutcome::Loaded) => {
                    log::info!("✅ Parakeet model '{}' autoloaded from cache", model_name);
                    match parakeet_manager.warmup(&app).await {
                        Ok(Some(ms)) => {
                            log::info!("✅ Parakeet model '{}' warmed in {}ms", model_name, ms)
                        }
                        Ok(None) => log::info!("Parakeet warmup skipped for '{}'", model_name),
                        Err(err) => {
                            log::warn!("Failed to warm Parakeet model '{}': {}", model_name, err)
                        }
                    }
                }
                Ok(parakeet::manager::PreloadOutcome::Superseded) => {}
                Err(ref err) => {
                    log::warn!(
                        "Failed to autoload Parakeet model '{}': {}",
                        model_name,
                        err
                    );
                    let message = format!(
                        "Unable to load Parakeet model '{}'. Please re-download it.",
                        model_name
                    );
                    let _ = app.emit("parakeet-unavailable", message.clone());
                }
            }
            parakeet::preload::end_load(&app, load_seq, load_result.as_ref().err());
        }
    }

    // Log startup checks completion
    log_complete("STARTUP_CHECKS", checks_start.elapsed().as_millis() as u64);
    log_with_context(
        log::Level::Debug,
        "Startup checks complete",
        &[("status", "all_checks_completed")],
    );
    log::info!(
        "✅ Startup checks COMPLETED in {}ms",
        checks_start.elapsed().as_millis()
    );
}

// Helper functions for macOS dock icon visibility
#[cfg(target_os = "macos")]
pub fn show_dock_icon(app: &tauri::AppHandle) {
    let _ = app.set_activation_policy(tauri::ActivationPolicy::Regular);
    log::debug!("Dock icon shown (ActivationPolicy::Regular)");
}
#[cfg(target_os = "macos")]
pub fn hide_dock_icon(app: &tauri::AppHandle) {
    let _ = app.set_activation_policy(tauri::ActivationPolicy::Accessory);
    log::debug!("Dock icon hidden (ActivationPolicy::Accessory)");
}

#[cfg(test)]
mod startup_selection_tests {
    use super::{cloud_selection_is_kept, should_start_hidden, startup_polish_problem};

    #[test]
    fn incomplete_onboarding_with_a_model_starts_visible() {
        assert!(!should_start_hidden(true, false, false));
    }

    #[test]
    fn completed_onboarding_with_a_model_and_no_remote_starts_hidden() {
        assert!(should_start_hidden(true, true, false));
    }

    #[test]
    fn active_remote_starts_visible_until_startup_checks_finish() {
        for has_model in [false, true] {
            for onboarding_completed in [false, true] {
                assert!(!should_start_hidden(has_model, onboarding_completed, true));
            }
        }
    }

    #[test]
    fn no_model_starts_visible() {
        for onboarding_completed in [false, true] {
            assert!(!should_start_hidden(false, onboarding_completed, false));
        }
    }

    #[test]
    fn cloud_engine_selection_is_kept_at_startup() {
        for engine in [
            "soniox",
            "deepgram",
            "openai",
            "groq",
            "cohere",
            "gemini",
            "muse",
            "assemblyai",
        ] {
            assert!(cloud_selection_is_kept(engine), "{engine}");
        }
        for engine in ["whisper", "parakeet", "", "remote"] {
            assert!(!cloud_selection_is_kept(engine), "{engine}");
        }
    }
    #[test]
    fn polish_that_cannot_run_at_startup_says_what_is_missing() {
        assert_eq!(startup_polish_problem(false, true, "fast-model"), None);
        assert_eq!(startup_polish_problem(true, false, ""), None);
        assert_eq!(
            startup_polish_problem(false, false, "fast-model").map(|(event, _)| event),
            Some("ai-enhancement-auth-error")
        );
        assert_eq!(
            startup_polish_problem(false, true, "").map(|(event, _)| event),
            Some("ai-enhancement-error")
        );
    }

    /// A missing key or model at startup is often temporary, so nothing here
    /// may write the user's Polish choice.
    #[test]
    fn startup_never_turns_the_users_polish_off() {
        let source = include_str!("app_startup.rs");
        let writes = ["set(\"ai_", "enabled\""].concat();
        assert!(!source.contains(&writes));
    }
}
