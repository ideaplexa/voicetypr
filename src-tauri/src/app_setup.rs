use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tauri::async_runtime::{Mutex as AsyncMutex, RwLock as AsyncRwLock};
use tauri::{Listener, Manager};
use tauri_plugin_store::StoreExt;

use crate::ai::settings_migration::migrate_ai_settings_before_key_cache;
use crate::app_startup::{
    hide_main_window, perform_startup_checks, should_start_hidden, show_main_window,
};
use crate::audio::recorder::AudioRecorder;
use crate::commands::audio::RecorderState;
use crate::commands::remote::load_remote_settings;
use crate::commands::settings::set_autostart;
use crate::remote::lifecycle::RemoteServerManager;
use crate::state::{AppState, RecordingMode};
use crate::utils::logger::*;
use crate::whisper::cache::TranscriberCache;
use crate::window_manager::WindowManager;
use crate::{
    ai, audio, commands, hands_free, local_polish, observability, parakeet, recording,
    release_channel, transcription, trigger, utils, whisper,
};

pub(crate) fn setup_app(
    app: &mut tauri::App,
    app_version: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    ai::agent_cli::initialize_private_input(app.path().app_local_data_dir()?);
    recording::onboarding_try::discard_leftovers(app.handle());
    recording::file_jobs::initialize_temp_dir(&app.config().identifier);
    if let Ok(store) = app.store("settings") {
        ai::builtin::default_on_for_fresh_install(&store);
    }
    commands::usage_stats::manage_caches(app);
    let setup_start = Instant::now();
    log::info!("🚀 App setup START - version: {}", app_version);
    transcription::upload_windows::log_window_in_effect();
    // Windows identity persistence must run after the single-instance
    // plugin has excluded secondary processes, before any secure reads.
    #[cfg(target_os = "windows")]
    if let Err(error) =
        crate::secure_store::windows_identity::initialize(&app.path().app_data_dir()?)
    {
        log::error!("Windows identity initialization failed: {}", error);
        // Keep the UI available for recovery. Secure/API calls fail
        // closed rather than silently choosing a different identity.
    }
    if let Err(err) = crate::secure_store::initialize_secure_store(app.handle()) {
        log::warn!("Secure store migration skipped: {err}");
    }
    let distribution_info = commands::distribution::get_distribution_info();
    log::info!(
        "Distribution channel: channel={}, store_install={}, package_family_name={:?}",
        distribution_info.channel,
        distribution_info.is_store_install,
        distribution_info.package_family_name
    );

    // Keyring is now used instead of Stronghold for API keys
    // Much faster and uses OS-native secure storage
    log::info!("🔐 Using OS-native keyring for secure API key storage");

    // Set up panic handler to catch crashes
    log_start("PANIC_HANDLER_SETUP");
    log_with_context(
        log::Level::Debug,
        "Setting up panic handler",
        &[("component", "panic_handler")],
    );

    // Chain the previous panic hook instead of replacing it. Telemetry
    // init installed PostHog's panic hook (via the `panic` feature) to
    // capture release panics as events; overwriting it here would
    // silently drop panic capture. Run our local diagnostics first, then
    // forward to the prior hook so PostHog still records the event.
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic_info| {
        let location = "panic";
        let message = "panic";
        log::error!("Application panic");
        log_failed("PANIC", "Application panic occurred");
        log_with_context(
            log::Level::Error,
            "Panic details",
            &[
                ("panic_location", location),
                ("panic_message", message),
                ("severity", "critical"),
            ],
        );
        eprintln!("Application panic at {}: {}", location, message);

        // Try to save panic info to a crash file for debugging
        if let Ok(home_dir) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
            let crash_file = std::path::Path::new(&home_dir).join(".voicetypr_crash.log");
            let record = crate::telemetry::local_panic_record(
                panic_info
                    .location()
                    .map(|location| (location.file(), location.line())),
                &chrono::Utc::now().to_rfc3339(),
            );
            let _ = std::fs::write(&crash_file, record);
        }
        // Forward to the prior (PostHog) hook so panics are still captured.
        prev_hook(panic_info);
    }));

    log::info!("✅ Panic handler configured");

    // Clean up old logs on startup (keep the last week for bug reports)
    let retention_days = commands::logs::LOG_RETENTION_DAYS.to_string();
    log_start("LOG_CLEANUP");
    log_with_context(
        log::Level::Debug,
        "Cleaning up old logs",
        &[("retention_days", retention_days.as_str())],
    );

    let app_handle = app.handle().clone();
    tauri::async_runtime::spawn(async move {
        let cleanup_start = Instant::now();
        match commands::logs::clear_old_logs(app_handle, commands::logs::LOG_RETENTION_DAYS).await {
            Ok(deleted) => {
                log_complete("LOG_CLEANUP", cleanup_start.elapsed().as_millis() as u64);
                log_with_context(
                    log::Level::Debug,
                    "Log cleanup complete",
                    &[("files_deleted", deleted.to_string().as_str())],
                );
                if deleted > 0 {
                    log::info!("🧹 Cleaned up {} old log files", deleted);
                }
            }
            Err(e) => {
                log_failed("LOG_CLEANUP", &e);
                log_with_context(
                    log::Level::Debug,
                    "Log cleanup failed",
                    &[("retention_days", retention_days.as_str())],
                );
                log::warn!("Failed to clean up old logs: {}", e);
            }
        }
    });

    // Accessory by default: Voicetypr is a background/menubar app, so it shows
    // no Dock icon until a window is open (show_dock_icon -> Regular). Hiding the
    // window returns to Accessory, mirroring the Windows close-to-tray behaviour.
    // The recording pill is a non-activating NSPanel.
    #[cfg(target_os = "macos")]
    {
        log_start("MACOS_SETUP");
        log_with_context(
            log::Level::Debug,
            "Setting up macOS policy",
            &[("policy", "Accessory")],
        );

        app.set_activation_policy(tauri::ActivationPolicy::Accessory);
        let app_handle = app.handle().clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            let main_thread_handle = app_handle.clone();
            let _ = app_handle.run_on_main_thread(move || {
                if let Some(window) = main_thread_handle.get_webview_window("main") {
                    crate::titlebar::align(&window);
                }
            });
        });
        log::info!("🍎 Set macOS activation policy to Accessory");
    }

    // Force a fresh online check while preserving the last successful
    // validation timestamp that anchors paid offline grace.
    crate::commands::license::check_online_first();
    crate::commands::license::follow_other_processes(app.app_handle().clone());

    // Initialize whisper manager
    let models_dir = app.path().app_data_dir()?.join("models");
    log::info!("Initializing models directory");

    log_start("WHISPER_MANAGER_INIT");
    log::debug!("Initializing Whisper manager");

    // Ensure the models directory exists
    match std::fs::create_dir_all(&models_dir) {
        Ok(_) => {
            log::debug!("Models directory ready");
        }
        Err(e) => {
            let error_msg = format!("Failed to create models directory: {}", e);
            log::error!("Failed to create models directory");
            return Err(Box::new(std::io::Error::other(error_msg)));
        }
    }

    let whisper_manager = whisper::manager::WhisperManager::new(models_dir.clone());
    app.manage(AsyncRwLock::new(whisper_manager));

    log::info!("✅ Whisper manager initialized and managed");

    // Initialize Parakeet manager and cache directory
    let parakeet_dir = models_dir.join("parakeet");
    if let Err(e) = std::fs::create_dir_all(&parakeet_dir) {
        let error_msg = format!("Failed to create parakeet models directory: {}", e);
        log::error!("Failed to create Parakeet models directory");
        return Err(Box::new(std::io::Error::other(error_msg)));
    }

    log::debug!("Parakeet models directory ready");
    let parakeet_manager = parakeet::ParakeetManager::new(parakeet_dir);
    app.manage(parakeet_manager);
    log::info!("🦜 Parakeet manager initialized");
    // Manage active downloads for cancellation
    app.manage(Arc::new(Mutex::new(
        HashMap::<String, Arc<AtomicBool>>::new(),
    )));

    // Initialize transcriber cache for keeping models in memory
    // Cache size is 1: only the current model (1-3GB RAM)
    // When user switches models, old one is unloaded immediately
    app.manage(AsyncMutex::new(TranscriberCache::new()));
    app.manage(crate::whisper::gpu_sidecar::GpuSidecarClient::new());
    log::info!("GPU sidecar client initialized");

    // Initialize remote transcription state
    app.manage(AsyncMutex::new(RemoteServerManager::new()));
    // Load saved remote settings from store (persists connections across restarts)
    let remote_settings = load_remote_settings(app.handle());
    let connection_count = remote_settings.saved_connections.len();
    let active_id = remote_settings.active_connection_id.clone();
    let sharing_was_enabled = remote_settings.server_config.enabled;
    log::info!(
        "🌐 [STARTUP] Remote settings loaded: {} connections, active_connection_id={:?}, sharing_enabled={}",
        connection_count,
        active_id,
        sharing_was_enabled
    );
    app.manage(AsyncMutex::new(remote_settings));
    log::info!(
        "🌐 Remote transcription state initialized ({} saved connections)",
        connection_count
    );

    // Auto-start network sharing if it was enabled before app closed
    // BUT only if no remote server is active (can't share and use remote at same time)
    if sharing_was_enabled && active_id.is_none() {
        let app_handle_for_sharing = app.handle().clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(2000)).await;

            log::info!("🌐 [STARTUP] Auto-starting network sharing (was enabled before shutdown)");

            let server_manager = app_handle_for_sharing
                .state::<AsyncMutex<crate::remote::lifecycle::RemoteServerManager>>();
            let whisper_manager = app_handle_for_sharing
                .state::<AsyncRwLock<crate::whisper::manager::WhisperManager>>();
            let remote_state = app_handle_for_sharing
                .state::<AsyncMutex<crate::remote::settings::RemoteSettings>>();

            let refreshed_remote_settings = {
                let settings = remote_state.lock().await;
                settings.clone()
            };

            if !refreshed_remote_settings.server_config.enabled {
                log::info!("🌐 [STARTUP] Skipping network sharing auto-start: sharing was disabled during startup delay");
                return;
            }

            if refreshed_remote_settings.active_connection_id.is_some() {
                log::info!(
                    "🌐 [STARTUP] Skipping network sharing auto-start: remote server became active during startup delay (id={:?})",
                    refreshed_remote_settings.active_connection_id
                );
                return;
            }

            let restore_port = refreshed_remote_settings.server_config.port;
            let restore_password = refreshed_remote_settings.server_config.password.clone();

            let result = async {
                let server_name = hostname::get()
                    .ok()
                    .and_then(|h| h.into_string().ok())
                    .unwrap_or_else(|| "Voicetypr Server".to_string());

                let store = app_handle_for_sharing
                    .store("settings")
                    .map_err(|e| format!("Failed to access store: {}", e))?;

                let stored_model = store
                    .get("current_model")
                    .and_then(|v| v.as_str().map(|s| s.to_string()))
                    .unwrap_or_default();

                let stored_engine = store
                    .get("current_model_engine")
                    .and_then(|v| v.as_str().map(|s| s.to_string()))
                    .unwrap_or_else(|| "whisper".to_string());

                let model_name = if stored_model.is_empty() {
                    let wm = whisper_manager.read().await;
                    wm.get_first_downloaded_model()
                        .ok_or("No model downloaded")?
                } else {
                    stored_model
                };

                let (model_path, validated_engine) =
                    match crate::commands::remote::resolve_shareable_model_config(
                        &app_handle_for_sharing,
                        &model_name,
                        &stored_engine,
                    )
                    .await
                    {
                        Ok(config) => config,
                        Err(e) => {
                            let mut settings = remote_state.lock().await;
                            settings.server_config.enabled = false;
                            settings.sharing_was_active = false;
                            let _ = crate::commands::remote::save_remote_settings(
                                &app_handle_for_sharing,
                                &settings,
                            );
                            return Err(e);
                        }
                    };

                let mut manager = server_manager.lock().await;
                manager
                    .start(
                        restore_port,
                        restore_password,
                        server_name,
                        model_path,
                        model_name,
                        validated_engine,
                        Some(app_handle_for_sharing.clone()),
                    )
                    .await?;

                Ok::<(), String>(())
            }
            .await;

            match result {
                Ok(()) => log::info!(
                    "🌐 [STARTUP] Network sharing auto-started successfully on port {}",
                    restore_port
                ),
                Err(e) => log::warn!("🌐 [STARTUP] Failed to auto-start network sharing: {}", e),
            }
        });
    } else if sharing_was_enabled && active_id.is_some() {
        log::info!(
            "🌐 [STARTUP] Skipping network sharing auto-start: remote server is active (id={:?})",
            active_id
        );
    }

    // Initialize unified application state
    app.manage(AppState::new());
    if let Ok(dir) = app.path().app_local_data_dir() {
        if release_channel::IS_PRERELEASE_BUILD {
            if let Ok(labs) = local_polish::labs::Labs::new(&dir) {
                app.manage(labs);
            }
        }
        match local_polish::light::delivery::LocalLightDelivery::new(&dir) {
            Ok(delivery) => {
                let install_lock = delivery.install_lock();
                let light = local_polish::light::Light::for_app_with_install_lock(
                    &dir,
                    app.handle(),
                    install_lock,
                );
                let delivery = Arc::new(delivery.with_light(light.clone()));
                app.manage(light);
                app.manage(delivery.clone());
                commands::local_light::start_delivery_events(app.handle().clone(), delivery);
            }
            Err(error) => log::warn!("Local Light delivery did not start: {error}"),
        }
    }
    app.manage(crate::pill::hit_test::PointerState::default());
    app.manage(crate::pill::icons::IconCache::default());
    app.manage(crate::commands::history_index::HistoryIndex::default());
    recording::storage::start_maintenance(app.handle().clone());
    log::info!("🧠 App state managed and ready");

    // Initialize window manager after app state is managed
    let app_state = app.state::<AppState>();
    let window_manager = WindowManager::new(app.app_handle().clone());
    app_state.set_window_manager(window_manager);

    migrate_ai_settings_before_key_cache(&app.handle().clone());

    if let Ok(store) = app.store("settings") {
        if crate::commands::settings::migrate_whisper_speed_mode_default_on(
            &store,
            crate::commands::settings::DEFAULT_WHISPER_SPEED_MODE,
        ) {
            if let Err(error) = store.save() {
                log::warn!("Failed to save Whisper speed mode migration: {error}");
            }
        }
    }

    // Warm AI API key cache from secure store BEFORE startup checks run.
    // This ensures persisted credentials are visible to perform_startup_checks()
    // without depending on frontend React mount timing.
    crate::commands::ai::warm_ai_key_cache_from_secure_store(&app.handle().clone());

    // Run comprehensive startup checks after state/window manager are ready
    let app_handle = app.handle().clone();
    tauri::async_runtime::spawn(async move {
        perform_startup_checks(app_handle).await;
    });

    crate::app_startup::start_pill_startup(app);

    // Pill position is loaded from settings when needed, no duplicate state

    // Initialize recorder state (kept separate for backwards compatibility)
    app.manage(RecorderState(Mutex::new(AudioRecorder::new())));
    let recorder_watchdog =
        audio::recorder_watchdog::RecorderWatchdog::new(app.app_handle().clone());
    recorder_watchdog.start();
    app.manage(recorder_watchdog);
    crate::runtime_pressure::start(app.handle());

    // Create device watcher in deferred state - will be started after mic permission granted
    // This prevents early mic permission prompts from CPAL's input_devices() enumeration
    app.manage(audio::device_watcher::DeviceWatcher::new(
        app.app_handle().clone(),
    ));

    // For returning users (onboarding already complete + mic permission granted),
    // start the device watcher automatically
    let app_handle_for_watcher = app.app_handle().clone();
    tauri::async_runtime::spawn(async move {
        audio::device_watcher::try_start_device_watcher_if_ready(&app_handle_for_watcher).await;
    });

    hands_free::start_if_armed(app.app_handle());

    // Create display watcher to reposition pill on monitor changes
    let display_watcher = utils::display_watcher::DisplayWatcher::new(app.app_handle().clone());
    display_watcher.start();
    app.manage(display_watcher);

    crate::app_tray::setup_tray(app);

    // Load recording mode into AppState; shortcut routing itself is rebuilt below
    // from the persisted settings store and current recording state.
    log_start("HOTKEY_SETUP");
    let recording_mode_str = match app.store("settings") {
        Ok(store) => store
            .get("recording_mode")
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or_else(|| "toggle".to_string()),
        Err(e) => {
            log_failed(
                "SETTINGS_LOAD",
                &format!("Failed to load settings store: {}", e),
            );
            "toggle".to_string()
        }
    };

    let app_state = app.state::<AppState>();
    let recording_mode = RecordingMode::from_setting(&recording_mode_str);

    if let Ok(mut mode_guard) = app_state.recording_mode.lock() {
        *mode_guard = recording_mode;
        log::info!("Recording mode set to: {:?}", recording_mode);
    }

    crate::trigger::engine_host::start_engine(app.app_handle());
    crate::trigger::engine_host::rebuild_engine_bindings(app.app_handle());
    log_complete("HOTKEY_SETUP", 0);
    {
        let engine_app = app.app_handle().clone();
        app.listen("accessibility-granted", move |_event| {
            crate::trigger::engine_host::start_engine(&engine_app);
            crate::trigger::engine_host::rebuild_engine_bindings(&engine_app);
        });
    }

    // Preload current model if set (graceful degradation)
    // Use Tauri's async runtime which is available after setup
    if let Ok(store) = app.store("settings") {
        let current_model_engine = store
            .get("current_model_engine")
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| "whisper".to_string());
        if let Some(current_model) = store
            .get("current_model")
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .filter(|s| !s.is_empty())
            .filter(|_| current_model_engine == "whisper")
        {
            let app_handle = app.app_handle().clone();
            // Use tauri::async_runtime instead of tokio directly
            tauri::async_runtime::spawn(async move {
                parakeet::preload::startup_whisper(app_handle, current_model).await;
            });
        } else if current_model_engine == "whisper" {
            log::info!("No Whisper model configured for preloading");
        } else {
            log::debug!(
                "Skipping startup Whisper preload for '{}' engine",
                current_model_engine
            );
        }
    }

    // Sync autostart state on startup using shared logic
    {
        let app_handle = app.app_handle().clone();
        tauri::async_runtime::spawn(async move {
            if let Ok(store) = app_handle.store("settings") {
                let saved_autostart = store
                    .get("launch_at_startup")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);

                // set_autostart will make OS match the saved setting,
                // then persist the actual result.
                match set_autostart(app_handle.clone(), saved_autostart).await {
                    Ok(actual) => {
                        if actual != saved_autostart {
                            log::info!(
                                "Autostart synced: saved={}, actual={}",
                                saved_autostart,
                                actual
                            );
                        }
                    }
                    Err(e) => {
                        log::warn!("Failed to sync autostart on startup: {}", e);
                    }
                }
            }
        });
    }

    // Hide main window on start (menu bar only)
    // Only completed onboarding with a configured local/cloud model hides immediately.
    // Auto-selection can save a model while onboarding is still incomplete.
    // Remote-only sessions stay visible until startup checks verify the remote is available.
    let observability_app = app.handle().clone();
    tauri::async_runtime::spawn(async move {
        observability::startup(observability_app).await;
    });
    let should_hide_main = if let Ok(store) = app.store("settings") {
        let has_local_or_cloud_model = store
            .get("current_model")
            .and_then(|v| v.as_str().map(|s| !s.is_empty()))
            .unwrap_or(false);
        let onboarding_completed = store
            .get("onboarding_completed")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        should_start_hidden(
            has_local_or_cloud_model,
            onboarding_completed,
            active_id.is_some(),
        )
    } else {
        false
    };

    if should_hide_main {
        if hide_main_window(app.app_handle()) {
            log::info!("Main window hidden - menubar mode active");
        } else {
            log::warn!("Main window remains visible because menubar mode is unavailable");
        }
    } else {
        log::info!("👋 First launch or no source configured - keeping main window visible");
        show_main_window(app.app_handle());
    }

    // Log setup completion
    log_performance(
        "APP_SETUP_COMPLETE",
        setup_start.elapsed().as_millis() as u64,
        None,
    );
    log::info!(
        "🎉 App setup COMPLETED - Total time: {}ms",
        setup_start.elapsed().as_millis()
    );

    Ok(())
}

pub(crate) fn handle_page_load(
    webview: &tauri::Webview,
    payload: &tauri::webview::PageLoadPayload<'_>,
) {
    // A reload or crash recovery skips React cleanup; drop the meter flag.
    if webview.label() == "main"
        && matches!(payload.event(), tauri::webview::PageLoadEvent::Started)
    {
        crate::pill::level::reset_main_meter();
        crate::recording::onboarding_try::window_gone();
    }
}

pub(crate) fn handle_window_event(window: &tauri::Window, event: &tauri::WindowEvent) {
    #[cfg(target_os = "macos")]
    if window.label() == "main"
        && matches!(
            event,
            tauri::WindowEvent::Resized(_)
                | tauri::WindowEvent::Moved(_)
                | tauri::WindowEvent::Focused(_)
                | tauri::WindowEvent::ThemeChanged(_)
                | tauri::WindowEvent::ScaleFactorChanged { .. }
        )
    {
        if let Some(webview) = window.app_handle().get_webview_window("main") {
            crate::titlebar::align(&webview);
        }
    }
    if let ("main", tauri::WindowEvent::Focused(focused)) = (window.label(), event) {
        recording::onboarding_try::focus_changed(*focused);
        // A field left capturing must not keep the shortcuts held.
        if !*focused {
            trigger::capture_hold::release_capture_hold(window.app_handle());
        }
    }
    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
        // Only hide the window instead of closing it (except for pill)
        if window.label() == "main" {
            audio::mic_test::stop_all();
            recording::onboarding_try::focus_changed(false);
            trigger::capture_hold::release_capture_hold(window.app_handle());
            // Close-to-tray ONLY when a tray icon exists; otherwise request exit
            // explicitly so a pre-created hidden pill window cannot strand the app.
            if crate::app_tray::tray_is_available(window.app_handle()) {
                api.prevent_close();
                if hide_main_window(window.app_handle()) {
                    log::info!("Main window hidden instead of closed");
                }
            } else {
                log::warn!("No tray icon; requesting exit on main window close instead of hiding");
                window.app_handle().exit(0);
            }
        }
    }
    // Refresh the tray icon when the OS theme flips (Windows taskbar).
    #[cfg(target_os = "windows")]
    if let tauri::WindowEvent::ThemeChanged(_) = event {
        crate::app_tray::apply_tray_theme_icon(window.app_handle());
    }
}
