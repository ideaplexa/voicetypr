use super::crypto::{
    decrypt_legacy_value, decrypt_value_for_dir, encrypt_v2_with_key, encrypt_value_for_dir,
    V2_PREFIX,
};
use super::master_key;
use super::store::{
    change, change_within, off_the_runtime, read_store, store_path, tighten_permissions_0600,
    write_atomic_secure, ReadFailure, LOCK_WAIT, SECURE_STORE_FILE,
};
#[cfg(target_os = "windows")]
use super::windows_identity;
use super::zeroize::zeroize_slice;
use std::collections::HashMap;
use std::path::Path;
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

/// Initialize the v2 master key for `app` and run the non-destructive legacy
/// migration pass over `secure.dat` (tightening Unix permissions to `0600`).
pub fn initialize_secure_store<R: Runtime>(app: &AppHandle<R>) -> Result<usize, String> {
    let path = store_path(app)?;
    let _ = master_key::ensure_for_dir(path.parent())?;
    migrate_legacy_entries_to_v2(app)
}

/// Non-destructively migrates readable legacy entries in `secure.dat` to the
/// `v2:` envelope (with key-name AAD) under `store_lock`.
///
/// Plan 061 guarantee:
/// - Already-`v2:` entries are untouched.
/// - Unreadable/corrupted or non-string entries are preserved byte-for-byte.
/// - Malformed `secure.dat` files are left untouched and return an error.
/// - Existing `secure.dat` permissions are tightened to `0600` on Unix.
pub fn migrate_legacy_entries_to_v2<R: Runtime>(app: &AppHandle<R>) -> Result<usize, String> {
    let path = store_path(app)?;
    let Some(v2_key) = master_key::ensure_for_dir(path.parent())? else {
        log::warn!("Skipping secure store v2 migration: master key is unavailable");
        tighten_permissions_0600(&path);
        return Ok(0);
    };

    if !path.exists() {
        return Ok(0);
    }

    off_the_runtime(|| {
        let _lock = crate::store_lock::acquire_blocking(&path, LOCK_WAIT, super::store::BUSY)?;
        let Some(mut entries) = read_store(&path).map_err(|(_, error)| error)? else {
            return Ok(0);
        };

        let mut migrated = 0usize;
        for (key_name, value) in entries.iter_mut() {
            let Some(raw) = value.as_str() else {
                // Non-string entries are preserved untouched (Plan 061).
                continue;
            };
            if raw.starts_with(V2_PREFIX) {
                continue;
            }
            match decrypt_legacy_value(raw) {
                Ok(mut plaintext) => {
                    let re_encrypted = encrypt_v2_with_key(key_name, &plaintext, v2_key.as_bytes());
                    // SAFETY: `plaintext` is immediately dropped after scrubbing its bytes.
                    unsafe {
                        zeroize_slice(plaintext.as_bytes_mut());
                    }
                    drop(plaintext);
                    match re_encrypted {
                        Ok(v2_cipher) => {
                            *value = serde_json::Value::String(v2_cipher);
                            migrated += 1;
                        }
                        Err(error) => {
                            log::warn!(
                                "Skipping v2 re-encryption of a secure store entry: {}; saved entry was preserved",
                                error
                            );
                        }
                    }
                }
                Err(_) => {
                    // Never delete, modify, or log the key/value of an unreadable entry.
                    log::warn!(
                        "Preserving unreadable legacy secure store entry untouched during v2 migration"
                    );
                }
            }
        }

        if migrated > 0 {
            let bytes = serde_json::to_vec_pretty(&entries).map_err(|_| {
                "Failed to save migrated secure store: entries could not be serialized".to_string()
            })?;
            write_atomic_secure(&path, &bytes)
                .map_err(|e| format!("Failed to save migrated secure store: {}", e))?;
            log::info!(
                "Migrated {} secure store entries to v2 encryption",
                migrated
            );
        } else {
            tighten_permissions_0600(&path);
        }

        Ok(migrated)
    })
}

/// Set an encrypted value in the store
pub fn secure_set<R: Runtime>(app: &AppHandle<R>, key: &str, value: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    windows_identity::ensure_persisted(key)?;
    let path = store_path(app)?;
    let encrypted = encrypt_value_for_dir(path.parent(), key, value)?;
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
    let path = store_path(app).map_err(|error| (None, error))?;
    let dir = path.parent().map(Path::to_path_buf);
    let mut decrypt_failure: Option<ReadFailure> = None;
    let updated = change_within(app, wait, |entries| {
        let current = match decrypt_raw_entry_checked(dir.as_deref(), key, entries.get(key)) {
            Ok(value) => value,
            Err((failure, error)) => {
                decrypt_failure = Some(failure);
                return Err(error);
            }
        };
        let saved = next(current);
        match &saved {
            Some(value) => {
                entries.insert(
                    key.to_string(),
                    serde_json::Value::String(encrypt_value_for_dir(dir.as_deref(), key, value)?),
                );
            }
            None => {
                entries.remove(key);
            }
        }
        Ok(saved)
    });
    updated.map_err(|(failure, error)| (failure.or(decrypt_failure), error))
}

/// Decrypt a raw stored entry for `key_name`, classifying transient master-key
/// unavailability (`ReadFailure::Unavailable`) separately from damaged entry
/// data (`ReadFailure::Damaged`). Read failures never mutate anything: the
/// saved record stays exactly as-is for recovery.
pub(super) fn decrypt_raw_entry_checked(
    dir: Option<&Path>,
    key_name: &str,
    raw: Option<&serde_json::Value>,
) -> Result<Option<String>, (ReadFailure, String)> {
    let encrypted = match raw {
        None => return Ok(None),
        Some(value) => value.as_str().ok_or_else(|| {
            log::error!(
                "A saved secret has an unexpected format (expected encrypted text). The saved entry was preserved."
            );
            (
                ReadFailure::Damaged,
                "A saved secret has an unexpected format; the saved entry was preserved"
                    .to_string(),
            )
        })?,
    };
    decrypt_value_for_dir(dir, key_name, encrypted)
        .map(Some)
        .map_err(|(failure, e)| {
            log::error!(
                "A saved secret could not be decrypted: {}. The saved entry was preserved.",
                e
            );
            (
                failure,
                format!(
                    "A saved secret could not be decrypted ({}); the saved entry was preserved",
                    e
                ),
            )
        })
}

/// Decrypt a raw stored entry for `key_name`, returning only the error message.
pub(super) fn decrypt_raw_entry_for_dir(
    dir: Option<&Path>,
    key_name: &str,
    raw: Option<&serde_json::Value>,
) -> Result<Option<String>, String> {
    decrypt_raw_entry_checked(dir, key_name, raw).map_err(|(_, error)| error)
}

/// Convenience wrapper for tests that operate on an already-initialized key.
#[cfg(test)]
pub(super) fn decrypt_raw_entry(
    key_name: &str,
    raw: Option<&serde_json::Value>,
) -> Result<Option<String>, String> {
    decrypt_raw_entry_for_dir(None, key_name, raw)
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

/// Read and decrypt multiple keys from `secure.dat` in a single locked read and
/// JSON parse, avoiding repeated full-file I/O on startup/cache-warming paths.
///
/// Strictly read-only on `secure.dat`: unreadable or corrupted requested entries
/// return an error (preserving the saved file untouched) rather than silently
/// collapsing to `None`. Unreadable unrequested entries are ignored and
/// preserved untouched.
#[allow(dead_code)]
pub fn secure_get_many<R: Runtime>(
    app: &AppHandle<R>,
    keys: &[&str],
) -> Result<HashMap<String, Option<String>>, String> {
    if keys.is_empty() {
        return Ok(HashMap::new());
    }
    let path = store_path(app)?;
    let dir = path.parent().map(Path::to_path_buf);
    let disk = off_the_runtime(|| {
        let _lock = crate::store_lock::acquire_blocking(&path, LOCK_WAIT, super::store::BUSY)?;
        read_store(&path).map_err(|(_, error)| error)
    })?;

    let mut results = HashMap::with_capacity(keys.len());
    match disk {
        None => {
            for &key in keys {
                results.insert(key.to_string(), None);
            }
        }
        Some(entries) => {
            for &key in keys {
                let decrypted = decrypt_raw_entry_for_dir(dir.as_deref(), key, entries.get(key))?;
                results.insert(key.to_string(), decrypted);
            }
        }
    }
    Ok(results)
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
        Some(disk) => decrypt_raw_entry_checked(path.parent(), key, disk.get(key)),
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
