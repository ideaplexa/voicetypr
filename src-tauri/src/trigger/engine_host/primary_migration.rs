//! Startup repair of a stale onboarding recording shortcut.

use tauri::{AppHandle, Runtime};
use tauri_plugin_store::StoreExt;

use crate::commands::shortcuts::{load_shortcut_settings, FALLBACK_PRIMARY, SHORTCUT_BINDINGS_KEY};
use crate::RecordingMode;

/// Runs on every launch before the first rebuild; rebuilds never write the
/// store. Loading the bindings persists their compatibility repairs. A combo
/// hotkey the engine can install is authoritative, so an enabled
/// `onboarding-primary-hold` left beside it (by an older build or an
/// interrupted combo write) is disabled on disk. The hotkey resolves as rebuild
/// resolves it: an explicit empty string means a modifier owns recording and
/// nothing changes; an absent or non-string value means the default combo,
/// which is authoritative; a combo that cannot install keeps the modifier.
/// Idempotent: with nothing stale it writes nothing. A failed save is rolled
/// back and retried at the next launch.
pub fn migrate_stale_onboarding_primary<R: Runtime>(app: &AppHandle<R>) {
    let Ok(store) = app.store("settings") else {
        log::warn!("keytrigger: stale primary migration skipped: settings store unavailable");
        return;
    };
    let Ok(mut settings) = load_shortcut_settings(app) else {
        log::warn!("keytrigger: stale primary migration skipped: shortcut bindings unreadable");
        return;
    };
    let hotkey = store
        .get("hotkey")
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| FALLBACK_PRIMARY.to_string());
    let (_, stale_index) = super::plan_engine_bindings(
        &settings.bindings,
        &hotkey,
        RecordingMode::Toggle,
        false,
        None,
        false,
    );
    let Some(stale) = stale_index.and_then(|index| settings.bindings.get_mut(index)) else {
        return;
    };
    stale.enabled = false;
    let id = stale.id.clone();
    let Ok(value) = serde_json::to_value(&settings) else {
        log::warn!("keytrigger: stale primary migration skipped: bindings not serializable");
        return;
    };
    let original_bindings = store.get(SHORTCUT_BINDINGS_KEY);
    store.set(SHORTCUT_BINDINGS_KEY, value);
    if store.save().is_err() {
        match original_bindings {
            Some(original) => store.set(SHORTCUT_BINDINGS_KEY, original),
            None => {
                store.delete(SHORTCUT_BINDINGS_KEY);
            }
        }
        log::warn!("keytrigger: failed to persist stale primary migration; retrying next launch");
        return;
    }
    log::info!(
        "keytrigger: disabled stale bare-modifier primary '{}' — combo hotkey is authoritative",
        id
    );
}
