//! One-time startup migration of a stale onboarding recording shortcut.

use tauri::{AppHandle, Runtime};
use tauri_plugin_store::StoreExt;

use crate::commands::shortcuts::{load_shortcut_settings, FALLBACK_PRIMARY, SHORTCUT_BINDINGS_KEY};
use crate::RecordingMode;

const MIGRATED_KEY: &str = "stale_onboarding_primary_migrated";

/// Runs at startup before the first rebuild. Loading the bindings persists
/// their compatibility repairs, which rebuilds no longer do. Older builds could
/// leave `onboarding-primary-hold` enabled after a combo hotkey was saved; the
/// combo is authoritative, so that binding is disabled once. Completion is
/// recorded so later launches never rewrite it; a failed save is rolled back
/// and retried next launch.
pub fn migrate_stale_onboarding_primary<R: Runtime>(app: &AppHandle<R>) {
    let Ok(store) = app.store("settings") else {
        log::warn!("keytrigger: stale primary migration skipped: settings store unavailable");
        return;
    };
    let Ok(mut settings) = load_shortcut_settings(app) else {
        log::warn!("keytrigger: stale primary migration skipped: shortcut bindings unreadable");
        return;
    };
    if store
        .get(MIGRATED_KEY)
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
    {
        return;
    }
    let hotkey = store
        .get("hotkey")
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| FALLBACK_PRIMARY.to_string());
    let (_, stale_id) = super::plan_engine_bindings(
        &settings.bindings,
        &hotkey,
        RecordingMode::Toggle,
        false,
        None,
        false,
    );

    let original_bindings = store.get(SHORTCUT_BINDINGS_KEY);
    if let Some(id) = &stale_id {
        for binding in settings.bindings.iter_mut().filter(|b| &b.id == id) {
            binding.enabled = false;
        }
        match serde_json::to_value(&settings) {
            Ok(value) => store.set(SHORTCUT_BINDINGS_KEY, value),
            Err(_) => {
                log::warn!(
                    "keytrigger: stale primary migration skipped: bindings not serializable"
                );
                return;
            }
        }
    }
    store.set(MIGRATED_KEY, serde_json::Value::Bool(true));
    if store.save().is_err() {
        store.delete(MIGRATED_KEY);
        if let Some(value) = original_bindings {
            store.set(SHORTCUT_BINDINGS_KEY, value);
        }
        log::warn!("keytrigger: failed to persist stale primary migration; retrying next launch");
        return;
    }
    if let Some(id) = stale_id {
        log::info!(
            "keytrigger: disabled stale bare-modifier primary '{}' — combo hotkey is authoritative",
            id
        );
    }
}
