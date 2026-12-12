use crate::remote::settings::{RemoteSettings, RouteStore};
use serde::Deserialize;
use serde_json::Value;
use tauri::{AppHandle, Runtime};
use tauri_plugin_store::{Error, StoreExt};

pub(super) const FILE: &str = "voicetypr-store.json";
pub(super) const READ_ONLY: &str =
    "Could not read network settings. Restore them and restart Voicetypr before changing sharing.";

pub(crate) fn read<R: Runtime>(app: &AppHandle<R>) -> (RemoteSettings, Option<Value>) {
    let fallback = || {
        log::warn!("Network settings could not be read; dictation requires a source choice");
        (
            RemoteSettings {
                route_store: RouteStore::Unconfirmed,
                ..Default::default()
            },
            None,
        )
    };
    let Ok(store) = app.store(FILE) else {
        return fallback();
    };
    match store.reload_ignore_defaults() {
        Err(Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            return (RemoteSettings::default(), None);
        }
        Err(_) => {
            store.close_resource();
            return fallback();
        }
        Ok(()) => {}
    }
    let Some(raw) = store.get("remote_settings") else {
        return (RemoteSettings::default(), None);
    };
    if let Some(settings) = raw
        .get("active_connection_id")
        .and_then(|_| RemoteSettings::deserialize(&raw).ok())
    {
        if settings.active_connection_id.is_none() || settings.get_active_connection().is_some() {
            return (settings, Some(raw));
        }
    }
    store.close_resource();
    fallback()
}

pub(super) fn may_write(settings: &RemoteSettings) -> Result<bool, String> {
    if settings.route_store == RouteStore::Ready {
        return Ok(true);
    }
    if settings.server_config != Default::default() || !settings.saved_connections.is_empty() {
        return Err(READ_ONLY.into());
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::audio::route::TakeRoute;
    use std::fs;
    use tauri::{async_runtime::Mutex, Manager};

    #[test]
    fn only_a_readable_profile_or_an_explicit_new_choice_can_use_the_saved_engine() {
        let mut lan = RemoteSettings::default();
        let server = lan.add_connection("127.0.0.1".into(), 1234, None, None, None);
        lan.set_active_connection(Some(server.id)).unwrap();
        let valid = serde_json::json!({"remote_settings":lan});
        let direct = serde_json::json!({"remote_settings":RemoteSettings::default()});
        let mut omitted = valid.clone();
        omitted["remote_settings"]
            .as_object_mut()
            .unwrap()
            .remove("active_connection_id");
        let tuple = serde_json::json!({"remote_settings":[lan.server_config,lan.saved_connections,null,false]});
        let mut malformed = valid.clone();
        malformed["remote_settings"]["saved_connections"][0]["port"] = "invalid".into();
        let mut missing = valid.clone();
        missing["remote_settings"]["saved_connections"] = serde_json::json!([]);
        for (bytes, expected) in [
            (None, RouteStore::Ready),
            (Some("{}".into()), RouteStore::Ready),
            (Some(direct.to_string()), RouteStore::Ready),
            (Some(valid.to_string()), RouteStore::Ready),
            (Some(omitted.to_string()), RouteStore::Unconfirmed),
            (Some(tuple.to_string()), RouteStore::Unconfirmed),
            (Some(malformed.to_string()), RouteStore::Unconfirmed),
            (Some(missing.to_string()), RouteStore::Unconfirmed),
            (Some("{".into()), RouteStore::Unconfirmed),
        ] {
            let root = tempfile::tempdir().unwrap();
            let mut context = tauri::test::mock_context(tauri::test::noop_assets());
            context.config_mut().identifier = root.path().to_str().unwrap().into();
            let app = tauri::test::mock_builder()
                .plugin(tauri_plugin_store::Builder::default().build())
                .build(context)
                .unwrap();
            let app = app.handle();
            let path = tauri_plugin_store::resolve_store_path(app, FILE).unwrap();
            if let Some(data) = &bytes {
                fs::write(&path, data).unwrap();
            }
            let (settings, _) = read(app);
            assert_eq!(settings.route_store, expected);
            let selected = settings.get_active_connection().is_some();
            app.manage(Mutex::new(settings));
            if expected == RouteStore::Ready {
                assert_eq!(
                    matches!(TakeRoute::capture(app), TakeRoute::Direct),
                    !selected
                );
                continue;
            }
            assert!(app.get_store(FILE).is_none());
            let remote = app.state::<Mutex<RemoteSettings>>();
            {
                let mut settings = remote.blocking_lock();
                assert!(!may_write(&settings).unwrap());
                settings.set_active_connection(None).unwrap();
                settings.confirm_model_choice(&["speech_language".into()], "deepgram");
            }
            assert!(matches!(TakeRoute::capture(app), TakeRoute::Unconfirmed));
            remote.blocking_lock().confirm_model_choice(
                &["current_model".into(), "current_model_engine".into()],
                "deepgram",
            );
            assert!(matches!(TakeRoute::capture(app), TakeRoute::Direct));
            assert!(!may_write(&remote.blocking_lock()).unwrap());
            assert_eq!(fs::read_to_string(&path).unwrap(), bytes.unwrap());
        }
    }
}
