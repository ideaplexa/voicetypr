use chrono::{DateTime, Utc};
use serde_json::Value;
use std::sync::Arc;
use tauri::Manager;
use tauri_plugin_store::StoreExt;

// Minimal replacement for tauri-plugin-cache with TTL support using tauri-plugin-store

#[derive(Clone, Debug, Default)]
#[allow(dead_code)]
pub struct SetItemOptions {
    pub ttl: Option<u64>,                   // seconds
    pub compress: Option<bool>,             // ignored
    pub compression_method: Option<String>, // ignored
}

#[derive(serde::Serialize, serde::Deserialize)]
struct CacheEnvelope {
    #[serde(default)]
    __meta: Meta,
    data: Value,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Meta {
    #[serde(default)]
    cached_at: Option<DateTime<Utc>>, // RFC3339
    #[serde(default)]
    ttl: Option<u64>, // seconds
}

/// The licence cache file ("cache"), shared by the app and every CLI run.
///
/// A handle is one licence transaction (a check or a change). Opening it takes
/// an exclusive lock on the file across processes and reads the file as it is
/// now; dropping it releases the lock and closes the store, so no process
/// keeps a copy that a later save (or the plugin's save on exit) could write
/// over another process's changes.
pub struct LicenseCache<R: tauri::Runtime> {
    app: tauri::AppHandle<R>,
    store: Arc<tauri_plugin_store::Store<R>>,
    path: std::path::PathBuf,
    _lock: std::fs::File,
}

const STORE: &str = "cache";

/// How long a transaction waits for another process's licence check, which
/// is bounded by its own network timeouts.
#[cfg(not(test))]
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(60);
#[cfg(test)]
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_millis(300);

/// Said when another process held the licence cache for too long. A failed
/// check, never an ended trial.
pub const BUSY: &str =
    "Another Voicetypr window or command is checking your license. Try again in a moment.";

type Stamp = Option<(std::time::SystemTime, u64)>;

/// What the file looked like when this app last held it.
#[derive(Default)]
struct Seen(std::sync::Mutex<Option<Stamp>>);

fn stamp(path: &std::path::Path) -> Stamp {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

fn remember<R: tauri::Runtime>(app: &tauri::AppHandle<R>, path: &std::path::Path) {
    app.manage(Seen::default());
    *app.state::<Seen>()
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(stamp(path));
}

/// Whether another process changed the file since this app last held it.
/// False until this app has held it once.
pub fn changed_elsewhere<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> bool {
    let (Some(seen), Ok(path)) = (
        app.try_state::<Seen>(),
        tauri_plugin_store::resolve_store_path(app, STORE),
    ) else {
        return false;
    };
    let seen = *seen
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    seen.is_some_and(|seen| seen != stamp(&path))
}

impl<R: tauri::Runtime> LicenseCache<R> {
    pub async fn open(app: &tauri::AppHandle<R>) -> Result<Self, String> {
        let path = tauri_plugin_store::resolve_store_path(app, STORE).map_err(|e| e.to_string())?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path.with_file_name("cache.lock"))
            .map_err(|e| e.to_string())?;
        let started = std::time::Instant::now();
        loop {
            match lock.try_lock() {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) if started.elapsed() < LOCK_WAIT => {
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
                Err(std::fs::TryLockError::WouldBlock) => {
                    log::warn!("Licence cache: another process held it too long");
                    return Err(BUSY.to_string());
                }
                Err(std::fs::TryLockError::Error(error)) => return Err(error.to_string()),
            }
        }
        if let Some(stale) = app.get_store(STORE) {
            stale.close_resource();
        }
        let store = app.store(STORE).map_err(|e| e.to_string())?;
        remember(app, &path);
        Ok(Self {
            app: app.clone(),
            store,
            path,
            _lock: lock,
        })
    }

    pub fn get(&self, key: &str) -> Result<Option<Value>, String> {
        let store = &self.store;
        if let Some(v) = store.get(key) {
            // Try to interpret as envelope first
            if let Ok(env) = serde_json::from_value::<CacheEnvelope>(v.clone()) {
                if let Some(ttl) = env.__meta.ttl {
                    if let Some(cached_at) = env.__meta.cached_at {
                        let age = Utc::now().signed_duration_since(cached_at).num_seconds();
                        if age >= ttl as i64 {
                            // Expired – delete and return None
                            store.delete(key);
                            let _ = store.save();
                            return Ok(None);
                        }
                    }
                }
                return Ok(Some(env.data));
            }
            // Fallback: legacy raw value
            return Ok(Some(v));
        }
        Ok(None)
    }

    pub fn set(
        &self,
        key: &str,
        value: Value,
        options: Option<SetItemOptions>,
    ) -> Result<(), String> {
        let opts = options.unwrap_or_default();
        let env = CacheEnvelope {
            __meta: Meta {
                cached_at: Some(Utc::now()),
                ttl: opts.ttl,
            },
            data: value,
        };
        let store = &self.store;
        store.set(key, serde_json::to_value(env).unwrap_or(Value::Null));
        store.save().map_err(|e| e.to_string())
    }

    /// Replaces an entry's data, keeping when it was cached and its TTL.
    pub fn replace_data(&self, key: &str, value: Value) -> Result<(), String> {
        let store = &self.store;
        let replaced = match store
            .get(key)
            .and_then(|v| serde_json::from_value::<CacheEnvelope>(v).ok())
        {
            Some(env) => serde_json::to_value(CacheEnvelope {
                __meta: env.__meta,
                data: value,
            })
            .unwrap_or(Value::Null),
            None => value,
        };
        store.set(key, replaced);
        store.save().map_err(|e| e.to_string())
    }

    pub fn remove(&self, key: &str) -> Result<(), String> {
        let store = &self.store;
        store.delete(key);
        store.save().map_err(|e| e.to_string())
    }
}

impl<R: tauri::Runtime> Drop for LicenseCache<R> {
    fn drop(&mut self) {
        self.store.close_resource();
        remember(&self.app, &self.path);
    }
}

#[cfg(test)]
mod tests {
    //! Two mock apps on one data folder stand in for the app and a CLI run:
    //! each has its own stores, as two processes do.
    use super::*;
    use serde_json::json;

    type App = tauri::App<tauri::test::MockRuntime>;

    fn process(dir: &std::path::Path) -> App {
        let mut context = tauri::test::mock_context(tauri::test::noop_assets());
        context.config_mut().identifier = dir.to_str().unwrap().into();
        tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .build(context)
            .unwrap()
    }

    fn open(app: &App) -> LicenseCache<tauri::test::MockRuntime> {
        tauri::async_runtime::block_on(LicenseCache::open(app.handle())).unwrap()
    }

    fn on_disk(dir: &std::path::Path) -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(dir.join(STORE)).unwrap()).unwrap()
    }

    #[test]
    fn a_write_after_the_other_process_wrote_keeps_what_it_wrote() {
        let dir = tempfile::tempdir().unwrap();
        let (gui, cli) = (process(dir.path()), process(dir.path()));
        open(&gui)
            .set("last_license_validation", json!("gui"), None)
            .unwrap();
        open(&cli)
            .set("license_validation_failures", json!(1), None)
            .unwrap();
        // The app writes again; before, its copy from its first write dropped the CLI's key.
        open(&gui)
            .set("trial_expires_at", json!("t"), None)
            .unwrap();

        let file = on_disk(dir.path());
        assert_eq!(file["last_license_validation"]["data"], json!("gui"));
        assert_eq!(file["license_validation_failures"]["data"], json!(1));
        assert_eq!(file["trial_expires_at"]["data"], json!("t"));
    }

    #[test]
    fn a_removal_by_the_other_process_is_seen_and_not_undone() {
        let dir = tempfile::tempdir().unwrap();
        let (gui, cli) = (process(dir.path()), process(dir.path()));
        open(&gui)
            .set("license_status", json!({"status": "licensed"}), None)
            .unwrap();
        open(&cli).remove("license_status").unwrap();

        let gui_cache = open(&gui);
        assert_eq!(gui_cache.get("license_status").unwrap(), None);
        gui_cache
            .set("last_license_validation", json!("gui"), None)
            .unwrap();
        drop(gui_cache);
        assert!(on_disk(dir.path()).get("license_status").is_none());
    }

    #[test]
    fn a_transaction_waits_for_the_other_process_and_then_sees_its_writes() {
        let dir = tempfile::tempdir().unwrap();
        let (gui, cli) = (process(dir.path()), process(dir.path()));
        let held = open(&gui);
        let cli_handle = cli.handle().clone();
        let (done, waiting) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let cache = tauri::async_runtime::block_on(LicenseCache::open(&cli_handle)).unwrap();
            done.send(cache.get("license_status").unwrap()).unwrap();
        });
        assert!(waiting
            .recv_timeout(std::time::Duration::from_millis(100))
            .is_err());

        held.set("license_status", json!({"status": "trial"}), None)
            .unwrap();
        drop(held);

        let seen = waiting
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert_eq!(seen, Some(json!({"status": "trial"})));
    }

    #[test]
    fn a_process_that_holds_the_file_too_long_makes_the_other_fail_as_busy() {
        let dir = tempfile::tempdir().unwrap();
        let (gui, cli) = (process(dir.path()), process(dir.path()));
        let _held = open(&gui);

        let refusal = tauri::async_runtime::block_on(LicenseCache::open(cli.handle())).err();

        assert_eq!(refusal.as_deref(), Some(BUSY));
    }

    #[test]
    fn no_copy_stays_open_after_a_transaction_for_a_later_save_to_write_back() {
        let dir = tempfile::tempdir().unwrap();
        let gui = process(dir.path());
        open(&gui)
            .set("license_status", json!({"status": "licensed"}), None)
            .unwrap();

        assert!(gui.get_store(STORE).is_none());
    }

    #[test]
    fn the_app_notices_only_changes_another_process_made() {
        let dir = tempfile::tempdir().unwrap();
        let (gui, cli) = (process(dir.path()), process(dir.path()));
        assert!(!changed_elsewhere(gui.handle()));
        open(&gui)
            .set("license_status", json!({"status": "trial"}), None)
            .unwrap();
        assert!(!changed_elsewhere(gui.handle()));

        open(&cli)
            .set("license_status", json!({"status": "licensed"}), None)
            .unwrap();
        assert!(changed_elsewhere(gui.handle()));

        assert_eq!(
            open(&gui).get("license_status").unwrap(),
            Some(json!({"status": "licensed"}))
        );
        assert!(!changed_elsewhere(gui.handle()));
    }
}
