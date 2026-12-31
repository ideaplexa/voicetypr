//! LAN source transitions. Probe without locks; serialize stopping and committing
//! with sharing starts/restores. Never hold the route lock while draining HTTP.
use super::*;
use crate::commands::settings::{
    next_tray_menu_generation, update_tray_menu, update_tray_menu_with_generation,
};
use serde_json::json;

#[derive(Clone, Copy)]
pub(in crate::commands) enum Selection<'a> {
    Command(Option<&'a str>),
    TrayPeer(&'a str),
    TrayModel(&'a str),
}

pub(super) type Restore = (u16, Option<String>);

pub(super) fn pending_restore(settings: &RemoteSettings) -> Option<Restore> {
    (settings.active_connection_id.is_none() && settings.sharing_was_active).then(|| {
        (
            settings.server_config.port,
            settings.server_config.password.clone(),
        )
    })
}

// Like removal, publish neither the route nor the store cache on a failed write.
fn persist(app: &AppHandle, settings: &RemoteSettings) -> Result<(), String> {
    if !remote_store::may_write(settings)? {
        return Ok(());
    }
    let store = app
        .store(remote_store::FILE)
        .map_err(|e| format!("Failed to access store: {}", e))?;
    store
        .save_changes(vec![(
            "remote_settings",
            Some(remote_settings_record(app, settings)?),
        )])
        .map_err(|e| format!("Failed to save store: {}", e))
}

type ProbedPeer = (SavedConnection, Option<[u8; 32]>);

fn commit(
    settings: &mut RemoteSettings,
    peer: Option<&ProbedPeer>,
    stopped: bool,
    save: impl FnOnce(&RemoteSettings) -> Result<(), String>,
) -> Result<Option<Restore>, String> {
    if let Some((server, observed)) = peer {
        let current = settings
            .get_connection(&server.id)
            .ok_or_else(|| format!("Connection '{}' not found", server.id))?;
        if current.host != server.host
            || current.port != server.port
            || current.created_at != server.created_at
            || settings.observed_peers.get(&server.id) != observed.as_ref()
        {
            return Err("The selected computer changed. Try again.".into());
        }
        ensure_remote_selection_is_allowed(settings, &server.id)?;
    }
    let mut next = settings.clone();
    next.sharing_was_active |= stopped;
    next.set_active_connection(peer.map(|(server, _)| server.id.clone()))?;
    save(&next)?;
    *settings = next;
    Ok(pending_restore(settings))
}

pub(in crate::commands) async fn select(
    app: &AppHandle,
    remote: &AsyncMutex<RemoteSettings>,
    server: Option<&AsyncMutex<RemoteServerManager>>,
    target: Selection<'_>,
) -> Result<(), String> {
    let id = match target {
        Selection::Command(id) => id,
        Selection::TrayPeer(id) => Some(id),
        Selection::TrayModel(_) => None,
    };
    let peer = if let Some(id) = id {
        {
            let settings = remote.lock().await;
            if matches!(target, Selection::TrayPeer(_)) {
                let connection = settings
                    .get_connection(id)
                    .ok_or_else(|| format!("Connection '{}' not found", id))?;
                if !crate::menu::should_include_remote_connection_in_tray(&connection.status) {
                    return Err("Cannot select this Voicetypr instance as a remote server".into());
                }
            } else {
                ensure_remote_selection_is_allowed(&settings, id)?;
            }
        }
        let peer = probe_saved_connection(app, id).await?;
        if peer.0.status == ConnectionStatus::SelfConnection {
            return Err("Cannot use this Voicetypr instance as its own remote server".into());
        }
        Some(peer)
    } else {
        None
    };

    let mut manager = match server {
        Some(server) if peer.is_some() => Some(server.lock().await),
        _ => None,
    };
    let previous = manager
        .as_deref()
        .and_then(RemoteServerManager::running_config);
    if let Some(manager) = manager.as_mut().filter(|_| previous.is_some()) {
        if matches!(target, Selection::Command(_)) {
            // Preserve the command's secure-store preflight before stopping.
            secure_get_optional(app, SHARING_PASSWORD_KEY)?;
        }
        manager.stop().await;
    }
    let result = {
        let mut settings = remote.lock().await;
        let result = commit(&mut settings, peer.as_ref(), previous.is_some(), |next| {
            persist(app, next)
        });
        if result.is_ok() && peer.is_some() {
            crate::commands::engine_switch::forget(app);
        }
        result
    };
    let restore = match result {
        Ok(restore) => restore,
        Err(error) => {
            if let (Some(manager), Some((port, config, engine))) = (manager.as_mut(), previous) {
                if manager
                    .start(
                        port,
                        config.password,
                        config.server_name,
                        config.model_path,
                        config.model_name,
                        engine,
                        Some(app.clone()),
                    )
                    .await
                    .is_err()
                {
                    log::warn!("Failed to restore sharing after remote selection failed");
                    emit_status(app, manager.get_status());
                }
            }
            return Err(error);
        }
    };
    if previous.is_some() && matches!(target, Selection::Command(_)) {
        let _ = app.emit(
            "sharing-status-changed",
            json!({"enabled": false, "port": null, "model_name": null}),
        );
    }
    drop(manager);
    crate::commands::audio::invalidate_recording_config_cache(app).await;

    match target {
        Selection::Command(_) => {
            publish_command(app, remote, server.expect("command state"), restore).await
        }
        Selection::TrayPeer(id) => {
            update_tray_menu(app.clone()).await?;
            if let Err(e) = app.emit(
                "model-changed",
                json!({"model": format!("remote_{id}"), "engine": "remote"}),
            ) {
                log::warn!("Failed to emit model-changed event: {}", e);
            }
            refresh(app);
            Ok(())
        }
        Selection::TrayModel(model) => {
            refresh(app);
            // The tray hasn't saved the new model yet. Never reconcile or read the old one.
            if let (Some(server), Some(restore)) = (server, restore) {
                let engine = if let Some(p) = crate::cloud_stt::CloudProvider::from_id(model) {
                    p.id()
                } else if model == "tinyasr" {
                    "tinyasr"
                } else if app
                    .state::<AsyncRwLock<WhisperManager>>()
                    .read()
                    .await
                    .get_models_status()
                    .contains_key(model)
                {
                    "whisper"
                } else {
                    "parakeet"
                };
                restore_sharing(app, remote, server, restore, model.to_owned(), engine, true)
                    .await?;
            }
            Ok(())
        }
    }
}

fn refresh(app: &AppHandle) {
    if let Err(e) = app.emit("sharing-status-changed", json!({"refresh": true})) {
        log::warn!("Failed to emit sharing-status-changed event: {}", e);
    }
}

fn emit_status(app: &AppHandle, status: SharingStatus) {
    let _ = app.emit(
        "sharing-status-changed",
        json!({
            "enabled": status.enabled, "port": status.port, "model_name": status.model_name
        }),
    );
}

pub(super) async fn publish_command(
    app: &AppHandle,
    remote: &AsyncMutex<RemoteSettings>,
    server: &AsyncMutex<RemoteServerManager>,
    restore: Option<Restore>,
) -> Result<(), String> {
    refresh(app);
    let availability = crate::recognition::emit_recognition_availability(app).await;
    if let Err(error) = crate::recognition::auto_select_model_if_needed(app, &availability).await {
        log::warn!(
            "Failed to reconcile onboarding/model selection after active remote change: {}",
            error
        );
    }
    let mut flag_save = Ok(());
    if let Some(restore) = restore {
        let Some((mut model, engine)) = app.store("settings").ok().and_then(|store| {
            let model = store.get("current_model")?.as_str()?.to_owned();
            let engine = store
                .get("current_model_engine")
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_else(|| "whisper".into());
            Some((model, engine))
        }) else {
            return Ok(());
        };
        if model.is_empty() {
            let first = app
                .state::<AsyncRwLock<WhisperManager>>()
                .read()
                .await
                .get_first_downloaded_model();
            let Some(first) = first else {
                refresh_unshareable(app, server).await;
                return Ok(());
            };
            model = first;
        }
        match restore_sharing(app, remote, server, restore, model, &engine, false).await {
            Ok(false) => return Ok(()),
            result => flag_save = result.map(|_| ()),
        }
    } else {
        emit_status(app, server.lock().await.get_status());
    }
    // Reserve the generation before spawning so a slow tray build cannot win.
    let generation = next_tray_menu_generation();
    let app = app.clone();
    tokio::spawn(async move {
        if let Err(e) = update_tray_menu_with_generation(app, Some(generation)).await {
            log::warn!("Background tray menu update failed: {}", e);
        }
    });
    flag_save
}

async fn refresh_unshareable(app: &AppHandle, server: &AsyncMutex<RemoteServerManager>) {
    emit_status(app, server.lock().await.get_status());
    let _ = update_tray_menu(app.clone()).await;
}

/// False if skipped (no background tray update needed). Keep the restore intent
/// until start succeeds; a cloud or unavailable model may be replaced later.
async fn restore_sharing(
    app: &AppHandle,
    remote: &AsyncMutex<RemoteSettings>,
    server: &AsyncMutex<RemoteServerManager>,
    (port, password): Restore,
    model: String,
    engine: &str,
    from_tray: bool,
) -> Result<bool, String> {
    let Ok((path, engine)) = resolve_shareable_model_config(app, &model, engine).await else {
        if !from_tray {
            refresh_unshareable(app, server).await;
        }
        return Ok(false);
    };
    let name = hostname::get()
        .ok()
        .and_then(|h| h.into_string().ok())
        .unwrap_or_else(|| "Voicetypr Server".into());
    let mut manager = server.lock().await;
    {
        let settings = remote.lock().await;
        if settings.active_connection_id.is_some() || !settings.sharing_was_active {
            return Ok(false);
        }
    }
    if let Err(e) = manager
        .start(port, password, name, path, model, engine, Some(app.clone()))
        .await
    {
        log::warn!("Failed to auto-restore sharing: {}", e);
        return Ok(true);
    }
    let saved = {
        let mut settings = remote.lock().await;
        settings.sharing_was_active = false;
        save_remote_settings(app, &settings)
    };
    if from_tray {
        saved?;
        refresh(app);
    } else {
        emit_status(app, manager.get_status());
        saved?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(settings: &mut RemoteSettings, host: &str) -> ProbedPeer {
        let c = settings.add_connection(host.into(), DEFAULT_PORT, None, None, None);
        settings.observed_peers.insert(c.id.clone(), [1; 32]);
        (c, Some([1; 32]))
    }

    #[test]
    fn only_clear_restores_after_switching_between_peers() {
        let mut settings = RemoteSettings::default();
        let a = peer(&mut settings, "a");
        let b = peer(&mut settings, "b");
        assert_eq!(commit(&mut settings, None, false, |_| Ok(())), Ok(None));
        for (target, stopped) in [(&a, true), (&b, false)] {
            assert_eq!(
                commit(&mut settings, Some(target), stopped, |_| Ok(())),
                Ok(None)
            );
            assert_eq!(settings.active_connection_id.as_ref(), Some(&target.0.id));
            assert!(settings.sharing_was_active);
        }
        let restore = commit(&mut settings, None, false, |_| Ok(())).unwrap();
        assert_eq!(restore, Some((settings.server_config.port, None)));
        assert!(
            settings.sharing_was_active,
            "retain intent until start succeeds"
        );
        assert!(settings.active_connection_id.is_none());
    }

    #[test]
    fn failed_save_never_publishes_selection_or_restore_intent() {
        let mut settings = RemoteSettings::default();
        let a = peer(&mut settings, "a");
        let before = settings.clone();
        let fail = |_: &RemoteSettings| Err("save".to_string());
        assert_eq!(
            commit(&mut settings, Some(&a), true, fail),
            Err("save".into())
        );
        assert_eq!(settings, before);
        commit(&mut settings, Some(&a), true, |_| Ok(())).unwrap();
        let before = settings.clone();
        assert_eq!(commit(&mut settings, None, false, fail), Err("save".into()));
        assert_eq!(settings, before);
    }

    #[test]
    fn changed_peer_while_stopping_cannot_be_selected() {
        let mut settings = RemoteSettings::default();
        let a = peer(&mut settings, "a");
        settings.observed_peers.insert(a.0.id.clone(), [2; 32]);
        assert!(commit(&mut settings, Some(&a), true, |_| unreachable!()).is_err());
        settings.observed_peers.insert(a.0.id.clone(), [1; 32]);
        settings.saved_connections[0].host = "b".into();
        assert!(commit(&mut settings, Some(&a), true, |_| unreachable!()).is_err());
        assert!(settings.active_connection_id.is_none());
    }
}
