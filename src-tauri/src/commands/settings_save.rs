use super::{
    generic_migration_changes, normalize_stored_transcription_acceleration,
    recording_keys_changed_by, settings_patch, settings_store,
    sync_running_sharing_server_to_model, GuardedModelChange, ImmediatePolishOffGuard, Settings,
    BUILTIN_POLISH_OFF_EPOCH, SETTINGS_NOT_SAVED, SETTINGS_SAVE_LOCK,
};
use crate::audio::device_watcher::try_start_device_watcher_if_ready;
use crate::commands::remote::save_remote_settings;
use crate::commands::updater::UPDATE_CHANNEL_EXPLICIT_KEY;
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "windows", target_arch = "x86_64")
))]
use crate::parakeet::ParakeetManager;
use crate::remote::settings::RemoteSettings;
use crate::tinyasr::catalog::speech_code;
use serde_json::json;
use std::sync::atomic::Ordering;
use tauri::async_runtime::Mutex as AsyncMutex;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_store::StoreExt;

pub(super) async fn save_settings_with_impl<
    R: crate::commands::recording_runtime::RecordingRuntime,
>(
    app: AppHandle<R>,
    mut settings: Settings,
    update_channel_explicit: Option<bool>,
    changed_keys: Option<Vec<String>>,
    guarded: Option<GuardedModelChange>,
    exact_recording_keys: bool,
) -> Result<bool, String> {
    let polish_epoch = BUILTIN_POLISH_OFF_EPOCH.load(Ordering::Acquire);
    let mut patch = if guarded.is_some() {
        settings_patch::SettingsPatch::default()
    } else {
        settings_patch::SettingsPatch::from_settings(&settings, changed_keys.as_deref())
    };
    // Switching built-in Polish off takes effect before any other save or check
    // runs, so a dictation that ends meanwhile sends nothing. Only an action
    // that owns the Polish key may do this; an older snapshot containing false
    // is not an off write. Under the lock a save stages in, so it never lands
    // between that save's check and write below.
    let store = app.store("settings").map_err(|e| e.to_string())?;
    let (immediate_polish_off, builtin_polish_at_start) =
        if patch.builtin_polish_enabled == Some(Some(false)) {
            let (guard, original) = ImmediatePolishOffGuard::begin(&store);
            (Some(guard), original)
        } else {
            (None, store.get(crate::ai::builtin::SETTING_KEY))
        };
    let _save_guard = SETTINGS_SAVE_LOCK.lock().await;
    // Rebind after `_save_guard` so any early error rolls back the pre-lock off
    // write while `SETTINGS_SAVE_LOCK` is still held.
    let mut immediate_polish_off = immediate_polish_off;
    // Only the action that changed the Polish switch writes it, so a save
    // made from an older copy never switches Polish back on.
    let polish_changed = changed_keys
        .as_deref()
        .unwrap_or_default()
        .iter()
        .any(|key| key == "builtin_polish_enabled");
    // Partial saves start from what is stored now, not from unrelated fields in
    // the whole-object compatibility payload. Only the typed patch is overlaid.
    let fresh = {
        let _consent = crate::commands::telemetry::CONSENT_MUTATION_LOCK
            .lock()
            .await;
        settings_store::snapshot(&app, &store)
    };

    let stored_selection = || {
        let defaults = Settings::default();
        let stored = |key: &str, default: String| {
            store
                .get(key)
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or(default)
        };
        (
            stored("current_model_engine", defaults.current_model_engine),
            stored("current_model", defaults.current_model),
        )
    };
    // As get_settings reads it, so an unchanged legacy value is not a new language.
    let stored_speech_language = || {
        store
            .get("speech_language")
            .or_else(|| store.get("language"))
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| Settings::default().speech_language)
    };
    let mut remember = None;
    let mut guarded_selection = None;
    let mut language_choice = None;
    if let Some(change) = guarded {
        let current = stored_selection();
        if !change.holds(&current, &fresh.speech_language)
            || crate::commands::speech_language::is_remote(&app).await
        {
            return Ok(false);
        }
        patch = settings_patch::SettingsPatch::model_and_language(&settings);
        settings = change.applied(settings, fresh);
        remember = change.remember;
        language_choice = change.language_choice;
        guarded_selection = Some(current);
    } else {
        let mut effective = fresh;
        patch.apply_to(&mut effective);
        settings = effective;
    }
    let old_speech_language = stored_speech_language();
    let (old_engine, old_model) = stored_selection();
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "windows", target_arch = "x86_64")
    ))]
    let nano_metal_was_serving = app
        .try_state::<ParakeetManager>()
        .is_some_and(|parakeet| parakeet.nano_metal_serves(&app, &old_model));

    // Check if model, recording mode, onboarding, and pill indicator mode changed

    let old_onboarding_completed = store
        .get("onboarding_completed")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let old_pill_indicator_mode = store
        .get("pill_indicator_mode")
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_else(|| Settings::default().pill_indicator_mode);
    let old_pill_indicator_position = store
        .get("pill_indicator_position")
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_else(|| Settings::default().pill_indicator_position);
    let old_pill_indicator_offset = store
        .get("pill_indicator_offset")
        .and_then(|v| v.as_u64())
        .map(|v| v as u32)
        .unwrap_or_else(|| Settings::default().pill_indicator_offset);
    let old_transcription_acceleration = normalize_stored_transcription_acceleration(
        store
            .get("transcription_acceleration")
            .and_then(|v| v.as_str().map(str::to_owned))
            .as_deref(),
    );
    let stored_update_channel = store
        .get("update_channel")
        .and_then(|value| value.as_str().map(str::to_owned));
    let stored_update_channel_explicit = store
        .get(UPDATE_CHANNEL_EXPLICIT_KEY)
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let normalized_transcription_acceleration =
        normalize_stored_transcription_acceleration(Some(&settings.transcription_acceleration));

    // Checked now, written only at the commit point below, so a save that fails
    // before then never leaves recording keys staged in the shared store.
    // The settings carry every key as the caller last read it; a recording key
    // is written only when this action changed it, so a save made from an
    // older copy never puts back a shortcut saved since.
    let next_recording_keys = |saved: &crate::trigger::policy::RecordingKeys| {
        if exact_recording_keys {
            return Ok(crate::trigger::policy::RecordingKeys {
                hotkey: settings.hotkey.clone(),
                recording_mode: settings.recording_mode.clone(),
                use_different_ptt_key: settings.use_different_ptt_key,
                ptt_hotkey: settings.ptt_hotkey.clone(),
                ..saved.clone()
            });
        }
        Ok(recording_keys_changed_by(
            &settings,
            changed_keys.as_deref().unwrap_or_default(),
            saved,
        ))
    };
    crate::trigger::policy::check_recording_keys_now(&app, next_recording_keys)?;
    // Preserve the only copy if migration or secure-store access failed.
    let drop_legacy_sharing_password = store.get("sharing_password").is_none()
        || matches!(
            crate::secure_store::secure_get(&app, crate::commands::remote::SHARING_PASSWORD_KEY),
            Ok(Some(_))
        );

    // The sharing settings live in another file, saved first so a failure
    // there leaves every setting as it was.
    let mut remote_port_change = None;
    let persist_remote = |remote: &RemoteSettings| {
        save_remote_settings(R::native(&app).ok_or(SETTINGS_NOT_SAVED)?, remote)
    };
    if let (Some(port), Some(remote_state)) = (
        patch.sharing_port.flatten(),
        app.try_state::<AsyncMutex<RemoteSettings>>(),
    ) {
        let mut remote_settings = remote_state.lock().await;
        let previous = remote_settings.server_config.port;
        remote_settings.server_config.port = port;
        if persist_remote(&remote_settings).is_err() {
            remote_settings.server_config.port = previous;
            log::warn!("Settings: the sharing settings could not be written; nothing changed");
            return Err(SETTINGS_NOT_SAVED.to_string());
        }
        remote_port_change = Some((previous, remote_settings.server_config.port));
    }

    // Every setting this action owns, recording keys included, is staged and
    // written in one save: it lands whole or not at all.
    let consent_guard = crate::commands::telemetry::CONSENT_MUTATION_LOCK
        .lock()
        .await;
    // A guarded change is checked again with nothing left to wait on before
    // staging: a model, language or source chosen while this save waited voids it.
    let still_holds = match &guarded_selection {
        Some(selection) => {
            !crate::commands::speech_language::is_remote(&app).await
                && stored_selection() == *selection
                && stored_speech_language() == old_speech_language
        }
        None => true,
    };
    let validated_speech_language =
        speech_code(&settings.current_model_engine, &settings.speech_language);
    let update_channel_explicit = update_channel_explicit.unwrap_or(false);
    let commit = || {
        crate::trigger::policy::write_recording_keys_with_changes(
            &app,
            next_recording_keys,
            |store| {
                let context = settings_patch::PatchWriteContext {
                    builtin_polish_at_start,
                    // Checked under the same writer lock as the immediate off.
                    builtin_polish_changed: polish_changed
                        && polish_epoch == BUILTIN_POLISH_OFF_EPOCH.load(Ordering::Acquire),
                    stored_update_channel,
                    stored_update_channel_explicit,
                    update_channel_explicit,
                    drop_legacy_sharing_password,
                    migrate_legacy_keys: true,
                };
                let mut changes = patch.store_changes(store, &settings, &context);
                changes.extend(generic_migration_changes(store));
                changes
            },
            SETTINGS_NOT_SAVED,
        )
    };
    let committed = still_holds
        .then(|| crate::commands::engine_switch::while_choice_is_current(language_choice, commit))
        .flatten();
    drop(consent_guard);
    if !matches!(committed, Some(Ok(_))) {
        drop(immediate_polish_off.take());
        if committed.is_some() {
            crate::commands::audio::invalidate_recording_config_cache(&app).await;
        }
        // Put back the port this save wrote, unless a later change replaced it.
        if let (Some((previous, written)), Some(remote_state)) = (
            remote_port_change,
            app.try_state::<AsyncMutex<RemoteSettings>>(),
        ) {
            let mut remote_settings = remote_state.lock().await;
            if written != previous && remote_settings.server_config.port == written {
                remote_settings.server_config.port = previous;
                if persist_remote(&remote_settings).is_err() {
                    log::warn!("Sharing port could not be put back after a failed settings save");
                }
            }
        }
        // None: the guarded change no longer holds, so nothing was saved.
        return committed.map_or(Ok(false), |result| result.map(|_| false));
    }
    if (patch.learned_tone_enabled.is_some() || patch.polish_keep_words.is_some())
        && !crate::writing::tone::enabled(&app)
    {
        crate::writing::tone::discard_pending(&app);
    }
    if let Some(guard) = immediate_polish_off.take() {
        guard.commit();
    }
    if patch.local_only_mode.is_some() {
        crate::enterprise_policy::apply_user_setting(&app, settings.local_only_mode).await;
    }
    if let Some(remote) = app.try_state::<AsyncMutex<RemoteSettings>>() {
        let mut remote = remote.lock().await;
        remote.direct_provider = crate::commands::audio::route::stored_provider(&app);
        if let Some(keys) = changed_keys.as_deref() {
            remote.confirm_model_choice(keys, &settings.current_model);
        }
    }
    crate::commands::audio::invalidate_recording_config_cache(&app).await;
    let Some(app) = R::native(&app).cloned() else {
        return Ok(true);
    };
    crate::local_polish::labs::sync_admission(&app);
    // The save is committed: a switch it made is remembered for Undo, any other
    // model change makes the last one stale, and a new language alone voids it too.
    if old_model != settings.current_model || old_engine != settings.current_model_engine {
        crate::commands::engine_switch::remember(&app, remember);
    } else if old_speech_language != validated_speech_language {
        crate::commands::engine_switch::remember(&app, None);
    }

    crate::trigger::engine_host::rebuild_engine_bindings(&app);

    if old_transcription_acceleration != normalized_transcription_acceleration {
        log::info!(
            "Transcription acceleration updated: {} -> {}",
            old_transcription_acceleration,
            normalized_transcription_acceleration
        );
    }

    crate::menu::runtime::refresh(&app);

    // Preload new model and update tray menu if model changed
    let is_parakeet_engine = settings.current_model_engine == "parakeet";
    let is_cloud_engine =
        crate::cloud_stt::CloudProvider::from_id(&settings.current_model_engine).is_some();

    // A Windows Nano take outlasting the release keeps its worker until it ends.
    #[cfg_attr(
        not(all(target_os = "windows", target_arch = "x86_64")),
        allow(unused_mut)
    )]
    let mut worker_still_busy = false;

    // At the model preload: the Nano Metal pilot is active only while the
    // model and language suit it, and only one engine's model is resident.
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "windows", target_arch = "x86_64")
    ))]
    if let Some(parakeet) = app.try_state::<ParakeetManager>() {
        let serving = parakeet.nano_metal_serves(&app, &settings.current_model);
        if serving && !nano_metal_was_serving {
            parakeet.unload_coreml_if_idle().await;
        } else if !serving && nano_metal_was_serving {
            let released = parakeet.release_nano_metal().await;
            worker_still_busy =
                cfg!(all(target_os = "windows", target_arch = "x86_64")) && !released;
            if released && is_parakeet_engine && old_model == settings.current_model {
                crate::parakeet::preload::selected_in_background(
                    app.clone(),
                    settings.current_model.clone(),
                );
            }
        }
    }

    if !settings.current_model.is_empty() && old_model != settings.current_model {
        use crate::commands::model::preload_model;
        use tauri::async_runtime::RwLock as AsyncRwLock;

        log::info!(
            "Model changed from '{}' to '{}', preloading new model and updating tray menu",
            old_model,
            settings.current_model
        );

        if worker_still_busy {
            log::info!("Skipping the preload; the new model loads on its first take");
        } else if is_parakeet_engine {
            // Warm the selected Parakeet model in the background.
            let app_clone = app.clone();
            let model_name = settings.current_model.clone();
            crate::parakeet::preload::selected_in_background(app_clone, model_name);
        } else if !is_cloud_engine && settings.current_model_engine != "tinyasr" {
            // Preload the new Whisper model
            let app_clone = app.clone();
            let model_name = settings.current_model.clone();
            tokio::spawn(async move {
                let whisper_state =
                    app_clone.state::<AsyncRwLock<crate::whisper::manager::WhisperManager>>();
                match preload_model(app_clone.clone(), model_name.clone(), whisper_state).await {
                    Ok(_) => log::info!("Successfully preloaded new model: {}", model_name),
                    Err(e) => log::warn!(
                        "Failed to preload new model: {}",
                        crate::utils::ring_log::redact_all_paths(&e)
                    ),
                }
            });
        } else {
            log::info!(
                "Skipping preload for {} engine selection",
                settings.current_model_engine
            );
        }

        // Update the sharing server's model if it's running
        sync_running_sharing_server_to_model(
            &app,
            &settings.current_model,
            &settings.current_model_engine,
        )
        .await?;

        // Emit model-changed event so frontend can refresh remote server status
        if let Err(e) = app.emit(
            "model-changed",
            json!({
                "model": settings.current_model,
                "engine": settings.current_model_engine
            }),
        ) {
            log::warn!("Failed to emit model-changed event: {}", e);
        }
    }

    // If onboarding just completed, try to start device watcher
    if !old_onboarding_completed && settings.onboarding_completed {
        log::info!("Onboarding just completed, checking if device watcher should start");
        try_start_device_watcher_if_ready(&app).await;
    }

    // Handle pill window visibility when pill_indicator_mode setting changes
    if old_pill_indicator_mode != settings.pill_indicator_mode
        || (!old_onboarding_completed && settings.onboarding_completed)
    {
        let app_state = app.state::<crate::AppState>();
        let current_state = app_state.get_current_state();
        let is_idle = matches!(current_state, crate::RecordingState::Idle);
        log::info!(
            "pill_visibility: mode change '{}' -> '{}' (state={:?})",
            old_pill_indicator_mode,
            settings.pill_indicator_mode,
            current_state
        );

        // Determine if pill should be visible based on new mode and current state
        let should_show = match settings.pill_indicator_mode.as_str() {
            "never" => false,
            "always" => settings.onboarding_completed,
            "when_recording" => !is_idle, // Show only when recording
            _ => !is_idle,                // Default to when_recording behavior
        };
        log::info!(
            "pill_visibility: mode change computed should_show={}",
            should_show
        );

        if should_show {
            if let Err(e) = crate::commands::window::show_pill_widget(app.clone()).await {
                log::warn!("Failed to show pill window: {}", e);
            }
        } else if let Err(e) = crate::commands::window::hide_pill_widget(app.clone()).await {
            log::warn!("Failed to hide pill window: {}", e);
        }
    }

    // Handle pill window position when pill_indicator_position setting changes
    // We need to recreate the pill window at the new position since repositioning doesn't work reliably
    if old_pill_indicator_position != settings.pill_indicator_position {
        log::info!(
            "Pill indicator position changed from '{}' to '{}'",
            old_pill_indicator_position,
            settings.pill_indicator_position
        );

        // Check if pill should be visible based on current mode
        let should_show = match settings.pill_indicator_mode.as_str() {
            "never" => false,
            "always" => settings.onboarding_completed,
            "when_recording" => {
                let app_state = app.state::<crate::AppState>();
                let current_state = app_state.get_current_state();
                !matches!(current_state, crate::RecordingState::Idle)
            }
            _ => false,
        };

        if should_show {
            // Close and recreate the pill window at the new position
            if let Err(e) = crate::commands::window::hide_pill_widget(app.clone()).await {
                log::warn!("Failed to hide pill window for position change: {}", e);
            }
            if let Err(e) = crate::commands::window::show_pill_widget(app.clone()).await {
                log::warn!("Failed to show pill window at new position: {}", e);
            }
            log::info!(
                "Recreated pill window at new position: {}",
                settings.pill_indicator_position
            );
        }
    }

    // Handle pill window offset change - reposition the pill window
    if old_pill_indicator_offset != settings.pill_indicator_offset {
        log::info!(
            "Pill indicator offset changed from {} to {}",
            old_pill_indicator_offset,
            settings.pill_indicator_offset
        );

        // Reposition the pill window if it's currently visible
        let app_state = app.state::<crate::AppState>();
        if let Some(window_manager) = app_state.get_window_manager() {
            if window_manager.has_pill_window() {
                window_manager
                    .reposition_floating_windows_with_position(&settings.pill_indicator_position);
                log::info!(
                    "Repositioned pill window with new offset: {}",
                    settings.pill_indicator_offset
                );
            }
        }
    }

    // Emit settings-changed event so all windows (including pill) can refresh their settings
    if let Err(e) = app.emit("settings-changed", ()) {
        log::warn!("Failed to emit settings-changed event: {}", e);
    }

    Ok(true)
}
