use super::*;

pub(super) fn remote_connection_password_key(server_id: &str) -> String {
    format!("remote_connection_password_{}", server_id)
}

pub(super) fn secure_get_optional(app: &AppHandle, key: &str) -> Result<Option<String>, String> {
    crate::secure_store::secure_get(app, key)
}

pub(super) fn secure_set_optional(
    app: &AppHandle,
    key: &str,
    value: Option<&str>,
) -> Result<Option<String>, String> {
    crate::secure_store::off_the_runtime(|| {
        // Held across the write, so a save can't move a legacy copy in after it.
        let mut unmoved = unmoved_legacy_passwords();
        let saved = match value {
            Some(value) if !value.is_empty() => {
                crate::secure_store::secure_set(app, key, value)?;
                Some(value.to_string())
            }
            _ => {
                crate::secure_store::secure_delete(app, key)?;
                None
            }
        };
        forget_legacy_password(&mut unmoved, app, key);
        Ok(saved)
    })
}

/// Held for the whole of a change to a saved password, from reading the one
/// it replaces to its rollback, so this app's changes never interleave.
pub(super) static PASSWORD_CHANGE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Puts back the password a failed change replaced, unless another change
/// has saved a newer one since: only while `saved`, what this change wrote,
/// is still the stored value.
pub(super) fn roll_back_password(
    app: &AppHandle,
    key: &str,
    saved: Option<&str>,
    previous: Option<&str>,
) -> Result<(), String> {
    let previous = previous.filter(|value| !value.is_empty());
    if !crate::secure_store::secure_compare_and_set(app, key, saved, previous)? {
        log::info!("Kept a newer password instead of rolling back a failed change");
    }
    Ok(())
}

/// Saves a password found in an older settings format only if none is saved
/// yet, so a password another process saved meanwhile is kept. Returns the
/// password now saved. Runs on the main thread at startup, so it doesn't wait
/// for another process: a busy store leaves the old record for next launch.
fn migrate_password(app: &AppHandle, key: &str, legacy: &str) -> Result<Option<String>, String> {
    crate::secure_store::secure_update_without_waiting(app, key, |current| {
        current.or_else(|| (!legacy.is_empty()).then(|| legacy.to_string()))
    })
}

pub(super) fn set_connection_password(
    app: &AppHandle,
    server_id: &str,
    password: Option<&str>,
) -> Result<Option<String>, String> {
    secure_set_optional(app, &remote_connection_password_key(server_id), password)
}

pub(super) fn get_connection_password(
    app: &AppHandle,
    server_id: &str,
) -> Result<Option<String>, String> {
    secure_get_optional(app, &remote_connection_password_key(server_id))
}

pub(super) fn delete_connection_password(app: &AppHandle, server_id: &str) -> Result<(), String> {
    let key = remote_connection_password_key(server_id);
    crate::secure_store::off_the_runtime(|| {
        let mut unmoved = unmoved_legacy_passwords();
        crate::secure_store::secure_delete(app, &key)?;
        forget_legacy_password(&mut unmoved, app, &key);
        Ok(())
    })
}

pub(super) fn remote_settings_has_server_password_marker(
    raw_value: Option<&serde_json::Value>,
) -> bool {
    raw_value
        .and_then(|value| value.get("server_config"))
        .and_then(|server_config| server_config.get("has_password"))
        .and_then(|has_password| has_password.as_bool())
        .unwrap_or(false)
}

pub(super) fn remote_settings_connection_password_markers(
    raw_value: Option<&serde_json::Value>,
) -> std::collections::HashSet<String> {
    raw_value
        .and_then(|value| value.get("saved_connections"))
        .and_then(|connections| connections.as_array())
        .into_iter()
        .flatten()
        .filter(|connection| {
            connection
                .get("has_password")
                .and_then(|has_password| has_password.as_bool())
                .unwrap_or(false)
        })
        .filter_map(|connection| {
            connection
                .get("id")
                .and_then(|id| id.as_str())
                .map(str::to_string)
        })
        .collect()
}

/// Plaintext passwords from an older settings format that startup couldn't
/// move to secure storage, by secure storage key. They live only in the
/// settings record until moved.
static UNMOVED_LEGACY_PASSWORDS: std::sync::Mutex<Vec<(String, String)>> =
    std::sync::Mutex::new(Vec::new());

fn unmoved_legacy_passwords() -> std::sync::MutexGuard<'static, Vec<(String, String)>> {
    UNMOVED_LEGACY_PASSWORDS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The legacy password still waiting to be moved for `key`: until it is, it
/// is the password in effect.
pub(super) fn unmoved_legacy_password(key: &str) -> Option<String> {
    crate::secure_store::off_the_runtime(|| {
        unmoved_legacy_passwords()
            .iter()
            .find(|(pending, _)| pending == key)
            .map(|(_, password)| password.clone())
    })
}

/// The user set or removed this password, or it was moved, so its legacy
/// copies are no longer ones to keep or move. The older settings copy is
/// deleted without an explicit save; the store's autosave writes it, as it
/// does for every settings change.
fn forget_legacy_password(unmoved: &mut Vec<(String, String)>, app: &AppHandle, key: &str) {
    unmoved.retain(|(pending, _)| pending != key);
    if key == SHARING_PASSWORD_KEY {
        if let Ok(settings_store) = app.store("settings") {
            settings_store.delete("sharing_password");
        }
    }
}

/// Moves what it can of the legacy passwords to secure storage and writes the
/// rest back into the record being saved, which otherwise keeps only whether
/// a password is set.
fn keep_unmoved_legacy_passwords(app: &AppHandle, record: &mut serde_json::Value) {
    crate::secure_store::off_the_runtime(|| keep_unmoved_in(app, record));
}

fn keep_unmoved_in(app: &AppHandle, record: &mut serde_json::Value) {
    let mut unmoved = unmoved_legacy_passwords();
    let moved: Vec<String> = unmoved
        .iter()
        .filter(|(key, password)| migrate_password(app, key, password).is_ok())
        .map(|(key, _)| key.clone())
        .collect();
    for key in moved {
        forget_legacy_password(&mut unmoved, app, &key);
    }
    for (key, password) in unmoved.iter() {
        let holder = if key == SHARING_PASSWORD_KEY {
            record.get_mut("server_config")
        } else {
            record
                .get_mut("saved_connections")
                .and_then(|connections| connections.as_array_mut())
                .and_then(|connections| {
                    connections.iter_mut().find(|connection| {
                        connection
                            .get("id")
                            .and_then(|id| id.as_str())
                            .is_some_and(|id| remote_connection_password_key(id) == *key)
                    })
                })
        };
        if let Some(holder) = holder.and_then(|holder| holder.as_object_mut()) {
            holder.insert("password".to_string(), password.clone().into());
        }
    }
}

pub(super) fn remote_settings_record(
    app: &AppHandle,
    settings: &RemoteSettings,
) -> Result<serde_json::Value, String> {
    let mut record = serde_json::to_value(settings)
        .map_err(|e| format!("Failed to serialize settings: {}", e))?;
    keep_unmoved_legacy_passwords(app, &mut record);
    Ok(record)
}

/// Save remote settings to the store
pub fn save_remote_settings(app: &AppHandle, settings: &RemoteSettings) -> Result<(), String> {
    if !remote_store::may_write(settings)? {
        return Ok(());
    }
    let store = app
        .store(remote_store::FILE)
        .map_err(|e| format!("Failed to access store: {}", e))?;

    store.set("remote_settings", remote_settings_record(app, settings)?);
    store
        .save()
        .map_err(|e| format!("Failed to save store: {}", e))?;

    Ok(())
}

/// Load remote settings from the store
pub(crate) fn normalize_loaded_active_remote_status(settings: &mut RemoteSettings) {
    let Some(active_id) = settings.active_connection_id.clone() else {
        return;
    };

    if let Some(connection) = settings
        .saved_connections
        .iter_mut()
        .find(|c| c.id == active_id)
    {
        connection.status = ConnectionStatus::Unknown;
        return;
    }

    settings.active_connection_id = None;
}

pub fn load_remote_settings(app: &AppHandle) -> RemoteSettings {
    let (mut settings, raw_value) = remote_store::read(app);
    settings.direct_provider = crate::commands::audio::route::stored_provider(app);
    if settings.route_store != crate::remote::settings::RouteStore::Ready {
        return settings;
    }

    let server_had_password_marker = remote_settings_has_server_password_marker(raw_value.as_ref());
    let connection_password_markers =
        remote_settings_connection_password_markers(raw_value.as_ref());

    let mut migrated_legacy_secret = false;
    // Saving the settings drops plaintext passwords from them, so it waits
    // until every one of them is in secure storage.
    unmoved_legacy_passwords().clear();
    let mut unmoved = Vec::new();

    let mut sharing_password_secured = false;
    match secure_get_optional(app, SHARING_PASSWORD_KEY) {
        Ok(Some(stored_password)) => {
            settings.server_config.password = Some(stored_password);
            sharing_password_secured = true;
        }
        Ok(None)
            if settings
                .server_config
                .password
                .as_ref()
                .is_some_and(|p| !p.is_empty()) =>
        {
            let legacy = settings.server_config.password.clone().unwrap_or_default();
            match migrate_password(app, SHARING_PASSWORD_KEY, &legacy) {
                Ok(saved) => {
                    settings.server_config.password = saved;
                    migrated_legacy_secret = true;
                }
                Err(error) => {
                    unmoved.push((SHARING_PASSWORD_KEY.to_string(), legacy));
                    log::warn!(
                        "🔧 [REMOTE] Failed to migrate sharing password to secure store: {}",
                        error
                    );
                }
            }
        }
        Ok(None) if server_had_password_marker => {
            log::warn!(
                "🔧 [REMOTE] Sharing was saved with a password marker, but no secure password was available; disabling auto-start to fail closed"
            );
            settings.server_config.password = None;
            settings.server_config.enabled = false;
            settings.sharing_was_active = false;
            migrated_legacy_secret = true;
        }
        Ok(None) => {}
        Err(error) => {
            if let Some(legacy) = settings
                .server_config
                .password
                .clone()
                .filter(|p| !p.is_empty())
            {
                unmoved.push((SHARING_PASSWORD_KEY.to_string(), legacy));
            }
            log::warn!(
                "🔧 [REMOTE] Failed to read sharing password from secure store: {}",
                error
            );
            if settings.server_config.password.is_none() && server_had_password_marker {
                settings.server_config.enabled = false;
                settings.sharing_was_active = false;
            }
        }
    }

    if settings.server_config.password.is_none() {
        if let Ok(settings_store) = app.store("settings") {
            if let Some(legacy_password) = settings_store
                .get("sharing_password")
                .and_then(|v| v.as_str().map(|s| s.to_string()))
            {
                if legacy_password.is_empty() {
                    settings_store.delete("sharing_password");
                    let _ = settings_store.save();
                    migrated_legacy_secret = true;
                } else {
                    match migrate_password(app, SHARING_PASSWORD_KEY, &legacy_password) {
                        Ok(migrated) => {
                            settings.server_config.password = migrated;
                            settings_store.delete("sharing_password");
                            let _ = settings_store.save();
                            migrated_legacy_secret = true;
                        }
                        Err(error) => {
                            log::warn!(
                            "🔧 [REMOTE] Failed to migrate legacy sharing password to secure store: {}; disabling auto-start to fail closed",
                            error
                        );
                            unmoved.push((SHARING_PASSWORD_KEY.to_string(), legacy_password));
                            settings.server_config.password = None;
                            settings.server_config.enabled = false;
                            settings.sharing_was_active = false;
                            migrated_legacy_secret = true;
                        }
                    }
                }
            }
        }
    }

    // A legacy copy left behind when its move finished on a later save.
    if sharing_password_secured {
        if let Ok(settings_store) = app.store("settings") {
            if settings_store.delete("sharing_password") {
                let _ = settings_store.save();
            }
        }
    }

    for connection in &mut settings.saved_connections {
        match get_connection_password(app, &connection.id) {
            Ok(Some(stored_password)) => {
                connection.password = Some(stored_password);
            }
            Ok(None) if connection.password.as_ref().is_some_and(|p| !p.is_empty()) => {
                let legacy = connection.password.clone().unwrap_or_default();
                match migrate_password(
                    app,
                    &remote_connection_password_key(&connection.id),
                    &legacy,
                ) {
                    Ok(saved) => {
                        connection.password = saved;
                        migrated_legacy_secret = true;
                    }
                    Err(error) => {
                        unmoved.push((remote_connection_password_key(&connection.id), legacy));
                        log::warn!(
                            "🔧 [REMOTE] Failed to migrate password for saved connection '{}': {}",
                            connection.id,
                            error
                        );
                    }
                }
            }
            Ok(None) if connection_password_markers.contains(&connection.id) => {
                log::warn!(
                    "🔧 [REMOTE] Saved connection '{}' has a password marker, but no secure password was available",
                    connection.id
                );
                connection.password = None;
            }
            Ok(None) => {}
            Err(error) => {
                if let Some(legacy) = connection.password.clone().filter(|p| !p.is_empty()) {
                    unmoved.push((remote_connection_password_key(&connection.id), legacy));
                }
                log::warn!(
                    "🔧 [REMOTE] Failed to read password for saved connection '{}': {}",
                    connection.id,
                    error
                );
            }
        }
    }

    normalize_loaded_active_remote_status(&mut settings);
    *unmoved_legacy_passwords() = unmoved;
    if migrated_legacy_secret {
        let _ = save_remote_settings(app, &settings);
    }

    log::info!(
        "🔧 [REMOTE] Loaded settings: {} connections, active_id={:?}",
        settings.saved_connections.len(),
        settings.active_connection_id
    );

    model_control::set_model_control_enabled(settings.server_config.allow_model_control);
    paste::set_remote_paste_enabled(settings.server_config.allow_remote_paste);

    settings
}
