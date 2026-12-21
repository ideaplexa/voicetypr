use super::crypto::{decrypt_value, encrypt_value};
use super::store::{
    change, change_within, read_store, store_path, ReadFailure, LOCK_WAIT, SECURE_STORE_FILE,
};
#[cfg(target_os = "windows")]
use super::windows_identity;
use tauri::{AppHandle, Runtime};
use tauri_plugin_store::resolve_store_path;

/// Check if migration from keychain is needed (for future use)
#[allow(dead_code)]
pub fn check_migration_needed<R: Runtime>(app: &AppHandle<R>) -> bool {
    // Read-only existence check: never call `app.store()` here — building a
    // store registers it (and the plugin saves registered stores on exit).
    let store_exists = resolve_store_path(app, SECURE_STORE_FILE)
        .map(|path| path.exists())
        .unwrap_or(false);

    // For now, we don't migrate automatically
    // This is here for future use if needed
    if !store_exists {
        log::debug!("No secure store found, fresh installation");
    }

    false
}

/// Set an encrypted value in the store
pub fn secure_set<R: Runtime>(app: &AppHandle<R>, key: &str, value: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    windows_identity::ensure_persisted(key)?;
    let encrypted = encrypt_value(value)?;
    change(app, |entries| {
        entries.insert(key.to_string(), serde_json::Value::String(encrypted));
        Ok(())
    })
}

/// Replaces `key`'s value with `next(current)` in one change, so no other
/// process's change lands between reading it and writing it. `None` from
/// `next` removes the key. A current value that can't be read fails the
/// change and leaves the file as it is. Returns what was saved.
///
/// A damaged file or value is told apart from other failures, [`BUSY`]
/// included.
pub(crate) fn secure_update_checked<R: Runtime>(
    app: &AppHandle<R>,
    key: &str,
    next: impl FnOnce(Option<String>) -> Option<String>,
) -> Result<Option<String>, (Option<ReadFailure>, String)> {
    update_within(app, key, LOCK_WAIT, next)
}

/// [`secure_update_checked`] that fails as [`BUSY`] at once instead of waiting while
/// another process is changing the file, for work on the main thread.
pub(crate) fn secure_update_without_waiting<R: Runtime>(
    app: &AppHandle<R>,
    key: &str,
    next: impl FnOnce(Option<String>) -> Option<String>,
) -> Result<Option<String>, String> {
    update_within(app, key, std::time::Duration::ZERO, next).map_err(|(_, error)| error)
}

/// Sets `key` to `next` only while its saved value is still `expected`, in
/// one change, so a value another change saved meanwhile is kept. `None` is
/// no value; `next` of `None` removes the key. Returns whether it was set.
pub(crate) fn secure_compare_and_set<R: Runtime>(
    app: &AppHandle<R>,
    key: &str,
    expected: Option<&str>,
    next: Option<&str>,
) -> Result<bool, String> {
    let mut set = false;
    secure_update_checked(app, key, |current| {
        if current.as_deref() == expected {
            set = true;
            next.map(str::to_string)
        } else {
            current
        }
    })
    .map_err(|(_, error)| error)?;
    Ok(set)
}

fn update_within<R: Runtime>(
    app: &AppHandle<R>,
    key: &str,
    wait: std::time::Duration,
    next: impl FnOnce(Option<String>) -> Option<String>,
) -> Result<Option<String>, (Option<ReadFailure>, String)> {
    #[cfg(target_os = "windows")]
    windows_identity::ensure_persisted(key).map_err(|error| (None, error))?;
    let mut damaged = false;
    let updated = change_within(app, wait, |entries| {
        let current = decrypt_raw_entry(entries.get(key)).inspect_err(|_| damaged = true)?;
        let saved = next(current);
        match &saved {
            Some(value) => {
                entries.insert(
                    key.to_string(),
                    serde_json::Value::String(encrypt_value(value)?),
                );
            }
            None => {
                entries.remove(key);
            }
        }
        Ok(saved)
    });
    updated.map_err(|(failure, error)| (failure.or(damaged.then_some(ReadFailure::Damaged)), error))
}

/// Decrypt a raw stored entry. Read failures never mutate anything: the saved
/// record stays exactly as-is for recovery (re-entering the value, activation,
/// or an explicit reset).
pub(super) fn decrypt_raw_entry(raw: Option<&serde_json::Value>) -> Result<Option<String>, String> {
    let encrypted = match raw {
        None => return Ok(None),
        Some(value) => value.as_str().ok_or_else(|| {
            log::error!(
                "A saved secret has an unexpected format (expected encrypted text). The saved entry was preserved."
            );
            "A saved secret has an unexpected format; the saved entry was preserved".to_string()
        })?,
    };
    decrypt_value(encrypted).map(Some).map_err(|e| {
        log::error!(
            "A saved secret could not be decrypted: {}. The saved entry was preserved.",
            e
        );
        format!(
            "A saved secret could not be decrypted ({}); the saved entry was preserved",
            e
        )
    })
}

/// Get and decrypt a value from the store.
///
/// Strictly read-only: it never registers a store, creates the file, or
/// mutates the shared cache. Read failures are distinct from a missing entry —
/// an undecryptable value, an entry with an unexpected type, or an unreadable
/// store file return an error while the saved record stays untouched on disk.
///
/// Every read is of the file as it is now, so a key another process saved or
/// removed is seen at once. Writes replace the file atomically, so a read sees
/// it before or after a change, never part of one.
pub fn secure_get<R: Runtime>(app: &AppHandle<R>, key: &str) -> Result<Option<String>, String> {
    read_entry(app, key).map_err(|(_, error)| error)
}

/// [`secure_get`] that tells a file that couldn't be read just now from a
/// damaged one.
pub(crate) fn secure_read<R: Runtime>(
    app: &AppHandle<R>,
    key: &str,
) -> Result<Option<String>, ReadFailure> {
    read_entry(app, key).map_err(|(failure, _)| failure)
}

fn read_entry<R: Runtime>(
    app: &AppHandle<R>,
    key: &str,
) -> Result<Option<String>, (ReadFailure, String)> {
    let path = store_path(app).map_err(|error| (ReadFailure::Unavailable, error))?;
    match read_store(&path)? {
        // No file yet: fresh installation, nothing stored.
        None => Ok(None),
        Some(disk) => {
            decrypt_raw_entry(disk.get(key)).map_err(|error| (ReadFailure::Damaged, error))
        }
    }
}

/// Delete a value from the secure store
pub fn secure_delete<R: Runtime>(app: &AppHandle<R>, key: &str) -> Result<(), String> {
    change(app, |entries| {
        entries.remove(key);
        Ok(())
    })
}

/// Check if a key exists in the secure store AND is readable (decryptable).
///
/// Like `secure_get`, store-level failures (unreadable file) are errors, not a
/// silent `false`; reads never mutate stored data.
pub fn secure_has<R: Runtime>(app: &AppHandle<R>, key: &str) -> Result<bool, String> {
    secure_get(app, key).map(|value| value.is_some())
}
