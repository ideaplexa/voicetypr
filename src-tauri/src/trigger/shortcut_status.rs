//! Whether a stored recording shortcut can't record, for the UI to show.
//!
//! The engine rebuild works it out from the stored keys each time it runs and
//! pushes changes as `shortcut-status-changed`; read it with
//! `get_shortcut_status`. It stays until a save leaves every stored shortcut
//! usable, and the rebuild after that save clears it.

use std::sync::Mutex;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, Runtime};

use crate::commands::shortcuts::{
    effective_primary, EffectivePrimaryShortcut, TriggerKind, FALLBACK_PRIMARY,
};
use crate::trigger::policy::RecordingKeys;
use crate::trigger::validity::{StoredShortcutReport, Unusable};

pub const SHORTCUT_STATUS_CHANGED: &str = "shortcut-status-changed";

/// Which stored shortcut can't record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StoredKey {
    Primary,
    PushToTalk,
    /// A row of the shortcut list.
    Shortcut,
    /// A row this version can't read at all.
    Unreadable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ShortcutStatus {
    Usable,
    Unusable {
        key: StoredKey,
        reason: Unusable,
        /// The combo as the user saved it; none for a lone-modifier or unreadable row.
        shortcut: Option<String>,
        /// What records in its place, when the stored primary isn't what records.
        using: Option<EffectivePrimaryShortcut>,
        /// Rows that can't record, which choosing a shortcut turns off.
        lost_rows: usize,
        /// Rows this version can't read, which choosing a shortcut removes.
        unreadable_rows: usize,
    },
}

impl ShortcutStatus {
    /// The first stored shortcut the report finds unusable: the primary, then
    /// the push-to-talk key, then list rows, then unreadable rows.
    pub(crate) fn of(report: &StoredShortcutReport, keys: &RecordingKeys) -> Self {
        let row = report.rows.first().map(|(id, reason)| {
            let shortcut = keys
                .bindings
                .iter()
                .find(|binding| &binding.id == id && binding.trigger_kind == TriggerKind::Combo)
                .map(|binding| binding.shortcut.clone());
            (StoredKey::Shortcut, *reason, shortcut)
        });
        let problem = report
            .primary
            .map(|reason| (StoredKey::Primary, reason, Some(keys.hotkey.clone())))
            .or_else(|| {
                report
                    .push_to_talk
                    .map(|reason| (StoredKey::PushToTalk, reason, keys.ptt_hotkey.clone()))
            })
            .or(row)
            .or_else(|| {
                (report.unreadable_rows > 0).then_some((
                    StoredKey::Unreadable,
                    Unusable::Malformed,
                    None,
                ))
            });
        let Some((key, reason, shortcut)) = problem else {
            return Self::Usable;
        };
        let effective = effective_primary(&keys.hotkey, &keys.recording_mode, &keys.bindings);
        let replaced = matches!(key, StoredKey::Primary | StoredKey::PushToTalk)
            || (effective.binding.is_none()
                && effective.hotkey.as_deref() == Some(FALLBACK_PRIMARY)
                && keys.hotkey != FALLBACK_PRIMARY);
        let records = effective.hotkey.is_some() || effective.binding.is_some();
        Self::Unusable {
            key,
            reason,
            shortcut,
            using: (replaced && records).then_some(effective),
            lost_rows: report.rows.len(),
            unreadable_rows: report.unreadable_rows,
        }
    }
}

#[derive(Default)]
struct Current(Mutex<Option<ShortcutStatus>>);

/// Record `status` and push it to the UI when it changed. Emitted under the
/// lock so listeners see updates in order.
pub(crate) fn publish<R: Runtime>(app: &AppHandle<R>, status: ShortcutStatus) {
    app.manage(Current::default());
    let current = app.state::<Current>();
    let mut current = current.0.lock().unwrap_or_else(|e| e.into_inner());
    if current.as_ref() == Some(&status) {
        return;
    }
    *current = Some(status.clone());
    let _ = app.emit(SHORTCUT_STATUS_CHANGED, status);
}

#[tauri::command]
pub fn get_shortcut_status<R: Runtime>(app: AppHandle<R>) -> ShortcutStatus {
    app.try_state::<Current>()
        .and_then(|current| current.0.lock().unwrap_or_else(|e| e.into_inner()).clone())
        .unwrap_or(ShortcutStatus::Usable)
}
