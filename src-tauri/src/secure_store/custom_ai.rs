//! Keep the credential and its endpoint binding in one atomic secure-store image.
use super::crypto::encrypt_value;
use super::operations::decrypt_raw_entry;
use super::store::{read_store, store_path, LOCK_WAIT};
use super::BUSY;
use tauri::{AppHandle, Runtime};

pub(crate) const KEY: &str = "ai_api_key_custom";
pub(crate) const BINDING: &str = "custom_ai_binding";
const FAILED: &str = "Could not save custom provider configuration";

pub(crate) fn read<R: Runtime>(app: &AppHandle<R>) -> Result<(Option<String>, Option<String>), ()> {
    let path = store_path(app).map_err(|_| ())?;
    let entries = read_store(&path).map_err(|_| ())?.unwrap_or_default();
    Ok((
        decrypt_raw_entry(entries.get(KEY)).map_err(|_| ())?,
        decrypt_raw_entry(entries.get(BINDING)).map_err(|_| ())?,
    ))
}

/// Hold the existing interprocess lock through settings publication and rollback.
/// Readers do not wait. A crash between renames leaves unmatched generations,
/// which cannot authorize a request, even when rotating a key on the same URL.
pub(crate) fn commit<R: Runtime>(
    app: &AppHandle<R>,
    key: Option<&str>,
    binding: &str,
    publish: impl FnOnce() -> Result<(), ()>,
) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    super::windows_identity::ensure_persisted(KEY).map_err(|_| FAILED)?;
    let path = store_path(app).map_err(|_| FAILED)?;
    let _lock = crate::store_lock::acquire_blocking(&path, LOCK_WAIT, BUSY).map_err(|_| FAILED)?;
    let previous = read_store(&path).map_err(|_| FAILED)?;
    let mut next = previous.clone().unwrap_or_default();
    if let Some(key) = key {
        next.insert(KEY.into(), encrypt_value(key).map_err(|_| FAILED)?.into());
    } else {
        next.remove(KEY);
    }
    next.insert(
        BINDING.into(),
        encrypt_value(binding).map_err(|_| FAILED)?.into(),
    );
    let write = |entries| {
        let bytes = serde_json::to_vec_pretty(entries).map_err(|_| FAILED)?;
        tauri_plugin_store::write_atomic(&path, &bytes).map_err(|_| FAILED)
    };
    write(&next)?;
    if publish().is_err() {
        let restored = match &previous {
            Some(entries) => write(entries),
            None => std::fs::remove_file(&path).map_err(|_| FAILED),
        };
        restored.map_err(|_| "Could not restore custom credentials. Save the provider again.")?;
        return Err(FAILED.into());
    }
    Ok(())
}
