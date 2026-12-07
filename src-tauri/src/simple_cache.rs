use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use tauri::Manager;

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
/// now; every change is written straight back with an atomic replace. The file
/// is not a plugin store: nothing keeps a copy in memory that an autosave or
/// the plugin's save on exit could write over another process's changes.
pub struct LicenseCache<R: tauri::Runtime> {
    app: tauri::AppHandle<R>,
    path: std::path::PathBuf,
    entries: std::sync::Mutex<Map<String, Value>>,
    /// The file's revision as this handle last read or wrote it.
    on_disk: std::sync::atomic::AtomicU64,
    _lock: std::fs::File,
}

/// Changes this app made that the file doesn't hold (its write failed), with
/// the file revision they were made on. The next transaction starts from them
/// while the file is still at that revision, so a status whose removal or
/// replacement couldn't be saved is never read back as a fresh cache hit;
/// once another process has written the file, the file is newer and wins.
#[derive(Default)]
struct Unsaved(std::sync::Mutex<Option<(u64, Map<String, Value>)>>);

fn unsaved<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> tauri::State<'_, Unsaved> {
    app.manage(Unsaved::default());
    app.state::<Unsaved>()
}

const STORE: &str = "cache";
/// Bumped by every write, so another process can tell the file changed.
const REVISION: &str = "cache_revision";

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

/// Said when the file is there but can't be read. Nothing is written over it.
pub const UNREADABLE: &str =
    "Voicetypr couldn't read its saved license details. Restart Voicetypr and try again.";

/// The file's entries; empty only when there is no file yet. A file that
/// can't be read is left alone, so its validation history isn't replaced.
/// One that reads but isn't a JSON map holds nothing usable: it is kept
/// beside the cache as `cache.unreadable` and the cache starts empty.
fn read_entries(path: &std::path::Path) -> Result<Map<String, Value>, String> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(_) => {
            log::warn!("Licence cache: the file could not be read");
            return Err(UNREADABLE.to_string());
        }
    };
    match serde_json::from_slice(&bytes) {
        Ok(entries) => Ok(entries),
        Err(_) => {
            log::warn!("Licence cache: the file is damaged; keeping a copy and starting empty");
            std::fs::rename(path, path.with_file_name("cache.unreadable"))
                .map_err(|_| UNREADABLE.to_string())?;
            Ok(Map::new())
        }
    }
}

/// A read for change detection only, without the lock: never moves the file.
fn read_entries_unlocked(path: &std::path::Path) -> Option<Map<String, Value>> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).ok(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(Map::new()),
        Err(_) => None,
    }
}

fn revision_of(entries: &Map<String, Value>) -> u64 {
    entries.get(REVISION).and_then(Value::as_u64).unwrap_or(0)
}

/// The revision this app last read or wrote.
#[derive(Default)]
struct Seen(std::sync::Mutex<Option<u64>>);

fn remember<R: tauri::Runtime>(app: &tauri::AppHandle<R>, revision: u64) {
    if let Some(seen) = app.try_state::<Seen>() {
        *seen
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(revision);
    }
}

/// Starts tracking which revision the app's licence state was set from. Until
/// a check sets it, any readable file counts as not yet followed, so a running
/// app whose first checks failed still picks up another process's result.
pub fn follow<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    app.manage(Seen::default());
}

/// Whether the file changed since the app last set its runtime licence state
/// from it ([`LicenseCache::acknowledge`]). Always false unless [`follow`] was
/// called (the CLI never follows).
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
    match read_entries_unlocked(&path) {
        Some(entries) => seen != Some(revision_of(&entries)),
        None => false,
    }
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
        let mut entries = read_entries(&path)?;
        let revision = revision_of(&entries);
        {
            // Kept until a write saves them or another process's write wins.
            let unsaved = unsaved(app);
            let mut pending = unsaved
                .0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match pending.as_ref() {
                Some((base, kept)) if *base == revision => {
                    entries = kept.clone();
                    entries.insert(REVISION.to_string(), Value::from(revision));
                }
                Some(_) => *pending = None,
                None => {}
            }
        }
        Ok(Self {
            app: app.clone(),
            path,
            entries: std::sync::Mutex::new(entries),
            on_disk: std::sync::atomic::AtomicU64::new(revision),
            _lock: lock,
        })
    }

    /// Records that the app now admits recordings by what the file holds, so
    /// the follower stops treating it as another process's change. Call once
    /// the runtime licence state has been set from this transaction; a
    /// transaction that fails before that leaves the change to the follower.
    pub fn acknowledge(&self) {
        remember(
            &self.app,
            self.on_disk.load(std::sync::atomic::Ordering::SeqCst),
        );
    }

    fn entries(&self) -> std::sync::MutexGuard<'_, Map<String, Value>> {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Writes `entries` as the whole file, one revision on. When the write
    /// fails the change still holds, for the rest of this transaction and
    /// (see [`Unsaved`]) the next ones, so a recheck whose cached status
    /// couldn't be removed still asks the server.
    fn write(&self, entries: &mut Map<String, Value>) -> Result<(), String> {
        use std::sync::atomic::Ordering;
        let on_disk = self.on_disk.load(Ordering::SeqCst);
        entries.insert(REVISION.to_string(), Value::from(on_disk + 1));
        let written = serde_json::to_vec_pretty(&*entries)
            .map_err(|e| e.to_string())
            .and_then(|bytes| {
                tauri_plugin_store::write_atomic(&self.path, &bytes).map_err(|e| e.to_string())
            });
        let unsaved = unsaved(&self.app);
        let mut pending = unsaved
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match written {
            Ok(()) => {
                self.on_disk.store(on_disk + 1, Ordering::SeqCst);
                *pending = None;
            }
            Err(_) => *pending = Some((on_disk, entries.clone())),
        }
        written
    }

    pub fn get(&self, key: &str) -> Result<Option<Value>, String> {
        let mut entries = self.entries();
        let Some(v) = entries.get(key).cloned() else {
            return Ok(None);
        };
        // Try to interpret as envelope first
        if let Ok(env) = serde_json::from_value::<CacheEnvelope>(v.clone()) {
            if let (Some(ttl), Some(cached_at)) = (env.__meta.ttl, env.__meta.cached_at) {
                let age = Utc::now().signed_duration_since(cached_at).num_seconds();
                if age >= ttl as i64 {
                    // Expired – delete and return None
                    entries.remove(key);
                    let _ = self.write(&mut entries);
                    return Ok(None);
                }
            }
            return Ok(Some(env.data));
        }
        // Fallback: legacy raw value
        Ok(Some(v))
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
        let mut entries = self.entries();
        entries.insert(
            key.to_string(),
            serde_json::to_value(env).unwrap_or(Value::Null),
        );
        self.write(&mut entries)
    }

    /// Replaces an entry's data, keeping when it was cached and its TTL.
    pub fn replace_data(&self, key: &str, value: Value) -> Result<(), String> {
        let mut entries = self.entries();
        let replaced = match entries
            .get(key)
            .cloned()
            .and_then(|v| serde_json::from_value::<CacheEnvelope>(v).ok())
        {
            Some(env) => serde_json::to_value(CacheEnvelope {
                __meta: env.__meta,
                data: value,
            })
            .unwrap_or(Value::Null),
            None => value,
        };
        entries.insert(key.to_string(), replaced);
        self.write(&mut entries)
    }

    pub fn remove(&self, key: &str) -> Result<(), String> {
        let mut entries = self.entries();
        entries.remove(key);
        self.write(&mut entries)
    }
}

#[cfg(test)]
mod tests {
    //! Two mock apps on one data folder stand in for the app and a CLI run:
    //! each has its own stores, as two processes do.
    use super::*;
    use serde_json::json;
    use tauri_plugin_store::StoreExt;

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
    fn no_plugin_store_holds_a_copy_that_an_autosave_or_exit_save_could_write_back() {
        let dir = tempfile::tempdir().unwrap();
        let gui = process(dir.path());
        open(&gui)
            .set("license_status", json!({"status": "licensed"}), None)
            .unwrap();

        assert!(gui.get_store(STORE).is_none());
    }

    #[test]
    fn the_app_follows_a_change_until_its_licence_state_is_set_from_it() {
        let dir = tempfile::tempdir().unwrap();
        let (gui, cli) = (process(dir.path()), process(dir.path()));
        assert!(!changed_elsewhere(gui.handle()));
        follow(gui.handle());
        // Nothing has set the app's licence state yet: there is something to follow.
        assert!(changed_elsewhere(gui.handle()));
        let cache = open(&gui);
        cache
            .set("license_status", json!({"status": "trial"}), None)
            .unwrap();
        cache.acknowledge();
        drop(cache);
        assert!(!changed_elsewhere(gui.handle()));

        open(&cli)
            .set("license_status", json!({"status": "licensed"}), None)
            .unwrap();
        assert!(changed_elsewhere(gui.handle()));

        // A transaction that reads the change but fails before setting the
        // app's licence state (a rejected activation) leaves it to follow.
        assert_eq!(
            open(&gui).get("license_status").unwrap(),
            Some(json!({"status": "licensed"}))
        );
        assert!(changed_elsewhere(gui.handle()));

        open(&gui).acknowledge();
        assert!(!changed_elsewhere(gui.handle()));
    }

    #[test]
    fn a_damaged_file_is_kept_aside_and_the_cache_starts_empty() {
        let dir = tempfile::tempdir().unwrap();
        let gui = process(dir.path());
        std::fs::write(dir.path().join(STORE), b"{ not json").unwrap();

        let cache = open(&gui);

        assert_eq!(cache.get("last_license_validation").unwrap(), None);
        assert_eq!(
            std::fs::read(dir.path().join("cache.unreadable")).unwrap(),
            b"{ not json"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_cannot_be_read_fails_the_check_and_is_never_written_over() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let gui = process(dir.path());
        open(&gui)
            .set("last_license_validation", json!("kept"), None)
            .unwrap();
        let file = dir.path().join(STORE);
        let before = std::fs::read(&file).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();

        let refusal = tauri::async_runtime::block_on(LicenseCache::open(gui.handle())).err();

        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(refusal.as_deref(), Some(UNREADABLE));
        assert_eq!(std::fs::read(&file).unwrap(), before);
        assert!(!changed_elsewhere(gui.handle()));
    }

    #[cfg(unix)]
    #[test]
    fn a_removal_that_cannot_be_written_still_holds_for_the_rest_of_the_transaction() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let gui = process(dir.path());
        open(&gui)
            .set("license_status", json!({"status": "licensed"}), None)
            .unwrap();
        let cache = open(&gui);
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o500)).unwrap();

        let removed = cache.remove("license_status");
        let after = cache.get("license_status").unwrap();

        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(removed.is_err());
        assert_eq!(after, None);
    }

    #[cfg(unix)]
    #[test]
    fn a_removal_that_cannot_be_written_holds_in_the_next_transaction_until_another_process_writes()
    {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (gui, cli) = (process(dir.path()), process(dir.path()));
        open(&gui)
            .set("license_status", json!({"status": "licensed"}), None)
            .unwrap();
        let cache = open(&gui);
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
        assert!(cache.remove("license_status").is_err());
        drop(cache);

        let next = open(&gui).get("license_status").unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(next, None);

        // Once writes work, the kept change reaches the file with the next write.
        open(&gui)
            .set("license_validation_failures", json!(1), None)
            .unwrap();
        assert!(on_disk(dir.path()).get("license_status").is_none());

        // A write by another process is newer than anything this app couldn't save.
        let cache = open(&gui);
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
        assert!(cache.remove("license_validation_failures").is_err());
        drop(cache);
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        open(&cli)
            .set("license_status", json!({"status": "trial"}), None)
            .unwrap();
        let gui_cache = open(&gui);
        assert_eq!(
            gui_cache.get("license_status").unwrap(),
            Some(json!({"status": "trial"}))
        );
        assert_eq!(
            gui_cache.get("license_validation_failures").unwrap(),
            Some(json!(1))
        );
    }
}
