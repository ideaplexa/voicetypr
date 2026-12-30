//! Tauri commands for remote transcription
//!
//! These commands allow the frontend to control remote transcription
//! server mode and client mode.

use std::path::PathBuf;

use tauri::{
    async_runtime::{Mutex as AsyncMutex, RwLock as AsyncRwLock},
    AppHandle, Emitter, Manager, State,
};
use tauri_plugin_store::StoreExt;

use crate::remote::client::{
    self, timeout_ms_for_wav_file, RemoteClientError, RemoteServerConnection, TranscriptionRequest,
    TranscriptionSource,
};
use crate::remote::discovery::DiscoveredRemoteServer;
use crate::remote::lifecycle::{BindingResult, RemoteServerManager, SharingStatus};
use crate::remote::model_control;
use crate::remote::paste;
use crate::remote::server::{RemoteModelControlSnapshot, RemoteModelControlUpdate, StatusResponse};
use crate::remote::settings::{ConnectionStatus, RemoteSettings, SavedConnection};
use crate::whisper::manager::WhisperManager;

#[path = "remote_pairing.rs"]
pub(crate) mod pairing;
use pairing::TrustChoice;

#[path = "remote_selection.rs"]
pub(super) mod selection;

#[path = "remote_store.rs"]
pub(crate) mod remote_store;

/// Default port for remote transcription
pub const DEFAULT_PORT: u16 = 47842;
pub(crate) const SHARING_PASSWORD_KEY: &str = "remote_sharing_password";

#[path = "remote_client_ops.rs"]
mod client_ops;
#[path = "remote_firewall.rs"]
mod firewall;
#[path = "remote_removal.rs"]
mod removal;
#[path = "remote_servers.rs"]
mod servers;
#[path = "remote_settings_io.rs"]
mod settings_io;

use servers::probe_saved_connection;
use settings_io::{
    delete_connection_password, get_connection_password, remote_connection_password_key,
    remote_settings_record, roll_back_password, secure_get_optional, secure_set_optional,
    set_connection_password, unmoved_legacy_password, PASSWORD_CHANGE,
};

pub(crate) use client_ops::{connection_status_for_remote_error, recording_request_context};
pub use client_ops::{
    get_remote_transcription_control, transcribe_remote, update_remote_transcription_control,
};
#[allow(unused_imports)]
pub use firewall::{
    get_firewall_status, get_local_machine_id, open_firewall_settings, FirewallStatus,
};
pub use servers::{
    add_remote_server, check_remote_server_status, discover_remote_servers,
    get_active_remote_server, get_file_peer, list_remote_servers,
    refresh_active_remote_server_status, refresh_remote_servers, remove_remote_server,
    set_active_remote_server, source_choice_required, test_remote_server, update_remote_server,
};
#[allow(unused_imports)]
pub(crate) use servers::{
    refresh_active_remote_server_status_impl, refresh_saved_connection_status,
};
#[allow(unused_imports)]
pub(crate) use settings_io::normalize_loaded_active_remote_status;
pub use settings_io::{load_remote_settings, save_remote_settings};

#[cfg(test)]
use servers::{apply_server_update, refresh_active_with};
#[cfg(test)]
use settings_io::{
    remote_settings_connection_password_markers, remote_settings_has_server_password_marker,
};

pub(crate) async fn reset_remote_state<R: tauri::Runtime>(
    app: &AppHandle<R>,
) -> Result<(), String> {
    if let Some(manager) = app.try_state::<AsyncMutex<RemoteServerManager>>() {
        manager.lock().await.stop().await;
    }

    let settings_state = app
        .try_state::<AsyncMutex<RemoteSettings>>()
        .ok_or_else(|| "Network settings state unavailable".to_string())?;
    *settings_state.lock().await = RemoteSettings::default();
    model_control::set_model_control_enabled(false);
    paste::set_remote_paste_enabled(false);

    match app.store(remote_store::FILE) {
        Ok(store) => {
            store.clear();
            store
                .save()
                .map_err(|_| "Failed to save cleared network settings store".to_string())
        }
        Err(_) => {
            let path = tauri_plugin_store::resolve_store_path(app, remote_store::FILE)
                .map_err(|_| "Failed to access network settings store".to_string())?;
            match std::fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(_) => Err("Failed to remove corrupt network settings store".to_string()),
            }
        }
    }
}

fn ensure_sharing_engine_supported(engine: &str) -> Result<(), String> {
    if crate::cloud_stt::CloudProvider::from_id(engine).is_some() {
        return Err(
            "Network sharing is not available for cloud transcription. Please select a Whisper or Parakeet model to share."
                .to_string(),
        );
    }
    Ok(())
}

pub async fn resolve_shareable_model_config(
    app: &AppHandle,
    model_name: &str,
    engine: &str,
) -> Result<(PathBuf, String), String> {
    ensure_sharing_engine_supported(engine)?;

    match engine {
        "whisper" => {
            let whisper_state = app.state::<AsyncRwLock<WhisperManager>>();
            let guard = whisper_state.read().await;
            let model_path = guard
                .get_model_path(model_name)
                .ok_or_else(|| format!("Model '{}' not found or not downloaded", model_name))?;

            Ok((model_path, engine.to_string()))
        }
        "parakeet" => {
            let parakeet_manager = app.state::<crate::parakeet::ParakeetManager>();
            let downloaded = parakeet_manager
                .list_models()
                .into_iter()
                .find(|model| model.name == model_name)
                .map(|model| model.downloaded)
                .unwrap_or(false);

            if !downloaded {
                return Err(format!(
                    "Parakeet model '{}' not found or not downloaded",
                    model_name
                ));
            }

            Ok((PathBuf::new(), engine.to_string()))
        }
        other => Err(format!("Unsupported sharing engine '{}'", other)),
    }
}

fn is_self_connection(local_machine_id: Option<&str>, remote_machine_id: &str) -> bool {
    local_machine_id == Some(remote_machine_id)
}

/// Sharing status exposed to the frontend, including persisted host opt-in settings.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SharingStatusView {
    pub tls_fingerprint: Option<String>,
    pub enabled: bool,
    pub port: Option<u16>,
    pub model_name: Option<String>,
    pub server_name: Option<String>,
    pub active_connections: u32,
    pub password_configured: bool,
    pub can_pair: bool,
    pub binding_results: Vec<BindingResult>,
    pub allow_model_control: bool,
    pub allow_remote_paste: bool,
    /// Set when this host refuses transcription on its license.
    pub host_license_refusal: Option<&'static str>,
}

impl SharingStatusView {
    fn from_parts(
        status: SharingStatus,
        can_pair: bool,
        allow_model_control: bool,
        allow_remote_paste: bool,
        host_license_refusal: Option<&'static str>,
    ) -> Self {
        Self {
            enabled: status.enabled,
            tls_fingerprint: status.tls_fingerprint,
            port: status.port,
            model_name: status.model_name,
            server_name: status.server_name,
            active_connections: status.active_connections,
            password_configured: status.password_configured,
            can_pair,
            binding_results: status.binding_results,
            allow_model_control,
            allow_remote_paste,
            host_license_refusal,
        }
    }
}

// ============================================================================
// Server Mode Commands
// ============================================================================

/// Start sharing the currently selected model with other Voicetypr instances
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn start_sharing(
    app: AppHandle,
    port: Option<u16>,
    password: Option<String>,
    preserve_password: Option<bool>,
    server_name: Option<String>,
    server_manager: State<'_, AsyncMutex<RemoteServerManager>>,
    whisper_manager: State<'_, AsyncRwLock<WhisperManager>>,
    remote_settings: State<'_, AsyncMutex<RemoteSettings>>,
) -> Result<(), String> {
    let _password_change = PASSWORD_CHANGE.lock().await;
    let port = port.unwrap_or(DEFAULT_PORT);
    let preserve_password = preserve_password.unwrap_or(false);

    {
        let settings = remote_settings.lock().await;
        ensure_sharing_can_start(&settings)?;
        model_control::set_model_control_enabled(settings.server_config.allow_model_control);
        paste::set_remote_paste_enabled(settings.server_config.allow_remote_paste);
    }

    let previous_password = secure_get_optional(&app, SHARING_PASSWORD_KEY)?
        .or_else(|| unmoved_legacy_password(SHARING_PASSWORD_KEY));
    let password = if preserve_password {
        previous_password.clone()
    } else {
        password.filter(|password| !password.is_empty())
    };

    // Get server name from hostname if not provided
    let server_name = server_name.unwrap_or_else(|| {
        hostname::get()
            .ok()
            .and_then(|h| h.into_string().ok())
            .unwrap_or_else(|| "Voicetypr Server".to_string())
    });

    // Get current model and engine from store
    // NOTE: Must use "settings" store to match save_settings command
    let store = app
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

    // Get model path based on engine
    let (current_model, model_path, engine) = {
        // If no model explicitly selected, find first downloaded model (whisper only for auto-select)
        let model_name = if stored_model.is_empty() {
            whisper_manager
                .read()
                .await
                .get_first_downloaded_model()
                .ok_or("No model downloaded. Please download a model first.")?
        } else {
            stored_model
        };

        // The read guard above is gone: taking a second one while a writer
        // waits would deadlock.
        let (path, engine) =
            resolve_shareable_model_config(&app, &model_name, &stored_engine).await?;

        (model_name, path, engine)
    };

    // Start the server (pass app handle for Parakeet support)
    let mut manager = server_manager.lock().await;
    manager
        .start(
            port,
            password.clone(),
            server_name,
            model_path,
            current_model,
            engine,
            Some(app.clone()),
        )
        .await?;

    let saved_password = if preserve_password {
        None
    } else {
        match secure_set_optional(&app, SHARING_PASSWORD_KEY, password.as_deref()) {
            Ok(saved) => saved,
            Err(error) => {
                manager.stop().await;
                return Err(error);
            }
        }
    };

    // Persist the sharing enabled state so it auto-starts on next launch
    let save_result = {
        let mut settings = remote_settings.lock().await;
        // Snapshot prior values so the optimistic mutation below can be rolled
        // back symmetrically if persistence fails (matching the keychain rollback).
        let prev_enabled = settings.server_config.enabled;
        let prev_port = settings.server_config.port;
        let prev_password = settings.server_config.password.clone();
        settings.server_config.enabled = true;
        settings.server_config.port = port;
        settings.server_config.password = password.clone();
        let save_result = save_remote_settings(&app, &settings);
        if save_result.is_ok() {
            log::info!(
                "🌐 [SHARING] Saved sharing state: enabled=true, port={}",
                port
            );
        } else {
            // Restore the prior in-memory state; otherwise later guards/queries
            // would see sharing as enabled despite the failed save and server stop.
            settings.server_config.enabled = prev_enabled;
            settings.server_config.port = prev_port;
            settings.server_config.password = prev_password;
        }
        save_result
    };

    if let Err(error) = save_result {
        if !preserve_password {
            if let Err(rollback_error) = roll_back_password(
                &app,
                SHARING_PASSWORD_KEY,
                saved_password.as_deref(),
                previous_password.as_deref(),
            ) {
                log::warn!(
                    "🌐 [SHARING] Failed to roll back sharing password after save failure: {}",
                    rollback_error
                );
            }
        }
        manager.stop().await;
        return Err(error);
    }

    log::info!("Sharing started on port {}", port);

    // Emit event to notify frontend of sharing status change
    let status = manager.get_status();
    let _ = app.emit(
        "sharing-status-changed",
        serde_json::json!({
            "enabled": status.enabled,
            "port": status.port,
            "model_name": status.model_name
        }),
    );
    log::info!("🔔 [SHARING] Emitted sharing-status-changed event (enabled=true)");

    Ok(())
}

/// Stop sharing models with other Voicetypr instances
#[tauri::command]
pub async fn stop_sharing(
    app: AppHandle,
    server_manager: State<'_, AsyncMutex<RemoteServerManager>>,
    remote_settings: State<'_, AsyncMutex<RemoteSettings>>,
) -> Result<(), String> {
    // Disable remote paste before awaiting graceful shutdown so an in-flight
    // transcription finishing during the drain cannot paste at the cursor.
    paste::set_remote_paste_enabled(false);
    let mut manager = server_manager.lock().await;
    manager.stop().await;

    // Persist the sharing disabled state
    {
        let mut settings = remote_settings.lock().await;
        settings.server_config.enabled = false;
        save_remote_settings(&app, &settings)?;
        log::info!("🌐 [SHARING] Saved sharing state: enabled=false");
    }

    log::info!("Sharing stopped");

    // Emit event to notify frontend of sharing status change
    let _ = app.emit(
        "sharing-status-changed",
        serde_json::json!({
            "enabled": false,
            "port": null,
            "model_name": null
        }),
    );
    log::info!("🔔 [SHARING] Emitted sharing-status-changed event (enabled=false)");

    Ok(())
}

/// Get the current sharing status
#[tauri::command]
pub async fn get_sharing_status(
    app: AppHandle,
    server_manager: State<'_, AsyncMutex<RemoteServerManager>>,
    remote_settings: State<'_, AsyncMutex<RemoteSettings>>,
    app_state: State<'_, crate::AppState>,
) -> Result<SharingStatusView, String> {
    let (mut status, can_pair) = {
        let manager = server_manager.lock().await;
        (manager.get_status(), manager.can_pair())
    };
    if !status.enabled {
        // Nothing is running to ask, but a saved password still applies on the next start.
        status.password_configured = secure_get_optional(&app, SHARING_PASSWORD_KEY)
            .ok()
            .flatten()
            .or_else(|| unmoved_legacy_password(SHARING_PASSWORD_KEY))
            .is_some_and(|password| !password.is_empty());
    }
    let (allow_model_control, allow_remote_paste) = {
        let settings = remote_settings.lock().await;
        (
            settings.server_config.allow_model_control,
            settings.server_config.allow_remote_paste,
        )
    };
    let observe_app = app.clone();
    let _ = tokio::task::spawn_blocking(move || crate::license::trial_clock::observe(&observe_app))
        .await;
    let license =
        crate::license::recording_readiness::wait_for_recording_license(&app_state.license_cache)
            .await;
    Ok(SharingStatusView::from_parts(
        status,
        can_pair,
        allow_model_control,
        allow_remote_paste,
        crate::remote::server::host_license_refusal(license),
    ))
}

/// Persist host opt-in for remote model control without restarting sharing.
#[tauri::command]
pub async fn update_remote_model_control_enabled(
    app: AppHandle,
    enabled: bool,
    remote_settings: State<'_, AsyncMutex<RemoteSettings>>,
) -> Result<(), String> {
    {
        let mut settings = remote_settings.lock().await;
        if settings.route_store != crate::remote::settings::RouteStore::Ready {
            return Err(remote_store::READ_ONLY.into());
        }
        settings.server_config.allow_model_control = enabled;
        save_remote_settings(&app, &settings)?;
    }
    model_control::set_model_control_enabled(enabled);
    Ok(())
}

fn persist_remote_paste_toggle(
    settings: &mut RemoteSettings,
    enabled: bool,
    save: impl FnOnce(&RemoteSettings) -> Result<(), String>,
) -> Result<(), String> {
    if settings.route_store != crate::remote::settings::RouteStore::Ready {
        return Err(remote_store::READ_ONLY.into());
    }
    let previous = settings.server_config.allow_remote_paste;
    settings.server_config.allow_remote_paste = enabled;
    if let Err(error) = save(settings) {
        settings.server_config.allow_remote_paste = previous;
        return Err(error);
    }
    Ok(())
}

/// Persist host opt-in for remote paste at cursor without restarting sharing.
#[tauri::command]
pub async fn update_remote_paste_enabled(
    app: AppHandle,
    enabled: bool,
    remote_settings: State<'_, AsyncMutex<RemoteSettings>>,
) -> Result<(), String> {
    {
        let mut settings = remote_settings.lock().await;
        persist_remote_paste_toggle(&mut settings, enabled, |settings| {
            save_remote_settings(&app, settings)
        })?;
    }
    paste::set_remote_paste_enabled(enabled);
    Ok(())
}

/// Get local IP addresses for display in Network Sharing UI
#[tauri::command]
pub fn get_local_ips() -> Result<Vec<String>, String> {
    use local_ip_address::list_afinet_netifas;

    let network_interfaces =
        list_afinet_netifas().map_err(|e| format!("Failed to get network interfaces: {}", e))?;

    let ips: Vec<String> = network_interfaces
        .into_iter()
        .filter_map(|(name, ip)| {
            // Skip loopback addresses
            if ip.is_loopback() {
                return None;
            }
            // Only include IPv4 addresses for simplicity
            if let std::net::IpAddr::V4(ipv4) = ip {
                // Skip link-local addresses (169.254.x.x)
                if ipv4.is_link_local() {
                    return None;
                }
                Some(format!("{} ({})", ip, name))
            } else {
                None // Skip IPv6 for now
            }
        })
        .collect();

    Ok(ips)
}

fn ensure_sharing_can_start(settings: &RemoteSettings) -> Result<(), String> {
    if settings.route_store != crate::remote::settings::RouteStore::Ready {
        return Err(remote_store::READ_ONLY.into());
    }
    if settings.active_connection_id.is_some() {
        return Err(
            "Network sharing is unavailable while using a remote Voicetypr instance as your model source."
                .to_string(),
        );
    }

    Ok(())
}

fn ensure_remote_selection_is_allowed(
    settings: &RemoteSettings,
    server_id: &str,
) -> Result<(), String> {
    let connection = settings
        .get_connection(server_id)
        .ok_or_else(|| format!("Server '{}' not found", server_id))?;

    if matches!(connection.status, ConnectionStatus::SelfConnection) {
        return Err("Cannot use this Voicetypr instance as its own remote server".to_string());
    }

    Ok(())
}

#[cfg(test)]
#[path = "remote_tests.rs"]
mod tests;
