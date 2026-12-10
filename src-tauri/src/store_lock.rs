//! A store file shared by the app and every CLI run is changed by one process
//! at a time: a change holds an exclusive lock on a sibling `<file>.lock` (the
//! store file itself is replaced by an atomic rename, so it can't carry the
//! lock), reads the file fresh and writes it back atomically.

use std::path::Path;
use std::time::{Duration, Instant};

/// Held while one process changes a store file; dropping it releases the lock.
pub struct FileLock {
    file: std::fs::File,
}

impl Drop for FileLock {
    /// Unlocks before the file closes. The lock belongs to the open file, not
    /// to this handle, and a process forked meanwhile holds a copy of every
    /// handle until it execs (`command_group` spawns agent CLIs that way), so
    /// closing alone can leave the lock held after the change is done and a
    /// caller that doesn't wait is told the store is busy.
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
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
    let started = tokio::time::Instant::now();
    while !try_lock(&file)? {
        if started.elapsed() >= wait {
            return Err(busy.to_string());
        }
        tokio::time::sleep(RETRY_EVERY).await;
    }
    Ok(FileLock { file })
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
    Ok(FileLock { file })
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUSY: &str = "busy";

    #[test]
    fn a_finished_change_frees_the_lock_while_a_copy_of_its_handle_lives() {
        let dir = tempfile::TempDir::new().unwrap();
        let store = dir.path().join("secure.dat");
        let lock = acquire_blocking(&store, Duration::ZERO, BUSY).unwrap();
        assert_eq!(
            acquire_blocking(&store, Duration::ZERO, BUSY)
                .err()
                .as_deref(),
            Some(BUSY)
        );
        // The copy a process forked meanwhile holds until it execs.
        let forked_copy = lock.file.try_clone().unwrap();
        drop(lock);

        let next = acquire_blocking(&store, Duration::ZERO, BUSY);
        drop(forked_copy);
        assert!(next.is_ok(), "the next change was told the store is busy");
    }
}
