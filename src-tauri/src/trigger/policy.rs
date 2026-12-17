//! The one rule for whether a recording shortcut may be saved on a platform.
//!
//! Every screen asks it through `check_recording_shortcut`, and every writer of a
//! recording shortcut calls it before saving, so a refused binding is never stored.

use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};
use std::sync::atomic::{AtomicU64, Ordering};
use tauri::{AppHandle, Runtime};
use tauri_plugin_store::StoreExt;

use crate::commands::key_normalizer::{
    is_single_key_shortcut, is_typing_safe_single_key, normalize_shortcut_keys,
    validate_key_combination_allowing_safe_single_key,
};
use crate::commands::shortcuts::{
    read_shortcut_settings, ExistingShortcutStrings, ModifierKind, ShortcutAction, ShortcutBinding,
    ShortcutSettings, SideKind, TriggerKind, FALLBACK_PRIMARY, SHORTCUT_BINDINGS_KEY,
};

const WINDOWS_LONE_MODIFIER: &str =
    "Windows can miss a single key tap. Use Ctrl + Space or another two-key shortcut.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    MacOs,
    Windows,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(target_os = "windows") {
            Self::Windows
        } else {
            Self::MacOs
        }
    }

    fn default_recording_shortcut(self) -> &'static str {
        match self {
            Self::MacOs => "Alt+Space",
            Self::Windows => "Control+Space",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Gesture {
    Tap,
    Hold,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RecordingShortcut {
    Combo {
        shortcut: String,
    },
    LoneModifier {
        modifier: ModifierKind,
        side: SideKind,
        gesture: Gesture,
    },
}

impl RecordingShortcut {
    /// The recording shortcut a binding would save, or `None` when it does not record.
    pub fn from_binding(binding: &ShortcutBinding) -> Option<Self> {
        if !matches!(
            binding.action,
            ShortcutAction::HoldToRecord
                | ShortcutAction::ToggleRecording
                | ShortcutAction::DictateAndSend
                | ShortcutAction::CommandMode
        ) {
            return None;
        }
        let gesture = match binding.trigger_kind {
            TriggerKind::Combo => {
                return Some(Self::Combo {
                    shortcut: binding.shortcut.clone(),
                })
            }
            TriggerKind::ModifierHold => Gesture::Hold,
            TriggerKind::IsolatedTap => Gesture::Tap,
        };
        let spec = binding.modifier?;
        Some(Self::LoneModifier {
            modifier: spec.modifier,
            side: spec.side,
            gesture,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RefusalReason {
    LoneModifierUnreliable,
    TypingKey,
    ReservedEscape,
    Invalid,
}

/// Serializes as `{ ok: true }` or `{ ok: false, reason, message, suggested }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Ok,
    Refused {
        reason: RefusalReason,
        message: String,
        suggested: Option<String>,
    },
}

impl Verdict {
    /// The refusal message as a writer's error.
    pub fn into_result(self) -> Result<(), String> {
        match self {
            Self::Ok => Ok(()),
            Self::Refused { message, .. } => Err(message),
        }
    }
}

impl Serialize for Verdict {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Ok => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("ok", &true)?;
                map.end()
            }
            Self::Refused {
                reason,
                message,
                suggested,
            } => {
                let mut map = serializer.serialize_map(Some(4))?;
                map.serialize_entry("ok", &false)?;
                map.serialize_entry("reason", reason)?;
                map.serialize_entry("message", message)?;
                map.serialize_entry("suggested", suggested)?;
                map.end()
            }
        }
    }
}

pub fn recording_shortcut_verdict(binding: &RecordingShortcut, platform: Platform) -> Verdict {
    let refuse = |reason, message: String| Verdict::Refused {
        reason,
        message,
        suggested: Some(platform.default_recording_shortcut().to_string()),
    };
    let shortcut = match binding {
        RecordingShortcut::LoneModifier { .. } => {
            return match platform {
                Platform::MacOs => Verdict::Ok,
                Platform::Windows => refuse(
                    RefusalReason::LoneModifierUnreliable,
                    WINDOWS_LONE_MODIFIER.to_string(),
                ),
            };
        }
        RecordingShortcut::Combo { shortcut } => shortcut,
    };
    let normalized = normalize_shortcut_keys(shortcut);
    if normalized.is_empty() || normalized.len() > 100 {
        return refuse(
            RefusalReason::Invalid,
            "Invalid shortcut format".to_string(),
        );
    }
    if normalized == "Escape" {
        return refuse(
            RefusalReason::ReservedEscape,
            "Escape is reserved for recording cancellation".to_string(),
        );
    }
    if let Err(message) = validate_key_combination_allowing_safe_single_key(&normalized) {
        let reason =
            if is_single_key_shortcut(&normalized) && !is_typing_safe_single_key(&normalized) {
                RefusalReason::TypingKey
            } else {
                RefusalReason::Invalid
            };
        return refuse(reason, message);
    }
    if let Err(unusable) = crate::trigger::validity::persisted_shortcut_status(
        crate::trigger::validity::StoredShortcut::Combo(&normalized),
    ) {
        return refuse(RefusalReason::Invalid, unusable.refusal().to_string());
    }
    Verdict::Ok
}

/// Everything in the settings store that decides which keys start a recording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingKeys {
    /// The primary combo; empty means the primary is a lone-modifier binding.
    pub hotkey: String,
    pub recording_mode: String,
    pub use_different_ptt_key: bool,
    pub ptt_hotkey: Option<String>,
    pub bindings: Vec<ShortcutBinding>,
    /// Stored rows this version can't read. Writes keep them; only choosing a
    /// new primary sets this to zero, which removes them.
    pub unreadable_rows: usize,
}

impl RecordingKeys {
    /// The recording keys as saved, with the defaults the app runs on when one is missing.
    pub fn load<R: Runtime>(app: &AppHandle<R>) -> Result<Self, String> {
        let store = app.store("settings").map_err(|e| e.to_string())?;
        let string = |key: &str| {
            store
                .get(key)
                .and_then(|value| value.as_str().map(str::to_owned))
        };
        Ok(Self {
            hotkey: string("hotkey").unwrap_or_else(|| FALLBACK_PRIMARY.to_string()),
            recording_mode: string("recording_mode").unwrap_or_else(|| "toggle".to_string()),
            use_different_ptt_key: store
                .get("use_different_ptt_key")
                .and_then(|value| value.as_bool())
                .unwrap_or(false),
            ptt_hotkey: string("ptt_hotkey"),
            bindings: read_shortcut_settings(app)?.bindings,
            unreadable_rows: crate::commands::shortcuts::stored_unreadable_rows(app),
        })
    }

    /// The separate push-to-talk key, when it records. A key equal to the primary is just the primary.
    fn active_ptt(&self) -> Option<&str> {
        self.ptt_hotkey.as_deref().filter(|key| {
            self.recording_mode == "push_to_talk"
                && self.use_different_ptt_key
                && !key.is_empty()
                && !crate::trigger::mapping::same_shortcut(key, &self.hotkey)
        })
    }
}

/// Asks the rule about every recording key in `next` that changes or will record.
/// A key saved and active exactly as before stays grandfathered.
#[cfg(test)]
pub fn check_recording_keys(
    next: &RecordingKeys,
    saved: &RecordingKeys,
    platform: Platform,
) -> Result<(), String> {
    check_primary_keys(next, saved, platform)?;
    check_recording_bindings(&next.bindings, &saved.bindings, platform)
}

/// The primary and push-to-talk part of [`check_recording_keys`].
fn check_primary_keys(
    next: &RecordingKeys,
    saved: &RecordingKeys,
    platform: Platform,
) -> Result<(), String> {
    if !next.hotkey.is_empty() {
        check_changed_combo(&next.hotkey, Some(&saved.hotkey), platform)?;
    }
    if let Some(ptt) = next.ptt_hotkey.as_deref().filter(|key| !key.is_empty()) {
        let kept = if next.active_ptt().is_some() {
            saved.active_ptt()
        } else {
            saved.ptt_hotkey.as_deref()
        };
        check_changed_combo(ptt, kept, platform)
            .map_err(|e| format!("Invalid push-to-talk hotkey: {e}"))?;
    }
    Ok(())
}

/// Which rows of `next` arrived exactly as saved. Each saved row vouches for at
/// most one submitted row, and a row of an action this version drops never does.
fn unchanged_rows(next: &[ShortcutBinding], saved: &[ShortcutBinding]) -> Vec<bool> {
    let mut unclaimed: Vec<Option<&ShortcutBinding>> = saved.iter().map(Some).collect();
    next.iter()
        .map(|binding| {
            binding.action != ShortcutAction::Unknown
                && unclaimed
                    .iter_mut()
                    .find(|stored| {
                        stored.is_some_and(|stored| stored.id == binding.id && stored == binding)
                    })
                    .and_then(Option::take)
                    .is_some()
        })
        .collect()
}

/// Validates `next` against `saved` and returns what will be stored: each binding
/// is paired with its prepared form, and one that arrived exactly as stored keeps
/// its stored original (padding included) and isn't asked about again.
fn settle_recording_keys(
    next: RecordingKeys,
    saved: &RecordingKeys,
    platform: Platform,
) -> Result<RecordingKeys, String> {
    // Decided once on the input: a row that only cleans up into a saved row
    // is still new.
    let (kept, unchanged): (Vec<Option<ShortcutBinding>>, Vec<bool>) = next
        .bindings
        .iter()
        .zip(unchanged_rows(&next.bindings, &saved.bindings))
        .filter(|(binding, _)| binding.action != ShortcutAction::Unknown)
        .map(|(binding, unchanged)| (unchanged.then(|| binding.clone()), unchanged))
        .unzip();
    let prepared = crate::commands::shortcuts::validate_shortcut_settings_keeping(
        ShortcutSettings {
            bindings: next.bindings.clone(),
        },
        &ExistingShortcutStrings {
            primary_hotkey: Some(next.hotkey.clone()),
            ptt_hotkey: next.active_ptt().map(str::to_string),
        },
        &unchanged,
    )?;
    let next = RecordingKeys {
        bindings: prepared
            .bindings
            .into_iter()
            .zip(kept)
            .map(|(prepared, kept)| kept.unwrap_or(prepared))
            .collect(),
        ..next
    };
    check_primary_keys(&next, saved, platform)?;
    check_claimed_recording_bindings(&next.bindings, &unchanged, platform)?;
    Ok(next)
}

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

/// Asks the rule about a recording combo that changes or becomes active. A key
/// that was already saved and active exactly as it is stays grandfathered.
pub fn check_changed_combo(
    next: &str,
    active_before: Option<&str>,
    platform: Platform,
) -> Result<(), String> {
    if active_before == Some(next) {
        return Ok(());
    }
    recording_shortcut_verdict(
        &RecordingShortcut::Combo {
            shortcut: next.to_string(),
        },
        platform,
    )
    .into_result()
}

/// Asks the rule about a shortcut the user has just captured.
#[tauri::command]
pub fn check_recording_shortcut(shortcut: RecordingShortcut) -> Verdict {
    recording_shortcut_verdict(&shortcut, Platform::current())
}

/// Refuses an enabled recording binding the rule rejects. A binding already saved
/// exactly as it is passes, so it keeps working and is never changed silently.
#[cfg(test)]
pub fn check_recording_bindings(
    next: &[ShortcutBinding],
    saved: &[ShortcutBinding],
    platform: Platform,
) -> Result<(), String> {
    check_claimed_recording_bindings(next, &unchanged_rows(next, saved), platform)
}

/// [`check_recording_bindings`] with each row's unchanged flag already decided.
fn check_claimed_recording_bindings(
    next: &[ShortcutBinding],
    unchanged: &[bool],
    platform: Platform,
) -> Result<(), String> {
    next.iter()
        .zip(unchanged)
        .filter(|(binding, unchanged)| binding.enabled && !**unchanged)
        .map(|(binding, _)| binding)
        .try_for_each(|binding| {
            if binding.trigger_kind == TriggerKind::Combo {
                if let Err(unusable @ crate::trigger::validity::Unusable::NeverFires) =
                    crate::trigger::validity::persisted_shortcut_status(
                        crate::trigger::validity::StoredShortcut::Binding(binding),
                    )
                {
                    return Err(unusable.refusal().to_string());
                }
            }
            RecordingShortcut::from_binding(binding).map_or(Ok(()), |shortcut| {
                recording_shortcut_verdict(&shortcut, platform).into_result()
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::shortcuts::{ModifierSpec, ShortcutTrigger, FALLBACK_PRIMARY};

    fn combo(shortcut: &str) -> RecordingShortcut {
        RecordingShortcut::Combo {
            shortcut: shortcut.to_string(),
        }
    }

    fn lone(gesture: Gesture) -> RecordingShortcut {
        RecordingShortcut::LoneModifier {
            modifier: ModifierKind::Alt,
            side: SideKind::Right,
            gesture,
        }
    }

    #[test]
    fn dictate_and_send_gets_the_recording_shortcut_checks() {
        let mut binding = lone_binding("send", TriggerKind::IsolatedTap);
        binding.action = ShortcutAction::DictateAndSend;
        assert_eq!(
            RecordingShortcut::from_binding(&binding),
            Some(lone(Gesture::Tap))
        );
        binding.action = ShortcutAction::CopyLastTranscription;
        assert_eq!(RecordingShortcut::from_binding(&binding), None);
    }

    fn reason(verdict: Verdict) -> Option<RefusalReason> {
        match verdict {
            Verdict::Ok => None,
            Verdict::Refused { reason, .. } => Some(reason),
        }
    }

    fn lone_binding(id: &str, trigger_kind: TriggerKind) -> ShortcutBinding {
        let hold = trigger_kind == TriggerKind::ModifierHold;
        ShortcutBinding {
            id: id.to_string(),
            action: if hold {
                ShortcutAction::HoldToRecord
            } else {
                ShortcutAction::ToggleRecording
            },
            shortcut: String::new(),
            trigger: if hold {
                ShortcutTrigger::Hold
            } else {
                ShortcutTrigger::Pressed
            },
            enabled: true,
            allow_risky_combo: false,
            trigger_kind,
            modifier: Some(ModifierSpec {
                modifier: ModifierKind::Alt,
                side: SideKind::Right,
            }),
        }
    }

    #[test]
    fn windows_refuses_a_lone_modifier_tap_or_hold_and_suggests_control_space() {
        for gesture in [Gesture::Tap, Gesture::Hold] {
            assert_eq!(
                recording_shortcut_verdict(&lone(gesture), Platform::Windows),
                Verdict::Refused {
                    reason: RefusalReason::LoneModifierUnreliable,
                    message: WINDOWS_LONE_MODIFIER.to_string(),
                    suggested: Some("Control+Space".to_string()),
                }
            );
        }
    }

    #[test]
    fn macos_accepts_a_lone_modifier_tap_or_hold() {
        for gesture in [Gesture::Tap, Gesture::Hold] {
            assert_eq!(
                recording_shortcut_verdict(&lone(gesture), Platform::MacOs),
                Verdict::Ok
            );
        }
    }

    #[test]
    fn combos_and_safe_single_keys_follow_the_existing_validation_on_both_platforms() {
        for platform in [Platform::MacOs, Platform::Windows] {
            for ok in ["Alt+Space", "CommandOrControl+Shift+Space", "F5", "Numpad1"] {
                assert_eq!(
                    recording_shortcut_verdict(&combo(ok), platform),
                    Verdict::Ok,
                    "{ok}"
                );
            }
            assert_eq!(
                reason(recording_shortcut_verdict(&combo("A"), platform)),
                Some(RefusalReason::TypingKey)
            );
            assert_eq!(
                reason(recording_shortcut_verdict(&combo("Escape"), platform)),
                Some(RefusalReason::ReservedEscape)
            );
            for invalid in ["", "Alt", "Shift+A+B"] {
                assert_eq!(
                    reason(recording_shortcut_verdict(&combo(invalid), platform)),
                    Some(RefusalReason::Invalid),
                    "{invalid}"
                );
            }
        }
    }

    #[test]
    fn a_refusal_suggests_this_platforms_default_shortcut() {
        let Verdict::Refused { suggested, .. } =
            recording_shortcut_verdict(&combo("A"), Platform::current())
        else {
            panic!("a typing key must be refused");
        };
        assert_eq!(suggested.as_deref(), Some(FALLBACK_PRIMARY));
        let Verdict::Refused { suggested, .. } =
            recording_shortcut_verdict(&combo("A"), Platform::MacOs)
        else {
            panic!("a typing key must be refused");
        };
        assert_eq!(suggested.as_deref(), Some("Alt+Space"));
    }

    #[test]
    fn verdict_serializes_to_the_shape_the_screens_read() {
        assert_eq!(
            serde_json::to_value(Verdict::Ok).unwrap(),
            serde_json::json!({ "ok": true })
        );
        assert_eq!(
            serde_json::to_value(recording_shortcut_verdict(
                &lone(Gesture::Tap),
                Platform::Windows
            ))
            .unwrap(),
            serde_json::json!({
                "ok": false,
                "reason": "lone_modifier_unreliable",
                "message": WINDOWS_LONE_MODIFIER,
                "suggested": "Control+Space",
            })
        );
        let parsed: RecordingShortcut = serde_json::from_value(serde_json::json!({
            "kind": "lone_modifier", "modifier": "alt", "side": "right", "gesture": "hold"
        }))
        .unwrap();
        assert_eq!(parsed, lone(Gesture::Hold));
    }

    #[test]
    fn saving_shortcuts_on_windows_refuses_a_new_lone_modifier_recording_binding() {
        for kind in [TriggerKind::ModifierHold, TriggerKind::IsolatedTap] {
            assert_eq!(
                check_recording_bindings(&[lone_binding("new", kind)], &[], Platform::Windows),
                Err(WINDOWS_LONE_MODIFIER.to_string())
            );
            assert_eq!(
                check_recording_bindings(&[lone_binding("new", kind)], &[], Platform::MacOs),
                Ok(())
            );
        }
    }

    #[test]
    fn a_copy_of_a_saved_lone_modifier_row_is_checked_like_a_new_one() {
        let row = lone_binding("my-hold", TriggerKind::ModifierHold);
        let saved = RecordingKeys {
            bindings: vec![row.clone()],
            ..keys("Control+Space", "toggle", false, None)
        };
        let next = RecordingKeys {
            bindings: vec![row.clone(), row],
            ..saved.clone()
        };
        assert_eq!(
            settle_recording_keys(next.clone(), &saved, Platform::Windows),
            Err(WINDOWS_LONE_MODIFIER.to_string())
        );
        assert_eq!(
            check_recording_bindings(&next.bindings, &saved.bindings, Platform::Windows),
            Err(WINDOWS_LONE_MODIFIER.to_string())
        );
        assert!(settle_recording_keys(saved.clone(), &saved, Platform::Windows).is_ok());
    }

    #[test]
    fn saving_shortcuts_on_windows_keeps_an_already_saved_lone_modifier() {
        let saved = lone_binding("onboarding-primary-hold", TriggerKind::ModifierHold);
        assert_eq!(
            check_recording_bindings(
                std::slice::from_ref(&saved),
                std::slice::from_ref(&saved),
                Platform::Windows
            ),
            Ok(())
        );
        let switched_to_tap = lone_binding("onboarding-primary-hold", TriggerKind::IsolatedTap);
        assert!(check_recording_bindings(&[switched_to_tap], &[saved], Platform::Windows).is_err());
    }

    #[test]
    fn a_recording_key_is_checked_when_it_changes_or_becomes_active() {
        for platform in [Platform::MacOs, Platform::Windows] {
            assert!(check_changed_combo("A", None, platform).is_err());
            assert!(check_changed_combo("Escape", Some("Alt+Space"), platform).is_err());
            assert_eq!(check_changed_combo("F5", None, platform), Ok(()));
            assert_eq!(check_changed_combo("A", Some("A"), platform), Ok(()));
        }
    }

    fn keys(hotkey: &str, mode: &str, separate_ptt: bool, ptt: Option<&str>) -> RecordingKeys {
        RecordingKeys {
            hotkey: hotkey.to_string(),
            recording_mode: mode.to_string(),
            use_different_ptt_key: separate_ptt,
            ptt_hotkey: ptt.map(str::to_string),
            bindings: Vec::new(),
            unreadable_rows: 0,
        }
    }

    #[test]
    fn a_kept_push_to_talk_key_is_checked_when_it_becomes_active() {
        let saved = keys("Alt+Space", "toggle", false, Some("A"));
        let next = keys("Alt+Space", "push_to_talk", true, Some("A"));
        assert!(check_recording_keys(&next, &saved, Platform::MacOs).is_err());
        assert_eq!(check_recording_keys(&next, &next, Platform::MacOs), Ok(()));
        assert_eq!(
            check_recording_keys(&saved, &saved, Platform::MacOs),
            Ok(())
        );
    }

    #[test]
    fn a_changed_push_to_talk_key_is_checked_even_while_dormant() {
        let saved = keys("Alt+Space", "toggle", false, Some("F5"));
        let next = keys("Alt+Space", "toggle", false, Some("A"));
        assert!(check_recording_keys(&next, &saved, Platform::Windows).is_err());
    }

    #[test]
    fn only_the_exact_empty_hotkey_skips_the_rule() {
        let saved = keys("Alt+Space", "toggle", false, None);
        assert_eq!(
            check_recording_keys(&keys("", "toggle", false, None), &saved, Platform::MacOs),
            Ok(())
        );
        assert!(
            check_recording_keys(&keys("  ", "toggle", false, None), &saved, Platform::MacOs)
                .is_err()
        );
    }

    #[test]
    fn recording_bindings_in_the_next_state_go_through_the_rule() {
        let saved = keys("Alt+Space", "toggle", false, None);
        let next = RecordingKeys {
            bindings: vec![lone_binding("new", TriggerKind::ModifierHold)],
            ..saved.clone()
        };
        assert_eq!(
            check_recording_keys(&next, &saved, Platform::Windows),
            Err(WINDOWS_LONE_MODIFIER.to_string())
        );
    }

    #[test]
    fn overlapping_writes_cannot_combine_into_an_unchecked_push_to_talk_key() {
        use std::sync::mpsc;
        use std::time::Duration;

        let (app, _root) = mock_app();
        let store = app.store("settings").unwrap();
        store.set("hotkey", serde_json::json!("Alt+Space"));
        store.set("recording_mode", serde_json::json!("toggle"));
        store.set("use_different_ptt_key", serde_json::json!(false));
        store.set("ptt_hotkey", serde_json::json!("A"));

        let (inside, entered) = mpsc::channel();
        let first_handle = app.handle().clone();
        let first = std::thread::spawn(move || {
            write_recording_keys(&first_handle, |saved| {
                inside.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(200));
                Ok(RecordingKeys {
                    use_different_ptt_key: true,
                    ..saved.clone()
                })
            })
        });
        entered.recv().unwrap();
        let mut seen_switch = None;
        let second = write_recording_keys(app.handle(), |saved| {
            seen_switch = Some(saved.use_different_ptt_key);
            Ok(RecordingKeys {
                recording_mode: "push_to_talk".to_string(),
                ..saved.clone()
            })
        });

        assert!(first.join().unwrap().is_ok());
        assert_eq!(seen_switch, Some(true));
        assert!(second.is_err());
        assert_eq!(
            store.get("recording_mode"),
            Some(serde_json::json!("toggle"))
        );
    }

    #[test]
    fn the_engine_reads_recording_keys_only_between_writes() {
        use std::sync::mpsc;
        use std::time::Duration;

        let (app, _root) = mock_app();
        let store = app.store("settings").unwrap();
        store.set("hotkey", serde_json::json!("Alt+Space"));
        store.set("recording_mode", serde_json::json!("toggle"));
        store.set("ptt_hotkey", serde_json::json!("F5"));

        let (inside, entered) = mpsc::channel();
        let writer_handle = app.handle().clone();
        let writer = std::thread::spawn(move || {
            write_recording_keys(&writer_handle, |saved| {
                inside.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(200));
                Ok(RecordingKeys {
                    recording_mode: "push_to_talk".to_string(),
                    use_different_ptt_key: true,
                    ..saved.clone()
                })
            })
        });
        entered.recv().unwrap();
        let read = read_recording_keys(app.handle()).unwrap();

        assert!(writer.join().unwrap().is_ok());
        assert_eq!(read.recording_mode, "push_to_talk");
        assert!(read.use_different_ptt_key);
    }

    #[test]
    fn an_untouched_padded_id_lone_modifier_survives_an_unrelated_edit_on_windows() {
        let mut padded = lone_binding(" onboarding-primary-hold ", TriggerKind::ModifierHold);
        padded.shortcut = String::new();
        let paste = ShortcutBinding {
            id: "paste".to_string(),
            action: ShortcutAction::PasteLastTranscription,
            shortcut: "CommandOrControl+Shift+V".to_string(),
            trigger: ShortcutTrigger::Pressed,
            enabled: true,
            allow_risky_combo: false,
            trigger_kind: TriggerKind::Combo,
            modifier: None,
        };
        let saved = RecordingKeys {
            bindings: vec![padded.clone(), paste.clone()],
            ..keys("Alt+Space", "toggle", false, None)
        };
        let edited_paste = ShortcutBinding {
            shortcut: " CommandOrControl+Shift+B ".to_string(),
            ..paste
        };
        let next = RecordingKeys {
            bindings: vec![padded.clone(), edited_paste],
            ..saved.clone()
        };

        let settled = settle_recording_keys(next, &saved, Platform::Windows).unwrap();

        assert_eq!(settled.bindings[0], padded);
        assert_eq!(settled.bindings[1].shortcut, "CommandOrControl+Shift+B");
    }

    fn mock_app() -> (tauri::App<tauri::test::MockRuntime>, tempfile::TempDir) {
        let root = tempfile::tempdir().unwrap();
        let mut context = tauri::test::mock_context(tauri::test::noop_assets());
        context.config_mut().identifier = root.path().to_str().unwrap().into();
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .build(context)
            .unwrap();
        (app, root)
    }

    /// Makes the store's file and folder read-only so the next save fails.
    #[cfg(unix)]
    fn fail_saves(root: &std::path::Path, failing: bool) {
        use std::os::unix::fs::PermissionsExt;
        let file = root.join("settings");
        let (file_mode, dir_mode) = if failing {
            (0o400, 0o500)
        } else {
            (0o600, 0o700)
        };
        if file.exists() {
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(file_mode)).unwrap();
        }
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(dir_mode)).unwrap();
    }

    #[cfg(unix)]
    fn on_disk(root: &std::path::Path, key: &str) -> Option<serde_json::Value> {
        let text = std::fs::read_to_string(root.join("settings")).unwrap();
        serde_json::from_str::<serde_json::Value>(&text)
            .unwrap()
            .get(key)
            .cloned()
    }

    #[cfg(unix)]
    #[test]
    fn a_settings_save_that_fails_to_write_leaves_every_setting_as_it_was() {
        let (app, root) = mock_app();
        let store = app.store("settings").unwrap();
        store.set("hotkey", serde_json::json!("Alt+Space"));
        store.set("theme", serde_json::json!("light"));
        store.set("sharing_password", serde_json::json!("legacy"));
        store.save().unwrap();
        let file_before = std::fs::read(root.path().join("settings")).unwrap();

        fail_saves(root.path(), true);
        let result = write_recording_keys_with(
            app.handle(),
            |saved| {
                Ok(RecordingKeys {
                    recording_mode: "push_to_talk".to_string(),
                    ..saved.clone()
                })
            },
            |store| {
                store.set("theme", serde_json::json!("dark"));
                store.set("launch_at_startup", serde_json::json!(true));
                store.delete("sharing_password");
                Ok(())
            },
            "not saved",
        );
        fail_saves(root.path(), false);

        assert_eq!(result.unwrap_err(), "not saved");
        assert_eq!(
            std::fs::read(root.path().join("settings")).unwrap(),
            file_before
        );
        assert_eq!(store.get("theme"), Some(serde_json::json!("light")));
        assert_eq!(store.get("launch_at_startup"), None);
        assert_eq!(
            store.get("sharing_password"),
            Some(serde_json::json!("legacy"))
        );
        assert_eq!(store.get("recording_mode"), None);
    }

    #[test]
    fn a_settings_save_that_fails_part_way_through_staging_writes_nothing() {
        let (app, root) = mock_app();
        let store = app.store("settings").unwrap();
        store.set("theme", serde_json::json!("light"));
        store.save().unwrap();
        let file_before = std::fs::read(root.path().join("settings")).unwrap();

        let result = write_recording_keys_with(
            app.handle(),
            |saved| Ok(saved.clone()),
            |store| {
                store.set("theme", serde_json::json!("dark"));
                Err("staging failed".to_string())
            },
            "not saved",
        );

        assert_eq!(result.unwrap_err(), "staging failed");
        assert_eq!(store.get("theme"), Some(serde_json::json!("light")));
        assert_eq!(
            std::fs::read(root.path().join("settings")).unwrap(),
            file_before
        );
    }

    #[test]
    fn a_settings_save_writes_its_settings_and_recording_keys_together() {
        let (app, root) = mock_app();
        let store = app.store("settings").unwrap();
        store.set("hotkey", serde_json::json!("Alt+Space"));
        store.save().unwrap();

        write_recording_keys_with(
            app.handle(),
            |saved| {
                Ok(RecordingKeys {
                    recording_mode: "push_to_talk".to_string(),
                    ..saved.clone()
                })
            },
            |store| {
                store.set("theme", serde_json::json!("dark"));
                Ok(())
            },
            "not saved",
        )
        .unwrap();

        let text = std::fs::read_to_string(root.path().join("settings")).unwrap();
        let saved: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(saved["theme"], serde_json::json!("dark"));
        assert_eq!(saved["recording_mode"], serde_json::json!("push_to_talk"));
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_write_restores_recording_keys_exactly_even_ones_that_were_absent() {
        let (app, root) = mock_app();
        let store = app.store("settings").unwrap();
        store.set("hotkey", serde_json::json!("Alt+Space"));
        store.save().unwrap();
        assert_eq!(store.get("recording_mode"), None);

        fail_saves(root.path(), true);
        let result = write_recording_keys(app.handle(), |saved| {
            Ok(RecordingKeys {
                recording_mode: "push_to_talk".to_string(),
                ..saved.clone()
            })
        });
        fail_saves(root.path(), false);

        assert!(result.is_err());
        assert_eq!(store.get("recording_mode"), None);
        assert_eq!(store.get("hotkey"), Some(serde_json::json!("Alt+Space")));
    }

    #[cfg(unix)]
    #[test]
    fn a_generic_save_that_fails_leaves_no_recording_change_even_after_a_primary_save() {
        let (app, root) = mock_app();
        let store = app.store("settings").unwrap();
        store.set("hotkey", serde_json::json!("Alt+Space"));
        store.set("recording_mode", serde_json::json!("toggle"));
        store.set("use_different_ptt_key", serde_json::json!(false));
        store.save().unwrap();
        let generic = |saved: &RecordingKeys| {
            Ok(RecordingKeys {
                use_different_ptt_key: true,
                ptt_hotkey: Some("F6".to_string()),
                ..saved.clone()
            })
        };

        check_recording_keys_now(app.handle(), generic).unwrap();
        write_recording_keys(app.handle(), |saved| {
            Ok(RecordingKeys {
                recording_mode: "push_to_talk".to_string(),
                ..saved.clone()
            })
        })
        .unwrap();
        assert_eq!(on_disk(root.path(), "ptt_hotkey"), None);
        assert_eq!(store.get("ptt_hotkey"), None);

        fail_saves(root.path(), true);
        let result = write_recording_keys(app.handle(), generic);
        fail_saves(root.path(), false);

        assert!(result.is_err());
        assert_eq!(store.get("ptt_hotkey"), None);
        assert_eq!(
            store.get("use_different_ptt_key"),
            Some(serde_json::json!(false))
        );
        assert_eq!(on_disk(root.path(), "ptt_hotkey"), None);
        assert_eq!(
            on_disk(root.path(), "recording_mode"),
            Some(serde_json::json!("push_to_talk"))
        );
    }

    #[test]
    fn the_stale_row_repair_leaves_a_row_that_changed_under_the_same_id() {
        let (app, _root) = mock_app();
        let store = app.store("settings").unwrap();
        let planned = lone_binding("onboarding-primary-hold", TriggerKind::ModifierHold);
        let swapped = ShortcutBinding {
            modifier: Some(ModifierSpec {
                modifier: ModifierKind::Control,
                side: SideKind::Left,
            }),
            ..planned.clone()
        };
        store.set("hotkey", serde_json::json!("Alt+Space"));
        store.set(
            SHORTCUT_BINDINGS_KEY,
            serde_json::json!({ "bindings": [swapped.clone()] }),
        );

        assert_eq!(
            disable_stale_onboarding_binding(app.handle(), 0, &planned),
            Ok(false)
        );
        assert_eq!(
            read_shortcut_settings(app.handle()).unwrap().bindings,
            vec![swapped]
        );

        store.set(
            SHORTCUT_BINDINGS_KEY,
            serde_json::json!({ "bindings": [planned.clone()] }),
        );
        assert_eq!(
            disable_stale_onboarding_binding(app.handle(), 0, &planned),
            Ok(true)
        );
        assert!(!read_shortcut_settings(app.handle()).unwrap().bindings[0].enabled);
    }

    /// A modifier row and a custom combo share the onboarding id. Only the
    /// selected row is disabled; a failed save restores both rows exactly, in
    /// memory and on disk.
    #[cfg(unix)]
    #[test]
    fn the_stale_row_repair_touches_only_the_selected_duplicate_and_rolls_back_a_failed_save() {
        let (app, root) = mock_app();
        let store = app.store("settings").unwrap();
        let planned = lone_binding("onboarding-primary-hold", TriggerKind::ModifierHold);
        let combo = ShortcutBinding {
            id: "onboarding-primary-hold".into(),
            action: ShortcutAction::OpenDashboard,
            shortcut: "CommandOrControl+Shift+O".into(),
            trigger: ShortcutTrigger::Pressed,
            enabled: true,
            allow_risky_combo: false,
            trigger_kind: TriggerKind::Combo,
            modifier: None,
        };
        let rows = serde_json::json!({ "bindings": [planned.clone(), combo.clone()] });
        store.set("hotkey", serde_json::json!("Alt+Space"));
        store.set(SHORTCUT_BINDINGS_KEY, rows.clone());
        store.save().unwrap();

        fail_saves(root.path(), true);
        let failed = disable_stale_onboarding_binding(app.handle(), 0, &planned);
        fail_saves(root.path(), false);
        assert!(failed.is_err());
        assert_eq!(store.get(SHORTCUT_BINDINGS_KEY), Some(rows.clone()));
        assert_eq!(on_disk(root.path(), SHORTCUT_BINDINGS_KEY), Some(rows));

        assert_eq!(
            disable_stale_onboarding_binding(app.handle(), 0, &planned),
            Ok(true)
        );
        let saved = read_shortcut_settings(app.handle()).unwrap().bindings;
        assert!(!saved[0].enabled);
        assert_eq!(saved[1], combo);
        assert_eq!(
            disable_stale_onboarding_binding(app.handle(), 0, &planned),
            Ok(false)
        );
        assert_eq!(
            read_shortcut_settings(app.handle()).unwrap().bindings[1],
            combo
        );
    }

    #[test]
    fn a_legacy_migration_waits_for_a_save_and_does_not_undo_it() {
        use std::sync::mpsc;
        use std::time::Duration;

        let (app, _root) = mock_app();
        let store = app.store("settings").unwrap();
        store.set("hotkey", serde_json::json!("Alt+Space"));
        store.set(
            SHORTCUT_BINDINGS_KEY,
            serde_json::json!({ "bindings": [{
                "id": "legacy-tap",
                "action": "toggle_recording",
                "shortcut": "",
                "trigger": "pressed",
                "enabled": true,
                "allow_risky_combo": false,
                "trigger_kind": concat!("double", "_tap"),
                "modifier": { "modifier": "alt", "side": "right" },
            }]}),
        );
        let saved_by_user = vec![ShortcutBinding {
            id: "paste".to_string(),
            action: ShortcutAction::PasteLastTranscription,
            shortcut: "CommandOrControl+Shift+V".to_string(),
            trigger: ShortcutTrigger::Pressed,
            enabled: true,
            allow_risky_combo: false,
            trigger_kind: TriggerKind::Combo,
            modifier: None,
        }];

        let (inside, entered) = mpsc::channel();
        let writer_handle = app.handle().clone();
        let user_bindings = saved_by_user.clone();
        let writer = std::thread::spawn(move || {
            write_recording_keys(&writer_handle, |saved| {
                inside.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(200));
                Ok(RecordingKeys {
                    bindings: user_bindings,
                    ..saved.clone()
                })
            })
        });
        entered.recv().unwrap();
        let loaded = crate::commands::shortcuts::load_shortcut_settings(app.handle()).unwrap();

        assert!(writer.join().unwrap().is_ok());
        assert_eq!(loaded.bindings, saved_by_user);
        assert_eq!(
            read_shortcut_settings(app.handle()).unwrap().bindings,
            saved_by_user
        );
    }

    #[test]
    fn the_stale_row_repair_changes_only_that_rows_enabled_flag() {
        let (app, _root) = mock_app();
        let store = app.store("settings").unwrap();
        let planned = lone_binding("onboarding-primary-hold", TriggerKind::ModifierHold);
        let retired = serde_json::json!({
            "id": "retired",
            "action": "summon_assistant",
            "shortcut": "CommandOrControl+Shift+K",
            "trigger": "pressed",
            "enabled": true,
            "allow_risky_combo": false,
            "trigger_kind": "combo",
            "modifier": null,
        });
        let legacy_tap = serde_json::json!({
            "id": "legacy-tap",
            "action": "toggle_recording",
            "shortcut": "",
            "trigger": "pressed",
            "enabled": true,
            "allow_risky_combo": false,
            "trigger_kind": concat!("double", "_tap"),
            concat!("double", "_tap_ms"): 300,
            "modifier": { "modifier": "alt", "side": "right" },
        });
        let stored = serde_json::json!({ "bindings": [
            retired.clone(),
            legacy_tap.clone(),
            serde_json::to_value(&planned).unwrap(),
        ]});
        store.set("hotkey", serde_json::json!("Alt+Space"));
        store.set(SHORTCUT_BINDINGS_KEY, stored.clone());
        let decoded_index = read_shortcut_settings(app.handle())
            .unwrap()
            .bindings
            .iter()
            .position(|binding| *binding == planned)
            .unwrap();

        assert_eq!(
            disable_stale_onboarding_binding(app.handle(), decoded_index, &planned),
            Ok(true)
        );

        let mut expected = stored;
        expected["bindings"][2]["enabled"] = serde_json::json!(false);
        assert_eq!(store.get(SHORTCUT_BINDINGS_KEY), Some(expected));
    }

    #[test]
    fn migrating_a_legacy_binding_keeps_the_same_key_and_it_keeps_working() {
        let legacy = serde_json::json!({ "bindings": [{
            "id": "onboarding-primary-hold",
            "action": "toggle_recording",
            "shortcut": "",
            "trigger": "pressed",
            "enabled": true,
            "allow_risky_combo": false,
            "trigger_kind": concat!("double", "_tap"),
            concat!("double", "_tap_ms"): 300,
            "modifier": { "modifier": "alt", "side": "right" },
        }]});
        let migrated = crate::commands::shortcuts::decode_shortcut_settings_value(legacy)
            .unwrap()
            .settings
            .bindings;
        assert_eq!(migrated.len(), 1);
        let binding = &migrated[0];
        assert_eq!(binding.id, "onboarding-primary-hold");
        assert_eq!(binding.action, ShortcutAction::ToggleRecording);
        assert_eq!(binding.trigger_kind, TriggerKind::IsolatedTap);
        assert_eq!(
            binding.modifier,
            Some(ModifierSpec {
                modifier: ModifierKind::Alt,
                side: SideKind::Right,
            })
        );
        assert_eq!(
            check_recording_bindings(&migrated, &migrated, Platform::Windows),
            Ok(())
        );
    }

    #[test]
    fn saving_shortcuts_ignores_disabled_and_non_recording_bindings() {
        let mut disabled = lone_binding("off", TriggerKind::ModifierHold);
        disabled.enabled = false;
        let mut paste = lone_binding("paste", TriggerKind::IsolatedTap);
        paste.action = ShortcutAction::PasteLastTranscription;
        assert_eq!(
            check_recording_bindings(&[disabled, paste], &[], Platform::Windows),
            Ok(())
        );
    }
}
