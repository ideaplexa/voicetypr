use std::sync::Arc;
use std::time::Instant;
use tauri::{async_runtime::Mutex as AsyncMutex, Manager};

use crate::utils::logger::*;
mod agent_loop;
mod ai;
mod app_logging;
#[cfg(target_os = "macos")]
mod app_menu;
mod app_setup;
mod app_startup;
mod app_tray;
mod audio;
pub mod cli;
mod cloud_stt;
mod command_mode;
mod commands;
mod context_capture;
mod dictate_cli;
mod hands_free;
mod insertion;
mod license;
pub mod local_polish;
mod mcp;
mod media;
mod menu;
mod observability;
mod onnx_runtime;
mod outcome;
mod parakeet;
mod perf;
mod pill;
mod product_analytics;
mod profile;
pub mod provider_capabilities;
mod recognition;
mod recording;
mod release_channel;
mod remote;
mod secure_store;
mod shortcuts_actions;
mod simple_cache;
mod speech_out;
mod state;
mod state_machine;
mod store_lock;
mod telemetry;
#[cfg(target_os = "macos")]
mod titlebar;
mod tls;
pub use tls::initialize_tls;
pub mod transcription;
mod tray_status;
mod trigger;
mod utils;
mod whisper;
mod window_manager;
mod writing;

#[cfg(test)]
mod tests;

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
use app_startup::show_main_window;
use app_tray::{get_tray_status, retry_tray_creation};
use commands::telemetry::{
    defer_privacy_consent_for_session, get_product_analytics_status, get_report_diagnostics,
    get_telemetry_status, record_observability_event, record_onboarding_completed,
    report_frontend_error, set_product_analytics_consent, set_telemetry_consent,
};
use commands::{
    ai::{
        cache_ai_api_key, clear_ai_api_key_cache, disable_ai_enhancement, get_ai_settings,
        get_ai_settings_for_provider, get_enhancement_options, get_openai_config,
        get_spoken_punctuation_commands, get_writing_settings, list_ai_providers,
        list_provider_models, probe_agent_cli, set_openai_config, test_openai_endpoint,
        update_agent_cli_fast_mode, update_agent_cli_reasoning, update_ai_settings,
        update_enhancement_options, update_writing_settings, validate_ai_api_key,
    },
    audio::*,
    cli_tool::{cli_tool_status, install_cli_tool, repair_cli_tool, uninstall_cli_tool},
    clipboard::{copy_image_to_clipboard, save_image_to_file},
    device::get_device_id,
    distribution::get_distribution_info,
    keyring::{keyring_delete, keyring_get, keyring_has, keyring_set},
    license::*,
    logs::{get_latest_log_for_bug_report, get_log_directory, open_logs_folder},
    model::{
        activate_live_preview, cancel_download, delete_model, download_eou_model, download_model,
        download_parakeet_vocabulary_model, eou_model_status, get_active_stream_capabilities,
        get_model_load_state, get_model_status, get_parakeet_vocabulary_status,
        list_downloaded_models, preload_model, set_cloud_stt_model, verify_model,
    },
    permissions::{
        check_accessibility_permission, check_microphone_permission, open_accessibility_settings,
        open_microphone_settings, request_accessibility_permission, request_microphone_permission,
        test_automation_permission,
    },
    remote::{
        add_remote_server, check_remote_server_status, discover_remote_servers,
        get_active_remote_server, get_file_peer, get_firewall_status, get_local_ips,
        get_local_machine_id, get_remote_transcription_control, get_sharing_status,
        list_remote_servers, open_firewall_settings,
        pairing::{probe_remote_identity, test_remote_connection},
        refresh_active_remote_server_status, refresh_remote_servers, remove_remote_server,
        set_active_remote_server, source_choice_required, start_sharing, stop_sharing,
        test_remote_server, transcribe_remote, update_remote_model_control_enabled,
        update_remote_paste_enabled, update_remote_server, update_remote_transcription_control,
    },
    reset::reset_app_data,
    settings::*,
    shortcuts::{
        get_effective_primary_shortcut, get_shortcut_settings, list_shortcut_actions,
        set_primary_recording_shortcut, update_shortcut_settings,
    },
    stt::{
        cleanup_soniox_storage, clear_stt_key_cache, get_soniox_storage_counts, validate_stt_key,
    },
    system_info::get_system_specs,
    text::*,
    updater::{check_for_app_update, install_app_update, restart_after_update},
    usage_stats::get_usage_stats,
    utils::{export_transcriptions, get_application_icon, save_transcript_file},
    window::*,
    writing::{list_dictionary_packs, list_target_apps},
};
use whisper::cache::TranscriberCache;

pub use recognition::{
    auto_select_model_if_needed, get_recognition_availability_snapshot,
    recognition_availability_snapshot, RecognitionAvailabilitySnapshot,
};
pub use state::{
    emit_to_all, emit_to_window, flush_pill_event_queue, get_recording_state,
    update_recording_state, AppState, QueuedPillEvent, RecordingMode, RecordingState,
};

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    initialize_tls();
    audio::silero_vad::initialize_logging();
    let app_start = Instant::now();
    let app_version = env!("CARGO_PKG_VERSION");
    // Log application startup
    log_lifecycle_event("APPLICATION_START", Some(app_version), None);

    #[cfg(debug_assertions)]
    {
        // Load .env file if it exists (development builds only)
        log_start("ENV_FILE_LOAD");
        match dotenv::dotenv() {
            Ok(_) => {
                log::debug!("Environment file loaded");
            }
            Err(e) => {
                log::info!("📄 No .env file found or error loading it: {}", e);
            }
        }
    }

    // Initialize encryption key for secure storage
    log_start("ENCRYPTION_INIT");
    log_with_context(
        log::Level::Debug,
        "Initializing encryption",
        &[("component", "secure_store")],
    );

    #[cfg(not(target_os = "windows"))]
    if let Err(e) = secure_store::initialize_encryption_key() {
        log_failed(
            "ENCRYPTION_INIT",
            &format!("Failed to initialize encryption: {}", e),
        );
        eprintln!("Failed to initialize encryption: {}", e);
    } else {
        log::info!("✅ Encryption initialized successfully");
    }

    // Initialize independent diagnostics and product-analytics clients from
    // their own persisted choices. Only new product analytics is held behind
    // the one-time acknowledgement gate.
    let app_context = tauri::generate_context!();
    let analytics_consent =
        product_analytics::read_consent(app_context.config().identifier.as_str());
    product_analytics::init(analytics_consent);

    #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
    let mut builder = tauri::Builder::default()
        .plugin(tauri_plugin_os::init())
        .plugin(app_logging::setup_logging(&app_context.config().identifier).build())
        // Replaced tauri-plugin-cache with simple_store-backed cache
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_store::Builder::new().build())
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            if dictate_cli::app::handle_second_instance(app, &argv)
                || agent_loop::vocabulary::handle_second_instance(app, &argv)
            {
                return;
            }
            // When a second instance is launched, bring the existing window to focus
            show_main_window(app);
        }))
        .plugin({
            #[cfg(target_os = "macos")]
            let autostart = tauri_plugin_autostart::init(
                tauri_plugin_autostart::MacosLauncher::LaunchAgent,
                None::<Vec<&str>>,
            );

            #[cfg(not(target_os = "macos"))]
            let autostart = tauri_plugin_autostart::init(
                tauri_plugin_autostart::MacosLauncher::LaunchAgent, // This param is ignored on non-macOS
                None::<Vec<&str>>,
            );

            autostart
        })
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_notification::init());

    // Windows: while a Voicetypr window has focus, the trigger engine's
    // WH_KEYBOARD_LL hook is not called, so no shortcut works there (wry#1761).
    // Turning off tao's Raw Input device events is the reported workaround;
    // Voicetypr reads no device events.
    #[cfg(target_os = "windows")]
    {
        builder = builder.device_event_filter(tauri::DeviceEventFilter::Always);
    }

    // Add NSPanel plugin on macOS
    #[cfg(target_os = "macos")]
    {
        builder = builder
            .plugin(tauri_nspanel::init())
            .plugin(tauri_plugin_macos_permissions::init())
            .menu(app_menu::build_app_menu)
            .on_menu_event(app_menu::handle_menu_event);
    }

    let exit_code = builder
        .setup(move |app| app_setup::setup_app(app, app_version))
        .invoke_handler(tauri::generate_handler![
            writing::tone::list_tone_profiles,
            writing::tone::reset_tone_profiles,
            writing::tone::tone_feedback_target,
            writing::tone::record_tone_feedback,
            recording::kept::retry_kept_dictation,
            recording::kept::transcribe_anyway,
            recording::kept::discard_kept_dictation,
            recording::kept::list_kept_dictations,
            recording::queue::commands::cancel_dictation_take,
            recording::queue::commands::paste_held_dictation,
            recording::queue::commands::dismiss_held_dictation,
            recording::island::island_action,
            trigger::health::get_trigger_health,
            trigger::shortcut_status::get_shortcut_status,
            menu::quick::island_quick_options,
            menu::quick::island_quick_set,
            start_recording,
            crate::pill::stop_recording_from_window,
            commands::recording_toggle::toggle_recording,
            commands::recording_toggle::in_app_escape,
            trigger::capture_hold::set_hotkey_capture,
            commands::recording_toggle::in_app_hotkey_released,
            cancel_recording,
            get_current_recording_state,
            save_transcription,
            get_audio_devices,
            get_current_audio_device,
            download_model,
            download_eou_model,
            eou_model_status,
            activate_live_preview,
            get_active_stream_capabilities,
            provider_capabilities::command::resolve_provider_capability,
            get_model_status,
            get_model_load_state,
            preload_model,
            verify_model,
            set_cloud_stt_model,
            download_parakeet_vocabulary_model,
            get_parakeet_vocabulary_status,
            transcribe_audio_file,
            commands::file_transcription_cancel::cancel_file_transcription,
            diarize_audio_file,
            get_settings,
            save_settings,
            get_transcription_acceleration_status,
            test_transcription_acceleration,
            set_audio_device,
            set_global_shortcut,
            get_shortcut_settings,
            get_effective_primary_shortcut,
            set_primary_recording_shortcut,
            update_shortcut_settings,
            trigger::policy::check_recording_shortcut,
            list_shortcut_actions,
            get_supported_languages,
            commands::speech_language::get_language_status,
            commands::engine_switch::set_speech_language,
            commands::engine_switch::get_engine_switch,
            commands::engine_switch::get_pending_language,
            commands::engine_switch::dismiss_pending_language,
            commands::engine_switch::get_model_recommendation,
            commands::engine_switch::dismiss_engine_switch,
            commands::engine_switch::undo_engine_switch,
            commands::engine_switch::switch_when_downloaded,
            set_model_from_tray,
            update_tray_menu,
            get_tray_status,
            retry_tray_creation,
            insert_text,
            delete_model,
            list_downloaded_models,
            cancel_download,
            cleanup_old_transcriptions,
            get_recordings_directory,
            open_recordings_folder,
            check_recording_exists,
            get_recording_path,
            save_retranscription,
            update_transcription,
            show_in_folder,
            get_transcription_history,
            get_usage_stats,
            commands::ai_polish_stats::get_ai_polish_stats,
            commands::release_notes::get_release_notes,
            get_transcription_count,
            delete_transcription_entry,
            clear_all_transcriptions,
            export_transcriptions,
            save_transcript_file,
            get_application_icon,
            crate::pill::hit_test::pill_set_hit_regions,
            crate::pill::pill_get_geometry,
            crate::pill::level::set_audio_meter_active,
            crate::pill::icons::pill_app_icon,
            show_pill_widget,
            hide_pill_widget,
            close_pill_widget,
            recreate_pill_widget,
            commands::pill_feedback::pill_feedback_visible,
            commands::pill_feedback::pill_feedback_ready,
            perf::perf_enabled,
            perf::perf_island_visible,
            perf::perf_pill_summary,
            focus_main_window,
            check_accessibility_permission,
            request_accessibility_permission,
            open_accessibility_settings,
            open_microphone_settings,
            check_microphone_permission,
            audio::mic_test::get_microphone_permission_status,
            audio::mic_test::start_microphone_test,
            audio::mic_test::stop_microphone_test,
            recording::onboarding_try::arm_onboarding_try,
            recording::onboarding_try::get_onboarding_try,
            recording::onboarding_try::start_onboarding_try,
            recording::onboarding_try::stop_onboarding_try,
            recording::onboarding_try::cancel_onboarding_try,
            request_microphone_permission,
            test_automation_permission,
            check_license_status,
            revalidate_license,
            start_trial,
            restore_license,
            activate_license,
            deactivate_license,
            open_purchase_page,
            invalidate_license_cache,
            reset_app_data,
            copy_image_to_clipboard,
            save_image_to_file,
            copy_text_to_clipboard,
            commands::original::copy_cli_command,
            commands::original::copy_last_original,
            insertion::swap_back::copy_last_pre_polish,
            commands::dictionary_suggestions::update_transcription_text,
            commands::dictionary_suggestions::list_dictionary_suggestions,
            writing::vocabulary_usage::get_vocabulary_usage,
            writing::vocabulary_usage::reset_vocabulary_usage,
            commands::first_week::set_first_week_progress,
            commands::dictionary_suggestions::set_dictionary_suggestion_status,
            get_ai_settings,
            get_ai_settings_for_provider,
            ai::starting_style::polish_can_run,
            ai::starting_style::polish_status,
            cache_ai_api_key,
            validate_ai_api_key,
            commands::ai::ai_custom::save_custom_ai_provider_config,
            set_openai_config,
            get_openai_config,
            test_openai_endpoint,
            clear_ai_api_key_cache,
            update_ai_settings,
            update_agent_cli_reasoning,
            update_agent_cli_fast_mode,
            ai::native_settings::update_native_ai_reasoning,
            ai::native_settings::update_native_ai_fast_mode,
            disable_ai_enhancement,
            get_enhancement_options,
            update_enhancement_options,
            get_writing_settings,
            update_writing_settings,
            commands::local_light::get_local_light_status,
            commands::local_light::download_local_light_model,
            commands::local_light::cancel_local_light_download,
            commands::local_light::delete_local_light_model,
            commands::local_light::set_local_light_enabled,
            commands::profile::export_profile_json,
            commands::profile::inspect_profile_json,
            commands::profile::import_profile_json,
            commands::profile::save_profile_file,
            commands::profile::open_profile_file,
            list_dictionary_packs,
            list_target_apps,
            get_spoken_punctuation_commands,
            list_ai_providers,
            list_provider_models,
            probe_agent_cli,
            keyring_set,
            keyring_get,
            keyring_delete,
            keyring_has,
            validate_stt_key,
            clear_stt_key_cache,
            get_soniox_storage_counts,
            cleanup_soniox_storage,
            get_latest_log_for_bug_report,
            get_log_directory,
            open_logs_folder,
            get_autostart_status,
            set_autostart,
            get_device_id,
            get_distribution_info,
            check_for_app_update,
            install_app_update,
            restart_after_update,
            get_system_specs,
            // CLI launcher (voicetypr on PATH)
            install_cli_tool,
            repair_cli_tool,
            uninstall_cli_tool,
            cli_tool_status,
            // Independent privacy controls: PostHog diagnostics and PostHog
            // product analytics.
            get_telemetry_status,
            set_telemetry_consent,
            get_product_analytics_status,
            set_product_analytics_consent,
            defer_privacy_consent_for_session,
            record_onboarding_completed,
            report_frontend_error,
            get_report_diagnostics,
            record_observability_event,
            // Remote transcription commands
            refresh_active_remote_server_status,
            get_recognition_availability_snapshot,
            start_sharing,
            stop_sharing,
            get_sharing_status,
            update_remote_model_control_enabled,
            update_remote_paste_enabled,
            get_local_ips,
            get_local_machine_id,
            get_firewall_status,
            discover_remote_servers,
            open_firewall_settings,
            add_remote_server,
            remove_remote_server,
            update_remote_server,
            list_remote_servers,
            probe_remote_identity,
            test_remote_connection,
            test_remote_server,
            set_active_remote_server,
            commands::place::apply_dictation_place,
            get_active_remote_server,
            get_file_peer,
            source_choice_required,
            transcribe_remote,
            refresh_remote_servers,
            check_remote_server_status,
            get_remote_transcription_control,
            update_remote_transcription_control,
        ])
        .on_page_load(app_setup::handle_page_load)
        .on_window_event(app_setup::handle_window_event)
        .build(app_context)
        .map_err(|e| -> Box<dyn std::error::Error> {
            log_failed(
                "APPLICATION_BUILD",
                &format!("Critical error building Tauri application: {}", e),
            );
            log_with_context(
                log::Level::Error,
                "Application build failed",
                &[
                    ("stage", "application_build"),
                    (
                        "total_startup_time_ms",
                        app_start.elapsed().as_millis().to_string().as_str(),
                    ),
                ],
            );
            eprintln!("Voicetypr failed to start: {}", e);
            Box::new(e)
        })?
        .run_return(|app_handle, event| match event {
            tauri::RunEvent::ExitRequested { code, .. } => {
                audio::vad_shadow::note_exit_request(code)
            }
            // #28: unload every in-process Whisper model (and its Metal GPU buffers) before
            // the process tears down. On Apple Silicon the ggml-metal device destructor
            // asserts at exit if a model's residency set is still live, aborting the process
            // (SIGABRT) on quit — after transcription already succeeded. Two owners must be
            // emptied: the local dictation cache (managed `TranscriberCache`), and the
            // strong-host remote server's cache, dropped by stopping/joining its tasks.
            tauri::RunEvent::Exit => {
                insertion::swap_back::invalidate();
                let env = app_handle.env();
                audio::vad_shadow::set_exit_cleanup(audio::vad_shadow::ExitCleanup {
                    #[cfg(target_os = "macos")]
                    restore_media: Box::new(crate::commands::audio::cleanup_media_pause_on_exit),
                    #[cfg(not(target_os = "macos"))]
                    restore_media: Box::new(|| {}),
                    relaunch: Box::new(move || audio::vad_shadow::launch_replacement(&env)),
                });
                let mut vad_quit = audio::vad_shadow::begin_shutdown();
                app_handle.state::<AppState>().close_dictation_for_exit();
                #[cfg(target_os = "windows")]
                let clipboard_exit_started = Instant::now();
                recording::onboarding_try::forget_on_exit();
                let local_polish = app_handle.try_state::<local_polish::labs::Labs>();
                if let Some(local_polish) = &local_polish {
                    local_polish.close();
                }
                // No hook restart during teardown. Lock-free; the engine itself
                // is not stopped here (it never was): process exit ends its threads.
                app_handle
                    .state::<AppState>()
                    .trigger_engine
                    .close_for_exit();
                tauri::async_runtime::block_on(async {
                    if let Some(cache) = app_handle.try_state::<AsyncMutex<TranscriberCache>>() {
                        cache.lock().await.clear();
                    }
                    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
                    if let Some(parakeet) = app_handle.try_state::<parakeet::ParakeetManager>() {
                        parakeet.shutdown_nano_metal().await;
                    }
                    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
                    if let Some(parakeet) = app_handle.try_state::<parakeet::ParakeetManager>() {
                        parakeet.shutdown().await;
                    }
                    if let Some(delivery) = app_handle
                        .try_state::<Arc<local_polish::light::delivery::LocalLightDelivery>>()
                    {
                        delivery.shutdown().await;
                    }
                    if let Some(light) = app_handle.try_state::<local_polish::light::Light>() {
                        light.shutdown().await;
                    }
                    vad_quit.drain();
                    if let Some(remote) = app_handle
                        .try_state::<AsyncMutex<crate::remote::lifecycle::RemoteServerManager>>()
                    {
                        remote.lock().await.stop().await;
                    }
                    if let Some(local_polish) = local_polish {
                        let _ = tokio::time::timeout(
                            std::time::Duration::from_secs(2),
                            local_polish.reap_on_exit(),
                        )
                        .await;
                    }
                });
                audio::vad_shadow::restore_media_once();
                if let Ok(data) = app_handle.path().app_data_dir() {
                    recording::kept::with_protected_paths(|protected| {
                        recording::file_jobs::clear_audio_clips(&data, protected);
                    });
                }
                recording::kept::cleanup();
                crate::commands::ai_lifecycle::cancel_recording();
                product_analytics::shutdown();
                #[cfg(target_os = "windows")]
                commands::text::drain_clipboard_for_exit(clipboard_exit_started);
                vad_quit.finish_restart(app_handle);
                vad_quit.finish();
            }
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Reopen {
                has_visible_windows,
                ..
            } => {
                if !has_visible_windows {
                    show_main_window(app_handle);
                }
            }
            _ => {}
        });
    audio::vad_shadow::finish_event_loop(exit_code);
}
