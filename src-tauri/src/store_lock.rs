//! A store file shared by the app and every CLI run is changed by one process
//! at a time: a change holds an exclusive lock on a sibling `<file>.lock` (the
//! store file itself is replaced by an atomic rename, so it can't carry the
//! lock), reads the file fresh and writes it back atomically.

use std::path::Path;
use std::time::{Duration, Instant};

/// Held while one process changes a store file; dropping it releases the lock.
pub struct FileLock {
    _file: std::fs::File,
}

/// How often a waiting process tries the lock again.
const RETRY_EVERY: Duration = Duration::from_millis(25);

fn open(store: &Path) -> Result<std::fs::File, String> {
    if let Some(dir) = store.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let mut name = store.file_name().unwrap_or_default().to_os_string();
    name.push(".lock");
    std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(store.with_file_name(name))
        .map_err(|e| e.to_string())
}

/// `Ok(true)` once locked, `Ok(false)` while another holder has it.
fn try_lock(file: &std::fs::File) -> Result<bool, String> {
    match file.try_lock() {
        Ok(()) => Ok(true),
        Err(std::fs::TryLockError::WouldBlock) => Ok(false),
        Err(std::fs::TryLockError::Error(error)) => Err(error.to_string()),
    }
}

/// Waits up to `wait` for the lock on `store`, without blocking the async
/// runtime. `busy` is the error when another process holds it longer.
pub async fn acquire(store: &Path, wait: Duration, busy: &str) -> Result<FileLock, String> {
    let file = open(store)?;
    let started = Instant::now();
    while !try_lock(&file)? {
        if started.elapsed() >= wait {
            return Err(busy.to_string());
        }
        tokio::time::sleep(RETRY_EVERY).await;
    }
    Ok(FileLock { _file: file })
}

/// [`acquire`] for synchronous callers; only for changes that hold the lock
/// for a moment (no network inside).
pub fn acquire_blocking(store: &Path, wait: Duration, busy: &str) -> Result<FileLock, String> {
    let file = open(store)?;
    let started = Instant::now();
    while !try_lock(&file)? {
        if started.elapsed() >= wait {
            return Err(busy.to_string());
        }
        std::thread::sleep(RETRY_EVERY);
    }
    Ok(FileLock { _file: file })
}
