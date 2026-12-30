use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Runtime};
use tauri_plugin_store::resolve_store_path;

/// Store file (relative to the app data directory) managed via tauri-plugin-store.
pub(crate) const SECURE_STORE_FILE: &str = "secure.dat";

/// How long a change waits for another process's; each holds the lock only
/// to read, change and write the file.
#[cfg(not(test))]
pub(super) const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
#[cfg(test)]
pub(super) const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(2);
pub(crate) const BUSY: &str = "Secure storage is in use by another Voicetypr process. Try again.";

pub(super) fn store_path<R: Runtime>(app: &AppHandle<R>) -> Result<PathBuf, String> {
    resolve_store_path(app, SECURE_STORE_FILE)
        .map_err(|e| format!("Secure store is unavailable: {}", e))
}

/// Atomically writes `bytes` to `path` via a sibling temp file created with
/// owner-only (`0o600`) permissions on Unix, synced and renamed over `path`.
///
/// Unlike `tauri_plugin_store::write_atomic`, this NEVER copies looser existing
/// permissions (such as `0o644`) onto the replacement file and guarantees that
/// `secure.dat` is never briefly world-readable on Unix.
pub(super) fn write_atomic_secure(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static SAVES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    let path = resolve_links(path)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);

    let mut attempt = 0;
    let (temp_path, mut file) = loop {
        let mut temp_name = std::ffi::OsString::from(".");
        temp_name.push(path.file_name().unwrap_or_default());
        temp_name.push(format!(
            ".{}.{}.tmp",
            std::process::id(),
            SAVES.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let temp_path = path.with_file_name(temp_name);
        match options.open(&temp_path) {
            Ok(file) => break (temp_path, file),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && attempt < 10_000 => {
                attempt += 1;
            }
            Err(error) => return Err(error),
        }
    };

    let written = (|| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(bytes)?;
        file.sync_all()
    })();
    drop(file);
    if let Err(error) = written.and_then(|()| replace_atomic(&temp_path, &path)) {
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }

    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        let _ = fs::File::open(parent).and_then(|dir| dir.sync_all());
    }
    Ok(())
}

/// Tightens an existing `secure.dat` file to `0o600` on Unix if its permissions
/// expose group/other bits. No-op on non-Unix platforms or if the file is absent.
pub(super) fn tighten_permissions_0600(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::metadata(path) {
            if meta.permissions().mode() & 0o777 != 0o600 {
                if let Err(error) = fs::set_permissions(path, fs::Permissions::from_mode(0o600)) {
                    log::warn!("Could not tighten secure store file permissions: {}", error);
                }
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn resolve_links(path: &Path) -> std::io::Result<PathBuf> {
    let mut path = path.to_path_buf();
    for _ in 0..40 {
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                let target = fs::read_link(&path)?;
                path = match path.parent() {
                    Some(parent) => parent.join(target),
                    None => target,
                };
            }
            _ => return Ok(path),
        }
    }
    Err(std::io::Error::other("too many levels of symbolic links"))
}

fn replace_atomic(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    for attempt in 1..=5u64 {
        match fs::rename(from, to) {
            // ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION
            Err(error) if matches!(error.raw_os_error(), Some(5 | 32)) => {
                std::thread::sleep(std::time::Duration::from_millis(20 * attempt));
            }
            result => return result,
        }
    }
    fs::rename(from, to)
}

/// One change to `secure.dat`, shared by the app and every CLI run: with the
/// file locked across processes, read it as it is now, change it and write it
/// back atomically. No process keeps a copy (the file is never a plugin store),
/// so a later save, the plugin's save on exit included, can't put back a key
/// another process removed or drop one it added. A file that can't be read is
/// left as it is and the change fails.
///
/// On an async worker the wait and the file work run as blocking work, so the
/// runtime moves its other tasks elsewhere meanwhile.
pub(super) fn change<R: Runtime, T>(
    app: &AppHandle<R>,
    apply: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>) -> Result<T, String>,
) -> Result<T, String> {
    change_within(app, LOCK_WAIT, apply).map_err(|(_, error)| error)
}

/// [`change`] that waits up to `wait`, telling a damaged file from other
/// failures.
pub(super) fn change_within<R: Runtime, T>(
    app: &AppHandle<R>,
    wait: std::time::Duration,
    apply: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>) -> Result<T, String>,
) -> Result<T, (Option<ReadFailure>, String)> {
    let path = store_path(app).map_err(|error| (None, error))?;
    off_the_runtime(|| {
        let _lock = crate::store_lock::acquire_blocking(&path, wait, BUSY)
            .map_err(|error| (None, error))?;
        let mut entries = read_store(&path)
            .map_err(|(failure, error)| (Some(failure), error))?
            .unwrap_or_default();
        let applied = apply(&mut entries).map_err(|error| (None, error))?;
        let bytes = serde_json::to_vec_pretty(&entries).map_err(|_| {
            (
                None,
                "Failed to save store: the entries could not be written".to_string(),
            )
        })?;
        write_atomic_secure(&path, &bytes)
            .map_err(|e| (None, format!("Failed to save store: {}", e)))?;
        Ok(applied)
    })
}

pub(crate) fn off_the_runtime<T>(work: impl FnOnce() -> T) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(work)
        }
        _ => work(),
    }
}

/// Reads the store file. A missing file is a fresh installation (`Ok(None)`);
/// anything present but unreadable is a distinct error.
#[cfg(any(test, target_os = "windows"))]
pub(super) fn read_store_file(
    path: &Path,
) -> Result<Option<serde_json::Map<String, serde_json::Value>>, String> {
    read_store(path).map_err(|(_, error)| error)
}

/// Why a saved value couldn't be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReadFailure {
    /// The file couldn't be read just now; a later read may succeed.
    Unavailable,
    /// The file or the entry is damaged, and stays so until it is replaced.
    Damaged,
}

pub(super) type StoreMap = serde_json::Map<String, serde_json::Value>;

pub(super) fn read_store(path: &Path) -> Result<Option<StoreMap>, (ReadFailure, String)> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err((
                ReadFailure::Unavailable,
                format!("Secure store file could not be read: {}", e),
            ))
        }
    };
    serde_json::from_slice(&bytes).map(Some).map_err(|e| {
        // serde_json errors can embed the unexpected payload for scalar
        // values — log only the classification/position and return a
        // payload-free message.
        log::warn!(
            "Secure store file parse failed: {:?} at line {} column {}",
            e.classify(),
            e.line(),
            e.column()
        );
        (
            ReadFailure::Damaged,
            "Secure store file could not be read (it may be corrupted)".to_string(),
        )
    })
}
