//! Settings select one immutable encrypted record. Never overwrite the active
//! generation until publication succeeds, even when cleanup itself cannot run.
use super::crypto::encrypt_value_for_dir;
use super::operations::decrypt_raw_entry_for_dir;
use super::store::{read_store, store_path, write_atomic_secure, StoreMap, LOCK_WAIT};
use super::BUSY;
use tauri::{AppHandle, Runtime};

pub(crate) const KEY: &str = "ai_api_key_custom";
pub(crate) const BINDING: &str = "custom_ai_binding";
pub(crate) const PREFIX: &str = "custom_ai_record_";
pub(crate) const GENERATION: &str = "ai_custom_generation";
const FAILED: &str = "Could not save custom provider configuration";

pub(crate) fn read<R: Runtime>(
    app: &AppHandle<R>,
    id: Option<&str>,
) -> Result<(Option<String>, Option<String>), ()> {
    let path = store_path(app).map_err(|_| ())?;
    let dir = path.parent();
    let entries = read_store(&path).map_err(|_| ())?.unwrap_or_default();
    if let Some(id) = id {
        let record_key = format!("{PREFIX}{id}");
        if let Some(record) =
            decrypt_raw_entry_for_dir(dir, &record_key, entries.get(&record_key)).map_err(|_| ())?
        {
            let (key, tag): (Option<String>, String) =
                serde_json::from_str(&record).map_err(|_| ())?;
            return Ok((key, Some(tag)));
        }
    }
    // Existing unbound users and the previous single-slot binding format.
    // The caller verifies the exact tag (including generation) before use.
    Ok((
        decrypt_raw_entry_for_dir(dir, KEY, entries.get(KEY)).map_err(|_| ())?,
        decrypt_raw_entry_for_dir(dir, BINDING, entries.get(BINDING)).map_err(|_| ())?,
    ))
}

fn write(path: &std::path::Path, entries: &StoreMap) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(entries).map_err(|_| FAILED)?;
    write_atomic_secure(path, &bytes).map_err(|_| FAILED.into())
}

pub(crate) fn commit<R: Runtime>(
    app: &AppHandle<R>,
    previous_id: Option<&str>,
    record: Option<(&str, Option<&str>, &str)>,
    publish: impl FnOnce() -> Result<(), ()>,
) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    super::windows_identity::ensure_persisted(KEY).map_err(|_| FAILED)?;
    let path = store_path(app).map_err(|_| FAILED)?;
    let dir = path.parent();
    let _lock = crate::store_lock::acquire_blocking(&path, LOCK_WAIT, BUSY).map_err(|_| FAILED)?;
    // Reject a writer whose in-process settings predate another process's save.
    let settings = tauri_plugin_store::resolve_store_path(app, "settings").map_err(|_| FAILED)?;
    let disk = read_store(&settings)
        .map_err(|_| FAILED)?
        .unwrap_or_default();
    if disk.get(GENERATION).and_then(|v| v.as_str()) != previous_id {
        return Err(FAILED.into());
    }
    let mut entries = read_store(&path).map_err(|_| FAILED)?.unwrap_or_default();
    let active = previous_id.map(|id| format!("{PREFIX}{id}"));

    let mut keep = None;
    if let Some((id, key, tag)) = record {
        entries.retain(|name, _| !name.starts_with(PREFIX) || Some(name) == active.as_ref());
        let name = format!("{PREFIX}{id}");
        let value = serde_json::to_string(&(key, tag)).map_err(|_| FAILED)?;
        entries.insert(
            name.clone(),
            encrypt_value_for_dir(dir, &name, &value)
                .map_err(|_| FAILED)?
                .into(),
        );
        write(&path, &entries)?;
        keep = Some(name);
    }
    // On failure the new slot is unreachable. The next save reclaims it;
    // recovery of the previous credential requires no rollback write.
    publish().map_err(|_| FAILED)?;
    let before = entries.len();
    entries.retain(|name, _| {
        name != KEY && name != BINDING && (!name.starts_with(PREFIX) || Some(name) == keep.as_ref())
    });
    if entries.len() != before && write(&path, &entries).is_err() {
        log::warn!("Superseded custom credentials could not be retired");
    }
    Ok(())
}
