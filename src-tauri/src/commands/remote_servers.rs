use super::*;

// ============================================================================
// Client Mode Commands
// ============================================================================

/// Add a new remote server connection
#[tauri::command]
pub async fn add_remote_server(
    app: AppHandle,
    trust: Option<TrustChoice>,
    host: String,
    port: u16,
    password: Option<String>,
    name: Option<String>,
    remote_settings: State<'_, AsyncMutex<RemoteSettings>>,
) -> Result<SavedConnection, String> {
    if remote_settings.lock().await.route_store != crate::remote::settings::RouteStore::Ready {
        return Err(remote_store::READ_ONLY.into());
    }
    let local_machine_id = get_local_machine_id().ok();

    let trust = trust.ok_or("Verify this server before adding it")?;
    let pin = trust.pin()?;
    // Try to test connection to get server name and model, but don't require it
    let (display_name, model) =
        match client::test_connection(&trust.connection(&host, port, password.clone())).await {
            Ok(status) => {
                if is_self_connection(local_machine_id.as_deref(), &status.machine_id) {
                    return Err("Cannot add your own machine as a remote server".to_string());
                }

                // Use server name if no custom name provided
                let name_to_use = name.unwrap_or(status.name);
                (name_to_use, Some(status.model))
            }
            Err(_) => {
                // Connection failed, but still allow adding the server
                log::info!("Connection test failed, adding remote server anyway");
                (name.unwrap_or_else(|| format!("{}:{}", host, port)), None)
            }
        };

    // Add to settings
    let mut settings = remote_settings.lock().await;
    let mut connection = settings.add_connection(host, port, None, Some(display_name), model);
    connection.tls = pin;
    connection.plaintext_allowed = trust.plaintext_allowed;
    let password_result = set_connection_password(&app, &connection.id, password.as_deref());
    connection.password = match password_result {
        Ok(password) => password,
        Err(error) => {
            let _ = settings.remove_connection(&connection.id);
            return Err(error);
        }
    };
    if let Some(stored) = settings
        .saved_connections
        .iter_mut()
        .find(|c| c.id == connection.id)
    {
        *stored = connection.clone();
    }

    log::info!("Added remote server");

    // Save settings
    save_remote_settings(&app, &settings)?;

    Ok(connection)
}

#[tauri::command]
pub async fn discover_remote_servers(
    timeout_ms: Option<u64>,
) -> Result<Vec<DiscoveredRemoteServer>, String> {
    let local_machine_id = get_local_machine_id().ok();
    crate::remote::discovery::discover_remote_servers(
        local_machine_id.as_deref(),
        std::time::Duration::from_millis(timeout_ms.unwrap_or(1_200)),
    )
    .await
}

/// Remove a remote server connection
#[tauri::command]
pub async fn remove_remote_server(
    app: AppHandle,
    target: removal::Target,
    remote_settings: State<'_, AsyncMutex<RemoteSettings>>,
    server_manager: State<'_, AsyncMutex<RemoteServerManager>>,
) -> Result<removal::Outcome, String> {
    let _password_change = PASSWORD_CHANGE.lock().await;
    let was_active = {
        let mut settings = remote_settings.lock().await;
        target.commit(&mut settings, |next| {
            let record = remote_settings_record(&app, next)?;
            app.store(remote_store::FILE)
                .and_then(|store| store.save_changes(vec![("remote_settings", Some(record))]))
                .map_err(|_| "Could not save the connection removal.".to_string())
        })?
    };
    // Settings persisted — safe to forget the secret now. A failure here only
    // leaves an orphaned keychain entry (no connection references it), so warn
    // rather than fail the already-completed removal.
    if delete_connection_password(&app, &target.id).is_err() {
        log::warn!("Could not finish removing a saved connection password");
    }
    drop(_password_change);
    crate::commands::audio::invalidate_recording_config_cache(&app).await;
    if was_active {
        let restore = {
            let settings = remote_settings.lock().await;
            if !target.still_removed(&settings) {
                return Ok(removal::Outcome::Removed);
            }
            selection::pending_restore(&settings)
        };
        if selection::publish_command(&app, &remote_settings, &server_manager, restore)
            .await
            .is_err()
        {
            return Ok(removal::Outcome::SharingStateUnsaved);
        }
    }

    Ok(removal::Outcome::Removed)
}

pub(super) fn apply_server_update(
    settings: &mut RemoteSettings,
    server_id: &str,
    host: String,
    port: u16,
    password: Option<String>,
    name: Option<String>,
    model: Option<String>,
) -> Result<SavedConnection, String> {
    let was_active = settings.active_connection_id.as_deref() == Some(server_id);

    settings.remove_connection(server_id)?;

    let display_name = name.unwrap_or_else(|| format!("{}:{}", host, port));
    let mut connection = settings.add_connection(host, port, password, Some(display_name), model);

    // Preserve the existing connection ID to keep external references stable
    connection.id = server_id.to_string();
    if let Some(last) = settings.saved_connections.last_mut() {
        last.id = server_id.to_string();
    }

    if was_active {
        settings.active_connection_id = Some(server_id.to_string());
    }

    Ok(connection)
}

/// Update an existing remote server connection
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn update_remote_server(
    app: AppHandle,
    server_id: String,
    trust: Option<TrustChoice>,
    host: String,
    port: u16,
    password: Option<String>,
    preserve_password: Option<bool>,
    name: Option<String>,
    remote_settings: State<'_, AsyncMutex<RemoteSettings>>,
) -> Result<SavedConnection, String> {
    let _password_change = PASSWORD_CHANGE.lock().await;
    let existing = {
        let settings = remote_settings.lock().await;
        settings
            .get_connection(&server_id)
            .ok_or_else(|| format!("Server '{}' not found", server_id))?
            .clone()
    };

    let trust = trust.unwrap_or_else(|| TrustChoice {
        fingerprint: existing.tls.as_ref().map(|p| p.fingerprint.clone()),
        plaintext_allowed: existing.plaintext_allowed
            && existing.host == host
            && existing.port == port,
    });
    let pin = trust.pin()?;
    if existing.tls.is_some() && pin.is_none() {
        return Err("Cannot downgrade a pinned server".into());
    }
    let preserve_password = preserve_password.unwrap_or(false);

    // Snapshot the current secure-store secret so we can restore it if persisting
    // the updated connection fails below (mirrors `start_sharing`'s rollback).
    // Without this, a save failure would leave the persisted connection pointing
    // at the old marker while the secret has already been replaced/removed.
    let previous_password = if preserve_password {
        None
    } else {
        get_connection_password(&app, &server_id)?
            .or_else(|| unmoved_legacy_password(&remote_connection_password_key(&server_id)))
    };
    let resolved_password = if preserve_password {
        get_connection_password(&app, &server_id)?.or(existing.password.clone())
    } else {
        secure_set_optional(
            &app,
            &remote_connection_password_key(&server_id),
            password.as_deref(),
        )?
    };

    // Try to test connection to get model info, but don't require it
    let model =
        match client::test_connection(&trust.connection(&host, port, resolved_password.clone()))
            .await
        {
            Ok(status) => Some(status.model),
            Err(_) => existing.model.clone(), // Keep existing model if connection fails
        };

    let mut settings = remote_settings.lock().await;
    // Snapshot in-memory state so a failed save restores it symmetrically with
    // the keychain rollback below.
    let settings_snapshot = settings.clone();
    let saved_password = (!preserve_password)
        .then(|| resolved_password.clone())
        .flatten();
    let mut connection = apply_server_update(
        &mut settings,
        &server_id,
        host,
        port,
        resolved_password,
        name,
        model,
    )?;

    connection.tls = if existing.tls.as_ref().map(|p| &p.fingerprint) == trust.fingerprint.as_ref()
    {
        existing.tls
    } else {
        pin
    };
    connection.plaintext_allowed = trust.plaintext_allowed;
    if let Some(last) = settings.saved_connections.last_mut() {
        *last = connection.clone();
    }
    log::info!("Updated remote server");

    match save_remote_settings(&app, &settings) {
        Ok(()) => Ok(connection),
        Err(error) => {
            // Roll back the in-memory mutation so later reads don't observe the
            // half-applied update.
            *settings = settings_snapshot;
            if !preserve_password {
                if let Err(rollback_error) = roll_back_password(
                    &app,
                    &remote_connection_password_key(&server_id),
                    saved_password.as_deref(),
                    previous_password.as_deref(),
                ) {
                    log::warn!(
                        "Failed to roll back remote connection password after save failure for '{}': {}",
                        server_id,
                        rollback_error
                    );
                }
            }
            Err(error)
        }
    }
}

/// List all saved remote server connections
#[tauri::command]
pub async fn list_remote_servers(
    remote_settings: State<'_, AsyncMutex<RemoteSettings>>,
) -> Result<Vec<SavedConnection>, String> {
    let settings = remote_settings.lock().await;
    Ok(settings.list_connections())
}

/// Test connection to a saved remote server
/// Also updates the cached model if it changed and refreshes the tray menu
#[tauri::command]
pub async fn test_remote_server(
    app: AppHandle,
    server_id: String,
    remote_settings: State<'_, AsyncMutex<RemoteSettings>>,
) -> Result<StatusResponse, String> {
    // Get connection info and cached model
    let (connection, cached_model) = {
        let settings = remote_settings.lock().await;
        let conn = settings
            .get_connection(&server_id)
            .ok_or_else(|| format!("Server '{}' not found", server_id))?
            .clone();
        let cached = conn.model.clone();
        (conn, cached)
    };

    // Test the connection
    let status =
        match client::test_connection(&RemoteServerConnection::from_saved(&connection)).await {
            Ok(status) => status,
            Err(error) => {
                {
                    let mut settings = remote_settings.lock().await;
                    settings.update_connection_status(
                        &server_id,
                        connection_status_for_remote_error(&error),
                        None,
                        None,
                    );
                    if let Err(save_error) = save_remote_settings(&app, &settings) {
                        log::warn!(
                            "Failed to save remote settings after test probe failure: {}",
                            save_error
                        );
                    }
                }
                return Err(error.to_string());
            }
        };

    // Persist the freshly advertised capabilities (authoritative) and the model.
    let new_model = Some(status.model.clone());
    let model_changed = cached_model != new_model;
    {
        let mut settings = remote_settings.lock().await;
        if let Some(conn) = settings
            .saved_connections
            .iter_mut()
            .find(|c| c.id == server_id)
        {
            // A successful probe is authoritative for capabilities: this clears
            // stale caps when the host no longer advertises context support.
            conn.capabilities = status.capabilities.clone();
            if model_changed {
                conn.model = new_model;
            }
        }
        save_remote_settings(&app, &settings)?;
    }

    if model_changed {
        log::info!("🔄 [REMOTE] Model changed");

        // Refresh tray menu to show new model
        if let Err(e) = crate::commands::settings::update_tray_menu(app.clone()).await {
            log::warn!(
                "🔄 [REMOTE] Failed to update tray menu after model change: {}",
                e
            );
        } else {
            log::info!("🔄 [REMOTE] Tray menu updated with new model");
        }
    }

    Ok(status)
}

/// Check the status of a single remote server
/// Internal helper: probes a single connection and refreshes its cached status.
/// Not a Tauri command — invoked from other remote/settings command handlers.
pub(crate) async fn refresh_saved_connection_status(
    app: &AppHandle,
    server_id: &str,
) -> Result<SavedConnection, String> {
    probe_saved_connection(app, server_id)
        .await
        .map(|(connection, _)| connection)
}

pub(super) async fn probe_saved_connection(
    app: &AppHandle,
    server_id: &str,
) -> Result<(SavedConnection, Option<[u8; 32]>), String> {
    let remote_settings = app.state::<AsyncMutex<RemoteSettings>>();
    let local_machine_id = get_local_machine_id().ok();

    let server = {
        let settings = remote_settings.lock().await;
        settings
            .get_connection(server_id)
            .cloned()
            .ok_or_else(|| format!("Server '{}' not found", server_id))?
    };

    let check_result = client::test_connection(&RemoteServerConnection::from_saved(&server)).await;

    let observed = check_result
        .as_ref()
        .ok()
        .and_then(|status| crate::recording::origin::peer(&server, &status.machine_id));
    let (new_status, new_model, capabilities) = match check_result {
        Ok(status_response) => {
            let capabilities = status_response.capabilities.clone();
            if is_self_connection(local_machine_id.as_deref(), &status_response.machine_id) {
                (
                    ConnectionStatus::SelfConnection,
                    Some(status_response.model),
                    Some(capabilities),
                )
            } else {
                (
                    ConnectionStatus::Online,
                    Some(status_response.model),
                    Some(capabilities),
                )
            }
        }
        Err(error) => {
            let status = connection_status_for_remote_error(&error);
            log::warn!("[Remote Client] Status probe failed: {:?}", status);
            (status, None, None)
        }
    };

    let (updated_server, was_active) = {
        let mut settings = remote_settings.lock().await;
        if !settings.get_connection(server_id).is_some_and(|c| {
            c.host == server.host && c.port == server.port && c.created_at == server.created_at
        }) {
            return Err("The selected computer changed. Try again.".into());
        }
        if let Some(peer) = observed {
            settings.observed_peers.insert(server_id.to_owned(), peer);
        } else {
            settings.observed_peers.remove(server_id);
        }
        let was_active = settings.active_connection_id.as_deref() == Some(server_id);
        settings.update_connection_status(
            server_id,
            new_status.clone(),
            new_model.clone(),
            capabilities,
        );
        if let Err(e) = save_remote_settings(app, &settings) {
            log::warn!("Failed to save remote settings: {}", e);
        }

        let updated_server = settings
            .saved_connections
            .iter()
            .find(|s| s.id == server_id)
            .cloned()
            .ok_or_else(|| format!("Server '{}' not found after update", server_id))?;

        (updated_server, was_active)
    };

    let _ = app.emit(
        "remote-server-status-changed",
        serde_json::json!({
            "serverId": server_id,
            "status": format!("{:?}", new_status),
        }),
    );

    if was_active {
        let availability = crate::recognition::emit_recognition_availability(app).await;
        if let Err(error) =
            crate::recognition::auto_select_model_if_needed(app, &availability).await
        {
            log::warn!(
                "Failed to reconcile onboarding/model selection after active remote refresh: {}",
                error
            );
        }
    }

    log::debug!("🔄 [REMOTE] Server {} status: {:?}", server_id, new_status);
    Ok((updated_server, observed))
}

pub(crate) async fn refresh_active_remote_server_status_impl(
    app: &AppHandle,
    remote_settings: &AsyncMutex<RemoteSettings>,
) -> Result<Option<SavedConnection>, String> {
    refresh_active_with(remote_settings, async |id| {
        refresh_saved_connection_status(app, id).await
    })
    .await
}

pub(super) async fn refresh_active_with(
    remote_settings: &AsyncMutex<RemoteSettings>,
    probe: impl AsyncFnOnce(&str) -> Result<SavedConnection, String>,
) -> Result<Option<SavedConnection>, String> {
    let id = {
        let settings = remote_settings.lock().await;
        let Some(active) = settings.get_active_connection() else {
            return Ok(None);
        };
        active.id.clone()
    };
    let refreshed = probe(&id).await;
    let settings = remote_settings.lock().await;
    if settings
        .get_active_connection()
        .is_none_or(|active| active.id != id)
    {
        return Ok(None);
    }
    refreshed.map(Some)
}

/// Refresh only the active remote server status, if one is selected
#[tauri::command]
pub async fn refresh_active_remote_server_status(
    app: AppHandle,
    remote_settings: State<'_, AsyncMutex<RemoteSettings>>,
) -> Result<Option<SavedConnection>, String> {
    refresh_active_remote_server_status_impl(&app, &remote_settings).await
}

#[tauri::command]
pub async fn check_remote_server_status(
    app: AppHandle,
    server_id: String,
    _remote_settings: State<'_, AsyncMutex<RemoteSettings>>,
) -> Result<SavedConnection, String> {
    log::debug!(
        "🔄 [REMOTE] check_remote_server_status called for {}",
        server_id
    );
    refresh_saved_connection_status(&app, &server_id).await
}

/// Refresh the status of all remote servers (legacy - returns list without checking)
/// For status checks, use check_remote_server_status for each server in parallel
#[tauri::command]
pub async fn refresh_remote_servers(
    remote_settings: State<'_, AsyncMutex<RemoteSettings>>,
) -> Result<Vec<SavedConnection>, String> {
    log::info!("🔄 [REMOTE] refresh_remote_servers called (returning cached list)");
    let settings = remote_settings.lock().await;
    Ok(settings.saved_connections.clone())
}

/// Set the active remote server for transcription
#[tauri::command]
pub async fn set_active_remote_server(
    app: AppHandle,
    server_id: Option<String>,
    remote_settings: State<'_, AsyncMutex<RemoteSettings>>,
    server_manager: State<'_, AsyncMutex<RemoteServerManager>>,
) -> Result<(), String> {
    selection::select(
        &app,
        &remote_settings,
        Some(&server_manager),
        selection::Selection::Command(server_id.as_deref()),
    )
    .await
}

#[tauri::command]
pub async fn source_choice_required(
    remote_settings: State<'_, AsyncMutex<RemoteSettings>>,
) -> Result<bool, String> {
    let settings = remote_settings.lock().await;
    Ok(settings.route_store == crate::remote::settings::RouteStore::Unconfirmed)
}

#[derive(serde::Serialize)]
pub struct FilePeer {
    id: String,
    binding: Option<String>,
}

#[tauri::command]
pub async fn get_file_peer(
    remote_settings: State<'_, AsyncMutex<RemoteSettings>>,
) -> Result<Option<FilePeer>, String> {
    let settings = remote_settings.lock().await;
    if settings.route_store == crate::remote::settings::RouteStore::Unconfirmed {
        return Err(crate::recording::origin::REFUSED.into());
    }
    Ok(settings.active_connection_id.as_ref().map(|id| FilePeer {
        id: id.clone(),
        binding: settings.observed_peers.get(id).map(hex::encode),
    }))
}

/// Get the currently active remote server ID
#[tauri::command]
pub async fn get_active_remote_server(
    remote_settings: State<'_, AsyncMutex<RemoteSettings>>,
) -> Result<Option<String>, String> {
    let settings = remote_settings.lock().await;
    let active_id = settings.active_connection_id.clone();
    log::info!(
        "🔍 [REMOTE] get_active_remote_server returning: {:?}",
        active_id
    );
    Ok(active_id)
}
