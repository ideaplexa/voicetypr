use std::sync::atomic::{AtomicU64, Ordering};
use tauri::{AppHandle, Runtime};
use tauri_plugin_store::StoreExt;

use crate::commands::shortcuts::{ShortcutBinding, ShortcutSettings, SHORTCUT_BINDINGS_KEY};

use super::keys::{settle_recording_keys, RecordingKeys};
use super::verdict::Platform;

/// The recording keys as saved, read under the writer lock so a reader never
/// sees a half-written state. The engine rebuild plans its bindings from this.
pub fn read_recording_keys<R: Runtime>(app: &AppHandle<R>) -> Result<RecordingKeys, String> {
    let _write = RECORDING_KEYS_WRITE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    RecordingKeys::load(app)
}

/// Compatibility migration: disables the stale onboarding binding the engine
/// planned to disable once a combo hotkey is authoritative. Under the writer lock
/// it re-reads the list and disables only the row at `index`, and only while it
/// is still identical to `planned`; it does nothing if the combo stopped being
/// authoritative or the row changed in any way meanwhile. A failed save restores
/// the bindings exactly as they were. Returns whether it disabled the row.
pub fn disable_stale_onboarding_binding<R: Runtime>(
    app: &AppHandle<R>,
    index: usize,
    planned: &ShortcutBinding,
) -> Result<bool, String> {
    let _write = RECORDING_KEYS_WRITE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let keys = RecordingKeys::load(app)?;
    if !crate::trigger::mapping::combo_is_authoritative(&keys.hotkey) {
        return Ok(false);
    }
    if !keys
        .bindings
        .get(index)
        .is_some_and(|binding| binding == planned && binding.enabled)
    {
        return Ok(false);
    }
    let store = app.store("settings").map_err(|e| e.to_string())?;
    let original = store.get(SHORTCUT_BINDINGS_KEY);
    // Patch only this row's `enabled` in the stored list as it is: legacy rows
    // and unknown actions stay for their own migration and notice.
    let Some(patched) = original
        .clone()
        .and_then(|raw| crate::commands::shortcuts::disable_stored_binding(raw, index))
    else {
        return Ok(false);
    };
    store.set(SHORTCUT_BINDINGS_KEY, patched);
    if let Err(error) = store.save() {
        match original {
            Some(value) => store.set(SHORTCUT_BINDINGS_KEY, value),
            None => {
                store.delete(SHORTCUT_BINDINGS_KEY);
            }
        }
        return Err(error.to_string());
    }
    Ok(true)
}

/// Serialises every write of recording keys, so load, validation and staging
/// happen on one snapshot and two saves can't each pass alone and combine into a
/// state nobody checked. A std mutex: nothing runs or awaits inside but store reads
/// and writes.
static RECORDING_KEYS_WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Rolls the settings store back to what is on disk, under the recording-keys
/// writer lock. A rollback that ran outside the lock could land between another
/// write's validation and its staging, leaving that write's checks stale; every
/// reload of the settings store goes through here.
///
/// Recording keys are kept as they are in memory: only
/// [`write_recording_keys`] changes them, and the engine runs on what it left
/// there. The file can be ahead of that after a failed save another save had
/// already written, so reading them back would install nothing yet claim a
/// shortcut. Setting them again also schedules the save that repairs the file.
#[cfg(test)]
pub fn reload_settings_store<R: Runtime>(store: &tauri_plugin_store::Store<R>) {
    with_recording_keys_lock(|| {
        let held = RECORDING_STORE_KEYS.map(|key| (key, store.get(key)));
        let _ = store.reload();
        for (key, value) in held {
            match value {
                Some(value) => store.set(key, value),
                None => {
                    store.delete(key);
                }
            }
        }
    });
}

/// Runs `f` under the recording-keys writer lock.
pub(crate) fn with_recording_keys_lock<T>(f: impl FnOnce() -> T) -> T {
    let _write = RECORDING_KEYS_WRITE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    f()
}

/// The only way a recording key (hotkey, recording mode, push-to-talk switch and
/// key, recording bindings) reaches the settings store. Under one process-wide
/// lock it loads the saved keys, derives the next state from them with `next`,
/// validates collisions, asks the rule about every key that changes or will
/// record, stages the fields that differ, and saves the store, all inside the
/// lock, so a rollback can only land before its checks or after its commit. If
/// the save fails, the recording keys are restored exactly as they were before
/// staging, keys that were absent included. `save_settings` checks its keys up
/// front with `check_recording_keys_now` and writes them here only once its other
/// settings are saved, so a failed generic save never leaves them staged.
///
/// A binding whose id is stored exactly as it arrives is kept in its stored form
/// and is not asked about again, so a saved key keeps working.
///
/// The only other writers of these keys are compatibility migrations of keys the
/// user already had, which keep the same key and never ask the rule:
/// - `commands::shortcuts::load_shortcut_settings` rewrites legacy `double_tap`
///   bindings as `isolated_tap` and drops retired actions, under the same lock
///   and re-reading inside it;
/// - `disable_stale_onboarding_binding` (called by the engine rebuild) disables a
///   stale onboarding binding once a combo hotkey is authoritative, under the
///   same lock and touching only that row.
pub fn write_recording_keys<R: Runtime>(
    app: &AppHandle<R>,
    next: impl FnOnce(&RecordingKeys) -> Result<RecordingKeys, String>,
) -> Result<RecordingKeys, String> {
    write_recording_keys_with(app, next, |_| Ok(()), NOT_SAVED)
}

/// [`write_recording_keys`] that also stages the other settings `stage` sets,
/// in the same save: on any failure every key either changed is restored
/// exactly, and the save fails with `not_saved`.
pub fn write_recording_keys_with<R: Runtime>(
    app: &AppHandle<R>,
    next: impl FnOnce(&RecordingKeys) -> Result<RecordingKeys, String>,
    stage: impl FnOnce(&tauri_plugin_store::Store<R>) -> Result<(), String>,
    not_saved: &'static str,
) -> Result<RecordingKeys, String> {
    with_recording_keys_lock(|| {
        let store = app.store("settings").map_err(|e| e.to_string())?;
        let before = RECORDING_STORE_KEYS.map(|key| (key, store.get(key)));
        let entries_before: std::collections::HashMap<String, serde_json::Value> =
            store.entries().into_iter().collect();
        let staged = stage(&store);
        let mut others: Vec<(String, Option<serde_json::Value>)> = store
            .entries()
            .into_iter()
            .filter(|(key, value)| entries_before.get(key) != Some(value))
            .map(|(key, _)| {
                let previous = entries_before.get(&key).cloned();
                (key, previous)
            })
            .collect();
        others.extend(
            entries_before
                .iter()
                .filter(|(key, _)| !store.has(key.as_str()))
                .map(|(key, value)| (key.clone(), Some(value.clone()))),
        );
        let restore = || {
            for (key, value) in &before {
                match value {
                    Some(value) => store.set(*key, value.clone()),
                    None => {
                        store.delete(*key);
                    }
                }
            }
            for (key, value) in &others {
                match value {
                    Some(value) => store.set(key.as_str(), value.clone()),
                    None => {
                        store.delete(key.as_str());
                    }
                }
            }
        };
        if let Err(error) = staged {
            restore();
            return Err(error);
        }
        let written = match stage_locked(app, next) {
            Ok(written) => written,
            Err(error) => {
                restore();
                return Err(error);
            }
        };
        if commit_save(&store).is_err() {
            restore();
            // Another save of this store may have written the staged keys
            // before this one failed: write the rolled-back state now, so the
            // file holds what the engine runs on as soon as writes work. A
            // save cancels the pending autosave even when it fails, so a
            // failed one sets the keys again to schedule another; the store
            // also saves on exit.
            if commit_save(&store).is_err() {
                restore();
            }
            log::warn!("Settings: the settings file could not be written; nothing changed");
            return Err(not_saved.to_string());
        }
        Ok(written)
    })
}

/// [`write_recording_keys`] plus an explicit list of non-recording settings
/// changes, produced under the recording-write lock and committed in one
/// transaction. Unlike [`write_recording_keys_with`], ownership
/// is declared up front: rollback restores exactly these keys and can never
/// infer that an unrelated key another writer touched mid-transaction belongs
/// to this save.
pub fn write_recording_keys_with_changes<R: Runtime>(
    app: &AppHandle<R>,
    next: impl FnOnce(&RecordingKeys) -> Result<RecordingKeys, String>,
    changes: impl FnOnce(
        &tauri_plugin_store::Store<R>,
    ) -> Vec<(&'static str, Option<serde_json::Value>)>,
    not_saved: &'static str,
) -> Result<RecordingKeys, String> {
    with_recording_keys_lock(|| {
        let store = app.store("settings").map_err(|e| e.to_string())?;
        let before = RECORDING_STORE_KEYS.map(|key| (key, store.get(key)));

        // Last writer wins inside the patch itself, and operations already
        // equal to the current value are not ownership claims.
        let mut deduped = std::collections::BTreeMap::new();
        for (key, value) in changes(&store) {
            if RECORDING_STORE_KEYS.contains(&key) {
                debug_assert!(false, "recording keys must be written by stage_locked");
                continue;
            }
            deduped.insert(key, value);
        }
        let changes: Vec<_> = deduped
            .into_iter()
            .filter(|(key, value)| store.get(*key) != *value)
            .collect();
        let owned_before: Vec<_> = changes
            .iter()
            .map(|(key, _)| (*key, store.get(*key)))
            .collect();

        let restore = || {
            for (key, value) in &before {
                match value {
                    Some(value) => store.set(*key, value.clone()),
                    None => {
                        store.delete(*key);
                    }
                }
            }
            for (key, value) in &owned_before {
                match value {
                    Some(value) => store.set(*key, value.clone()),
                    None => {
                        store.delete(*key);
                    }
                }
            }
        };

        for (key, value) in changes {
            match value {
                Some(value) => store.set(key, value),
                None => {
                    store.delete(key);
                }
            }
        }

        let written = match stage_locked(app, next) {
            Ok(written) => written,
            Err(error) => {
                restore();
                return Err(error);
            }
        };
        if commit_save(&store).is_err() {
            restore();
            // As in write_recording_keys_with, persist the rolled-back state
            // over any foreign save that landed while this transaction staged.
            if commit_save(&store).is_err() {
                restore();
            }
            log::warn!("Settings: the settings file could not be written; nothing changed");
            return Err(not_saved.to_string());
        }
        Ok(written)
    })
}

#[cfg(test)]
thread_local! {
    /// Runs between staging and the commit save of the next recording-key write.
    pub(crate) static BEFORE_COMMIT_SAVE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        std::cell::RefCell::new(None);
    /// Commit saves still to fail, after [`BEFORE_COMMIT_SAVE`] has run.
    pub(crate) static FAILING_COMMIT_SAVES: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

static SETTINGS_COMMIT_GENERATION: AtomicU64 = AtomicU64::new(0);

pub(crate) fn settings_commit_generation() -> u64 {
    SETTINGS_COMMIT_GENERATION.load(Ordering::Acquire)
}

fn commit_save<R: Runtime>(store: &tauri_plugin_store::Store<R>) -> Result<(), ()> {
    #[cfg(test)]
    {
        if let Some(hook) = BEFORE_COMMIT_SAVE.with(|hook| hook.borrow_mut().take()) {
            hook();
        }
        if FAILING_COMMIT_SAVES.with(|left| left.replace(left.get().saturating_sub(1))) > 0 {
            return Err(());
        }
    }
    let result = store.save().map_err(|_| ());
    if result.is_ok() {
        SETTINGS_COMMIT_GENERATION.fetch_add(1, Ordering::AcqRel);
    }
    result
}

/// Checks recording keys against the saved state under the lock, without
/// staging anything, so a save with other work to do can fail early and stage
/// its recording keys only at its commit point.
pub fn check_recording_keys_now<R: Runtime>(
    app: &AppHandle<R>,
    next: impl FnOnce(&RecordingKeys) -> Result<RecordingKeys, String>,
) -> Result<(), String> {
    with_recording_keys_lock(|| {
        let saved = RecordingKeys::load(app)?;
        settle_recording_keys(next(&saved)?, &saved, Platform::current()).map(|_| ())
    })
}

/// The reason a recording-key save that could not be written gives the user.
pub const NOT_SAVED: &str = "Voicetypr couldn't save your shortcut to disk, so nothing changed.";

/// The reason a shortcut-list save made from a list that changed since it was
/// read gives the user.
pub const SHORTCUTS_CHANGED: &str =
    "Your shortcuts changed since this list was loaded, so this change wasn't saved.";

/// Every store key that holds recording state; a failed write restores exactly
/// these, deleting the ones that were absent.
const RECORDING_STORE_KEYS: [&str; 5] = [
    "hotkey",
    "recording_mode",
    "use_different_ptt_key",
    "ptt_hotkey",
    SHORTCUT_BINDINGS_KEY,
];

fn stage_locked<R: Runtime>(
    app: &AppHandle<R>,
    next: impl FnOnce(&RecordingKeys) -> Result<RecordingKeys, String>,
) -> Result<RecordingKeys, String> {
    let saved = RecordingKeys::load(app)?;
    let next = settle_recording_keys(next(&saved)?, &saved, Platform::current())?;

    let store = app.store("settings").map_err(|e| e.to_string())?;
    if next.hotkey != saved.hotkey {
        store.set("hotkey", serde_json::json!(next.hotkey));
    }
    if next.recording_mode != saved.recording_mode {
        store.set("recording_mode", serde_json::json!(next.recording_mode));
    }
    if next.use_different_ptt_key != saved.use_different_ptt_key {
        store.set(
            "use_different_ptt_key",
            serde_json::json!(next.use_different_ptt_key),
        );
    }
    if next.ptt_hotkey != saved.ptt_hotkey {
        match next.ptt_hotkey.as_ref() {
            Some(ptt) => store.set("ptt_hotkey", serde_json::json!(ptt)),
            None => {
                store.delete("ptt_hotkey");
            }
        }
    }
    if next.bindings != saved.bindings || next.unreadable_rows != saved.unreadable_rows {
        let stored = store.get(SHORTCUT_BINDINGS_KEY);
        store.set(
            SHORTCUT_BINDINGS_KEY,
            crate::commands::shortcuts::stored_shortcut_value(
                &ShortcutSettings {
                    bindings: next.bindings.clone(),
                },
                stored.as_ref().filter(|_| next.unreadable_rows > 0),
            )?,
        );
    }
    Ok(next)
}
