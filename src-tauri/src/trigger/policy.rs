//! The one rule for whether a recording shortcut may be saved on a platform.
//!
//! Every screen asks it through `check_recording_shortcut`, and every writer of a
//! recording shortcut calls it before saving, so a refused binding is never stored.

mod keys;
mod store;
mod validation;
mod verdict;

#[cfg(test)]
pub use keys::check_recording_keys;
pub use keys::RecordingKeys;
#[cfg(test)]
pub use store::reload_settings_store;
pub use store::{
    check_recording_keys_now, disable_stale_onboarding_binding, read_recording_keys,
    write_recording_keys, write_recording_keys_with_changes, SHORTCUTS_CHANGED,
};
pub(crate) use store::{settings_commit_generation, with_recording_keys_lock};
#[cfg(test)]
pub use store::{write_recording_keys_with, NOT_SAVED};
#[cfg(test)]
pub(crate) use store::{BEFORE_COMMIT_SAVE, FAILING_COMMIT_SAVES};
#[cfg(test)]
pub use validation::check_changed_combo;
#[cfg(test)]
pub use validation::check_recording_bindings;
pub use verdict::{recording_shortcut_verdict, Platform, RecordingShortcut, Verdict};
#[cfg(test)]
pub use verdict::{Gesture, RefusalReason};

/// Asks the rule about a shortcut the user has just captured.
#[tauri::command]
pub fn check_recording_shortcut(shortcut: RecordingShortcut) -> Verdict {
    recording_shortcut_verdict(&shortcut, Platform::current())
}

#[cfg(test)]
use crate::commands::shortcuts::{
    read_shortcut_settings, ModifierKind, ModifierSpec, ShortcutAction, ShortcutBinding,
    ShortcutTrigger, SideKind, TriggerKind, FALLBACK_PRIMARY, SHORTCUT_BINDINGS_KEY,
};
#[cfg(test)]
use keys::settle_recording_keys;
#[cfg(test)]
use tauri_plugin_store::StoreExt;
#[cfg(test)]
use verdict::WINDOWS_LONE_MODIFIER;

#[cfg(test)]
mod migration_tests;
#[cfg(test)]
mod rule_tests;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod write_tests;
