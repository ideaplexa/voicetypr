//! Startup repair of a stale onboarding recording shortcut.

use tauri::{AppHandle, Runtime};

use crate::commands::shortcuts::load_shortcut_settings;
use crate::trigger::policy::{disable_stale_onboarding_binding, read_recording_keys};
use crate::RecordingMode;

/// Runs on every launch before the first rebuild; rebuilds never write the
/// store. Loading the bindings persists their compatibility repairs. A combo
/// hotkey the engine can install is authoritative, so an enabled
/// `onboarding-primary-hold` left beside it (by an older build or an
/// interrupted combo write) is disabled on disk. The hotkey resolves as rebuild
/// resolves it: an explicit empty string means a modifier owns recording and
/// nothing changes; an absent or non-string value means the default combo,
/// which is authoritative; a combo that cannot install keeps the modifier.
/// Only the exact row the planner matched is disabled, under the recording-keys
/// writer lock. Idempotent: with nothing stale it writes nothing. A failed save
/// is rolled back and retried at the next launch.
pub fn migrate_stale_onboarding_primary<R: Runtime>(app: &AppHandle<R>) {
    if load_shortcut_settings(app).is_err() {
        log::warn!("keytrigger: stale primary migration skipped: shortcut bindings unreadable");
        return;
    }
    let Ok(keys) = read_recording_keys(app) else {
        log::warn!("keytrigger: stale primary migration skipped: recording keys unreadable");
        return;
    };
    let (_, stale_index) = super::plan_engine_bindings(
        &keys.bindings,
        &keys.hotkey,
        RecordingMode::Toggle,
        false,
        None,
        false,
    );
    let Some(planned) = stale_index.and_then(|index| keys.bindings.get(index)) else {
        return;
    };
    match disable_stale_onboarding_binding(app, planned) {
        Ok(true) => log::info!(
            "keytrigger: disabled stale bare-modifier primary '{}' — combo hotkey is authoritative",
            planned.id
        ),
        Ok(false) => {}
        Err(_) => log::warn!(
            "keytrigger: failed to persist stale primary migration; retrying next launch"
        ),
    }
}
