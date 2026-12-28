use std::path::{Path, PathBuf};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_store::StoreExt;

use crate::recording::storage::AudioResetPlan;
use crate::remote::settings::RemoteSettings;
use crate::utils::reset_directory;

fn preflight_reset(
    roots: &[PathBuf],
    identifier: &str,
    shared_roles: &[(usize, usize)],
    directories: &[(PathBuf, &'static str, PathBuf)],
    audio: &AudioResetPlan,
) -> Result<(), &'static str> {
    reset_directory::validate_roles(roots, identifier, shared_roles)?;
    for (path, _, base) in directories {
        reset_directory::validate(path, identifier, base)?;
    }
    audio.preflight(identifier)
}

// secure.dat is a sibling of these directories and must survive reset.
pub(crate) fn app_data_directories_to_clear(app_data_dir: &Path) -> [(PathBuf, &'static str); 4] {
    [
        (app_data_dir.join("stores"), "Stores directory"),
        (app_data_dir.join("models"), "Downloaded models"),
        (
            app_data_dir.join("parakeet-tdt-0.6b-v3"),
            "Parakeet model data",
        ),
        (
            app_data_dir.join("parakeet-tdt-0.6b-v2"),
            "Parakeet model data",
        ),
        // Audio is cleared by storage::clear_audio, which protects live writers.
    ]
}

#[cfg(any(target_os = "macos", test))]
fn macos_directories_to_clear(home: &Path, identifier: &str) -> [(PathBuf, &'static str); 3] {
    [
        (
            home.join("Library/Logs").join(identifier),
            "Application logs",
        ),
        (home.join("Library/WebKit").join(identifier), "WebKit data"),
        (
            home.join("Library/Caches/com.apple.nsurlsessiond/Downloads")
                .join(identifier),
            "Download cache",
        ),
    ]
}

#[cfg(any(target_os = "windows", test))]
fn windows_directories_to_clear(local_data: &Path) -> [(PathBuf, &'static str); 1] {
    [(local_data.join("logs"), "Application logs")]
}

const CACHE_DIRECTORY: &str = "Cache directory";

/// On Windows the cache root is also the local data root, which holds the
/// running window's WebView2 profile; Windows refuses to delete it, and the
/// failed delete used to abort the reset after the logs were already gone.
/// The profile's contents are cleared through WebView2 instead.
#[cfg(target_os = "windows")]
const LIVE_CACHE_CHILD: Option<&str> = Some("EBWebView");
#[cfg(not(target_os = "windows"))]
const LIVE_CACHE_CHILD: Option<&str> = None;

fn clear_directory(
    path: &Path,
    item: &str,
    identifier: &str,
    base: &Path,
    errors: &mut Vec<String>,
    cleared_items: &mut Vec<String>,
) {
    let result = match LIVE_CACHE_CHILD.filter(|_| item == CACHE_DIRECTORY) {
        Some(keep) => reset_directory::remove_contents_except(path, identifier, base, keep),
        None => reset_directory::remove(path, identifier, base),
    };
    match result {
        Ok(true) => cleared_items.push(item.to_string()),
        Ok(false) => {}
        Err(error) => errors.push(format!("Failed to clear {item}: {error}")),
    }
}

// No interactive elevation prompt: resetting this user's app permissions does
// not need administrator privileges. Bound OS commands and kill on timeout.
#[cfg(any(target_os = "macos", target_os = "windows"))]
async fn reset_system_command(program: &str, args: &[&str]) -> Result<bool, String> {
    let mut command = tokio::process::Command::new(program);
    command
        .args(args)
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    tokio::time::timeout(Duration::from_secs(10), command.status())
        .await
        .map_err(|_| "System reset command timed out".to_string())?
        .map(|status| status.success())
        .map_err(|_| "Could not run system reset command".to_string())
}

#[derive(serde::Serialize)]
pub struct ResetResult {
    pub success: bool,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub cleared_items: Vec<String>,
}

impl ResetResult {
    fn new(errors: Vec<String>, warnings: Vec<String>, cleared_items: Vec<String>) -> Self {
        Self {
            success: errors.is_empty(),
            errors,
            warnings,
            cleared_items,
        }
    }
}

async fn commit_settings_reset(
    remote: Option<&tauri::async_runtime::Mutex<RemoteSettings>>,
    clear_and_save: impl FnOnce() -> bool,
) -> bool {
    let _settings = crate::commands::settings::SETTINGS_SAVE_LOCK.lock().await;
    let mut remote = match remote {
        Some(remote) => Some(remote.lock().await),
        None => None,
    };
    crate::trigger::policy::with_recording_keys_lock(|| {
        let saved = clear_and_save();
        if let Some(remote) = remote.as_mut() {
            remote.direct_provider = None;
        }
        saved
    })
}

#[tauri::command]
pub async fn reset_app_data(app: AppHandle) -> Result<ResetResult, String> {
    log::info!("Starting app data reset");
    let identifier = app.config().identifier.clone();
    #[cfg(target_os = "macos")]
    let home = app
        .path()
        .home_dir()
        .map_err(|_| "Home directory unavailable")?;
    let data = app
        .path()
        .app_data_dir()
        .map_err(|_| "App storage unavailable")?;
    let cache = app
        .path()
        .app_cache_dir()
        .map_err(|_| "App cache unavailable")?;
    let data_base = data
        .parent()
        .ok_or("App storage unavailable")?
        .to_path_buf();
    let cache_base = cache.parent().ok_or("App cache unavailable")?.to_path_buf();
    let mut roots = vec![data.clone(), cache.clone()];
    let mut directories: Vec<_> = app_data_directories_to_clear(&data)
        .into_iter()
        .map(|(path, item)| (path, item, data_base.clone()))
        .collect();
    directories.push((cache, CACHE_DIRECTORY, cache_base));
    #[cfg(target_os = "macos")]
    for (path, item) in macos_directories_to_clear(&home, &identifier) {
        let base = path
            .parent()
            .ok_or("App storage unavailable")?
            .to_path_buf();
        roots.push(path.clone());
        directories.push((path, item, base));
    }
    #[cfg(target_os = "windows")]
    let shared_roles = {
        let local = app
            .path()
            .app_local_data_dir()
            .map_err(|_| "App local storage unavailable")?;
        let base = local.parent().ok_or("App local storage unavailable")?;
        for (path, item) in windows_directories_to_clear(&local) {
            directories.push((path, item, base.to_path_buf()));
        }
        roots.push(local);
        // Tauri/dirs: cache_dir and data_local_dir both use LocalAppData;
        // app_data_dir uses RoamingAppData. Only cache/local may be identical.
        vec![(1, roots.len() - 1)]
    };
    #[cfg(not(target_os = "windows"))]
    let shared_roles = Vec::new();
    let audio = AudioResetPlan::new(data, crate::recording::file_jobs::temp_dir());
    // Validate every deletion target, audio root and role footprint before ANY
    // mutation (including cancellation of active audio). Keep the checked plan
    // rather than resolving storage paths again after clearing has begun.
    let check_identifier = identifier.clone();
    let (directories, audio) = tauri::async_runtime::spawn_blocking(move || {
        preflight_reset(
            &roots,
            &check_identifier,
            &shared_roles,
            &directories,
            &audio,
        )?;
        Ok::<_, &'static str>((directories, audio))
    })
    .await
    .map_err(|_| "Could not validate app storage")??;

    let mut errors = Vec::new();
    #[cfg(target_os = "macos")]
    let mut warnings = Vec::new();
    #[cfg(not(target_os = "macos"))]
    let warnings = Vec::new();
    let mut cleared_items = Vec::new();
    match crate::recording::storage::clear_audio(&app, audio).await {
        Ok(()) => cleared_items.push("Saved and temporary audio".to_string()),
        Err(error) => errors.push(error),
    }

    // Held to the end: no profile sync writes while the reset runs.
    let (_sync_stopped, sync_erased) = crate::account::sync::reset(&app).await;
    if let Err(error) = sync_erased {
        errors.push(format!("Failed to clear profile sync data: {error}"));
    }

    match crate::writing::tone::reset_tone_profiles(app.clone(), None) {
        Ok(()) => cleared_items.push("Learned tone profiles".to_string()),
        Err(error) => errors.push(error.to_string()),
    }

    match crate::commands::remote::reset_remote_state(&app).await {
        Ok(()) => cleared_items.push("Network sharing and remote servers".to_string()),
        Err(error) => errors.push(error),
    }

    for (name, item) in [
        ("settings", "Settings store"),
        ("transcriptions", "Transcriptions store"),
        ("dictionary_suggestions", "Dictionary suggestions"),
    ] {
        match app.store(name) {
            Ok(store) => {
                let saved = if name == "settings" {
                    let remote = app.try_state::<tauri::async_runtime::Mutex<RemoteSettings>>();
                    commit_settings_reset(remote.as_deref(), || {
                        let key = crate::commands::settings::WHISPER_SPEED_MODE_DEFAULT_ON_MIGRATED;
                        let marker = store.get(key);
                        store.clear();
                        if let Some(marker) = marker {
                            store.set(key, marker);
                        }
                        store.save().is_ok()
                    })
                    .await
                } else {
                    store.clear();
                    if name == "transcriptions" {
                        crate::commands::history_index::note_reset(&app);
                    }
                    store.save().is_ok()
                };
                if saved {
                    cleared_items.push(item.to_string());
                } else {
                    errors.push(format!("Failed to save cleared {item}"));
                }
            }
            Err(_) => errors.push(format!("Failed to open {item}")),
        }
    }

    crate::commands::audio::invalidate_recording_config_cache(&app).await;

    // FluidAudio's shared model caches are NOT Voicetypr-owned: the sidecar
    // uses Library/Application Support/FluidAudio/Models and Caches/FluidAudio
    // without an app-specific subfolder. Preserve them (and other apps' models).
    // Likewise preserve legacy <identifier>.savedState / <identifier>.WebView2
    // sibling directories: no recursive deletion outside the exact namespace.
    // Filesystem work is off the async executor.
    let delete_identifier = identifier.clone();
    let (delete_errors, deleted) = tauri::async_runtime::spawn_blocking(move || {
        let mut errors = Vec::new();
        let mut deleted = Vec::new();
        for (path, item, base) in directories {
            clear_directory(
                &path,
                item,
                &delete_identifier,
                &base,
                &mut errors,
                &mut deleted,
            );
        }
        (errors, deleted)
    })
    .await
    .map_err(|_| "Could not finish app storage reset")?;
    errors.extend(delete_errors);
    cleared_items.extend(deleted);

    #[cfg(target_os = "macos")]
    {
        // `defaults delete` updates cfprefsd itself; do not kill the user's
        // preferences daemon for every app. These preferences are app data,
        // so execution failures remain errors.
        match reset_system_command("/usr/bin/defaults", &["delete", &identifier]).await {
            Ok(true) => cleared_items.push("System preferences".to_string()),
            Ok(false) => {} // No defaults domain is normal.
            Err(error) => errors.push(error),
        }
        match reset_system_command("/usr/bin/tccutil", &["reset", "All", &identifier]).await {
            Ok(true) => cleared_items.push("System permissions".to_string()),
            // TCC grants are OS integration, not app data. An unregistered
            // dev bundle (or any TCC failure) must not prevent the restart.
            Ok(false) | Err(_) => warnings.push("Could not reset system permissions".to_string()),
        }
    }
    #[cfg(target_os = "windows")]
    {
        // Web storage of the live WebView2 profile kept above.
        if let Some(main) = app.get_webview_window("main") {
            if main.clear_all_browsing_data().is_err() {
                log::warn!("Could not clear WebView2 browsing data during reset");
            }
        }
        // Registry settings are app data, not an OS permission grant.
        let key = format!("HKCU\\Software\\{identifier}");
        match reset_system_command("reg", &["delete", &key, "/f"]).await {
            Ok(true) => cleared_items.push("Registry settings".to_string()),
            Ok(false) => {} // A missing key is normal.
            Err(error) => errors.push(error),
        }
    }

    use tauri::async_runtime::RwLock as AsyncRwLock;
    let whisper_state = app.state::<AsyncRwLock<crate::whisper::manager::WhisperManager>>();
    match tokio::time::timeout(Duration::from_secs(10), whisper_state.write()).await {
        Ok(mut manager) => {
            manager.clear_all();
            cleared_items.push("Runtime state".to_string());
        }
        Err(_) => errors.push("Runtime state reset timed out".to_string()),
    }

    if crate::commands::ai::clear_all_api_key_cache().is_err() {
        errors.push("Failed to clear API key cache".to_string());
    } else {
        cleared_items.push("AI API key cache".to_string());
    }
    if app.emit("app-reset", ()).is_err() {
        errors.push("Failed to emit reset event".to_string());
    }
    log::info!(
        "App data reset completed with {} errors and {} warnings",
        errors.len(),
        warnings.len()
    );
    Ok(ResetResult::new(errors, warnings, cleared_items))
}

#[cfg(test)]
#[path = "reset_tests.rs"]
mod tests;
