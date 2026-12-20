use tauri::{AppHandle, Runtime};
use tauri_plugin_store::StoreExt;

use crate::commands::shortcuts::{
    read_shortcut_settings, ExistingShortcutStrings, ShortcutAction, ShortcutBinding,
    ShortcutSettings, FALLBACK_PRIMARY,
};

#[cfg(test)]
use super::validation::check_recording_bindings;
use super::validation::{check_changed_combo, check_claimed_recording_bindings, unchanged_rows};
use super::verdict::Platform;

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

/// Validates `next` against `saved` and returns what will be stored: each binding
/// is paired with its prepared form, and one that arrived exactly as stored keeps
/// its stored original (padding included) and isn't asked about again.
pub(super) fn settle_recording_keys(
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
