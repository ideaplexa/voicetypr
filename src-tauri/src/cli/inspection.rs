//! No desktop startup, recovery sweeps, model directory creation or key writes.
use crate::{parakeet::ParakeetManager, whisper::manager::WhisperManager};
use std::error::Error;
use tauri::{
    async_runtime::{Mutex, RwLock},
    AppHandle, Manager, Runtime,
};
use tauri_plugin_store::{Error as StoreError, StoreBuilder};

pub(super) fn runtime_error(json: bool) -> String {
    super::format_cli_error("Unable to read local configuration.", json)
}

pub(super) fn build(
    context: tauri::Context<tauri::Wry>,
    providers: bool,
) -> Result<tauri::App, Box<dyn Error>> {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_store::Builder::new().build())
        .build(context)?;
    prepare(app.handle(), providers)?;
    Ok(app)
}

pub(super) fn prepare<R: Runtime>(
    app: &AppHandle<R>,
    providers: bool,
) -> Result<(), Box<dyn Error>> {
    // The plugin normally ignores load errors. Start with an empty in-memory
    // store and explicitly load once so even a missing file has no stale values.
    let store = StoreBuilder::new(app, "settings")
        .create_new()
        .disable_auto_save()
        .build()?;
    match store.reload_ignore_defaults() {
        Ok(()) => {}
        Err(StoreError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => {
            store.close_resource();
            return Err("Settings unavailable".into());
        }
    }
    let directory = app.path().app_data_dir()?;
    let models = directory.join("models");
    app.manage(RwLock::new(WhisperManager::new(models.clone())));
    if providers {
        if directory
            .join(crate::secure_store::SECURE_STORE_FILE)
            .try_exists()?
        {
            #[cfg(windows)]
            crate::secure_store::windows_identity::initialize_read_only(&directory)?;
            #[cfg(not(windows))]
            crate::secure_store::initialize_encryption_key()?;
        }
        app.manage(ParakeetManager::new(models.join("parakeet")));
        let remote = crate::commands::remote::remote_store::read(app).0;
        if remote.route_store == crate::remote::settings::RouteStore::Unconfirmed {
            return Err("Remote settings unavailable".into());
        }
        app.manage(Mutex::new(remote));
    }
    Ok(())
}
