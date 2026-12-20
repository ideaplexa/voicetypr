use tauri::{AppHandle, Emitter};
use tauri_plugin_store::StoreExt;

use super::model::{ShortcutAction, ShortcutBinding, ShortcutSettings};

pub(crate) const SHORTCUT_BINDINGS_KEY: &str = "shortcut_bindings";
const RETIRED_FORMATTING_SHORTCUTS_NOTICE_KEY: &str = "retired_formatting_shortcuts_notice_shown";

/// Reads the bindings and persists any legacy migration. The migration write
/// runs under the recording-keys writer lock and re-reads inside it, so it can't
/// overwrite a save made in between. It never asks the rule: it keeps the user's
/// keys and only changes their stored shape.
pub(crate) fn load_shortcut_settings<R: tauri::Runtime>(
    app: &AppHandle<R>,
) -> Result<ShortcutSettings, String> {
    let (settings, should_notice) =
        crate::trigger::policy::with_recording_keys_lock(|| migrate_stored_shortcut_settings(app))?;
    if should_notice {
        let message = "Formatting-mode shortcuts were retired.";
        crate::outcome::present(
            app,
            crate::outcome::Scope::Session,
            crate::outcome::Outcome::Changed(crate::outcome::Changed::ShortcutsRetired),
        );
        let _ = app.emit("shortcut-bindings-retired", message);
    }
    Ok(settings)
}

/// How many stored shortcut rows this version cannot read.
pub(crate) fn stored_unreadable_rows<R: tauri::Runtime>(app: &AppHandle<R>) -> usize {
    app.store("settings")
        .ok()
        .and_then(|store| store.get(SHORTCUT_BINDINGS_KEY))
        .and_then(|value| decode_shortcut_settings_value(value).ok())
        .map_or(0, |loaded| loaded.unreadable_rows)
}

/// Reads the bindings without writing anything, for callers that already hold
/// the recording-keys writer lock.
pub(crate) fn read_shortcut_settings<R: tauri::Runtime>(
    app: &AppHandle<R>,
) -> Result<ShortcutSettings, String> {
    let store = app.store("settings").map_err(|e| e.to_string())?;
    match store.get(SHORTCUT_BINDINGS_KEY) {
        Some(value) => Ok(decode_shortcut_settings_value(value)?.settings),
        None => Ok(ShortcutSettings::default()),
    }
}

fn migrate_stored_shortcut_settings<R: tauri::Runtime>(
    app: &AppHandle<R>,
) -> Result<(ShortcutSettings, bool), String> {
    let store = app.store("settings").map_err(|e| e.to_string())?;
    let Some(value) = store.get(SHORTCUT_BINDINGS_KEY) else {
        return Ok((ShortcutSettings::default(), false));
    };
    let loaded = decode_shortcut_settings_value(value)?;
    let should_notice = loaded.dropped_unknown_actions
        && !store
            .get(RETIRED_FORMATTING_SHORTCUTS_NOTICE_KEY)
            .and_then(|value| value.as_bool())
            .unwrap_or(false);

    if loaded.migrated_tap_bindings || loaded.dropped_unknown_actions {
        let stored = store.get(SHORTCUT_BINDINGS_KEY);
        store.set(
            SHORTCUT_BINDINGS_KEY,
            stored_shortcut_value(&loaded.settings, stored.as_ref())?,
        );
    }
    if should_notice {
        store.set(
            RETIRED_FORMATTING_SHORTCUTS_NOTICE_KEY,
            serde_json::Value::Bool(true),
        );
    }
    if loaded.migrated_tap_bindings || loaded.dropped_unknown_actions || should_notice {
        store.save().map_err(|e| e.to_string())?;
    }
    Ok((loaded.settings, should_notice))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LoadedShortcutSettings {
    pub settings: ShortcutSettings,
    pub migrated_tap_bindings: bool,
    pub dropped_unknown_actions: bool,
    /// Stored rows this version cannot read; left out so the rest still record.
    pub unreadable_rows: usize,
}

pub(crate) fn decode_shortcut_settings_value(
    mut raw: serde_json::Value,
) -> Result<LoadedShortcutSettings, String> {
    let migrated_tap_bindings = migrate_legacy_tap_bindings(&mut raw);
    let rows = if raw.is_array() {
        raw.as_array()
    } else {
        raw.get("bindings").and_then(serde_json::Value::as_array)
    };
    let mut unreadable_rows = 0;
    let mut settings = match rows {
        Some(rows) => ShortcutSettings {
            bindings: rows
                .iter()
                .filter_map(|row| {
                    let binding = serde_json::from_value::<ShortcutBinding>(row.clone()).ok();
                    unreadable_rows += usize::from(binding.is_none());
                    binding
                })
                .collect(),
        },
        None => serde_json::from_value(raw).unwrap_or_else(|_| {
            unreadable_rows = 1;
            ShortcutSettings::default()
        }),
    };
    let original_len = settings.bindings.len();
    settings
        .bindings
        .retain(|binding| binding.action != ShortcutAction::Unknown);
    let dropped_unknown_actions = settings.bindings.len() != original_len;

    Ok(LoadedShortcutSettings {
        settings,
        migrated_tap_bindings,
        dropped_unknown_actions,
        unreadable_rows,
    })
}

/// `settings` as stored, keeping every row of `stored` this version cannot
/// read exactly as it was, so writing the list never deletes them.
pub(crate) fn stored_shortcut_value(
    settings: &ShortcutSettings,
    stored: Option<&serde_json::Value>,
) -> Result<serde_json::Value, String> {
    let mut value = serde_json::to_value(settings)
        .map_err(|e| format!("Failed to serialize shortcut settings: {e}"))?;
    let rows = match stored {
        None => None,
        Some(stored) => Some(
            if stored.is_array() {
                stored.as_array()
            } else {
                stored.get("bindings").and_then(serde_json::Value::as_array)
            }
            .ok_or_else(|| {
                "Your saved shortcuts can't be read by this version. Choose a shortcut to replace them."
                    .to_string()
            })?,
        ),
    };
    let unreadable = rows.into_iter().flatten().filter(|row| {
        decode_shortcut_settings_value(serde_json::json!([row]))
            .is_ok_and(|loaded| loaded.unreadable_rows == 1)
    });
    if let Some(bindings) = value
        .get_mut("bindings")
        .and_then(serde_json::Value::as_array_mut)
    {
        bindings.extend(unreadable.cloned());
    }
    Ok(value)
}

/// The stored shortcut list with only `enabled` turned off on the row the decoder
/// lists at `decoded_index`. Every other byte of the stored value is kept.
pub(crate) fn disable_stored_binding(
    mut raw: serde_json::Value,
    decoded_index: usize,
) -> Option<serde_json::Value> {
    let rows = if raw.is_array() {
        raw.as_array_mut()?
    } else {
        raw.get_mut("bindings")?.as_array_mut()?
    };
    let raw_index = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| {
            decode_shortcut_settings_value(serde_json::json!([row]))
                .is_ok_and(|loaded| loaded.settings.bindings.len() == 1)
        })
        .nth(decoded_index)?
        .0;
    rows[raw_index]
        .as_object_mut()?
        .insert("enabled".to_string(), serde_json::Value::Bool(false));
    Some(raw)
}

fn migrate_legacy_tap_bindings(value: &mut serde_json::Value) -> bool {
    let Some(bindings) = (if value.is_array() {
        value.as_array_mut()
    } else {
        value
            .get_mut("bindings")
            .and_then(serde_json::Value::as_array_mut)
    }) else {
        return false;
    };

    let mut changed = false;
    for binding in bindings {
        let Some(object) = binding.as_object_mut() else {
            continue;
        };

        if object
            .get("trigger_kind")
            .and_then(serde_json::Value::as_str)
            == Some(concat!("double", "_tap"))
        {
            object.insert(
                "trigger_kind".to_string(),
                serde_json::Value::String("isolated_tap".to_string()),
            );
            changed = true;
        }
        if object.remove(concat!("double", "_tap_ms")).is_some() {
            changed = true;
        }
    }

    changed
}
