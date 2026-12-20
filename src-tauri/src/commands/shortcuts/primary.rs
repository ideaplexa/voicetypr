use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};
use tauri_plugin_store::StoreExt;

use crate::commands::key_normalizer::{
    normalize_shortcut_keys, validate_key_combination_allowing_safe_single_key,
};
use crate::AppState;

use super::lifecycle::rebuild_after_shortcut_save;
use super::model::{
    ModifierKind, ModifierSpec, ShortcutAction, ShortcutBinding, ShortcutSettings, ShortcutTrigger,
    SideKind, TriggerKind,
};
use super::storage::load_shortcut_settings;

/// Two-key default for new installs. Not Alt+Space on Windows: once the hook
/// swallows Space, the app sees a lone Alt tap and opens its menu bar.
#[cfg(target_os = "windows")]
pub(crate) const FALLBACK_PRIMARY: &str = "Control+Space";
#[cfg(not(target_os = "windows"))]
pub(crate) const FALLBACK_PRIMARY: &str = "Alt+Space";

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrimaryShortcutKind {
    Combo,
    BareModifier,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrimaryShortcutMode {
    Hold,
    Toggle,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SetPrimaryRecordingShortcutRequest {
    pub kind: PrimaryShortcutKind,
    /// Combo accelerator, or a native modifier in `modifier:side` form.
    pub value: String,
    pub mode: PrimaryShortcutMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EffectivePrimaryShortcut {
    pub hotkey: Option<String>,
    pub binding: Option<ShortcutBinding>,
    pub mode: &'static str,
}

/// The lone-modifier row that records when no combo is authoritative, with its
/// index: the onboarding row first, then any other installable one.
fn active_native_primary(bindings: &[ShortcutBinding]) -> Option<(usize, &ShortcutBinding)> {
    let eligible = |(_, binding): &(usize, &ShortcutBinding)| {
        crate::trigger::mapping::records_as_lone_modifier(binding)
    };
    bindings
        .iter()
        .enumerate()
        .filter(eligible)
        .find(|(_, binding)| crate::trigger::mapping::is_onboarding_primary_id(&binding.id))
        .or_else(|| bindings.iter().enumerate().find(eligible))
}

/// Index of the row `effective_primary` shows as the primary, if a row is shown.
fn effective_primary_index(hotkey: &str, bindings: &[ShortcutBinding]) -> Option<usize> {
    if crate::trigger::mapping::combo_is_authoritative(hotkey) {
        return None;
    }
    active_native_primary(bindings).map(|(index, _)| index)
}

pub(crate) fn effective_primary(
    hotkey: &str,
    recording_mode: &str,
    bindings: &[ShortcutBinding],
) -> EffectivePrimaryShortcut {
    if crate::trigger::mapping::combo_is_authoritative(hotkey) {
        return EffectivePrimaryShortcut {
            hotkey: Some(hotkey.to_string()),
            binding: None,
            mode: if recording_mode == "push_to_talk" {
                "hold"
            } else {
                "toggle"
            },
        };
    }
    if let Some((_, binding)) = active_native_primary(bindings) {
        return EffectivePrimaryShortcut {
            hotkey: None,
            binding: Some(binding.clone()),
            mode: if binding.action == ShortcutAction::HoldToRecord {
                "hold"
            } else {
                "toggle"
            },
        };
    }
    EffectivePrimaryShortcut {
        hotkey: crate::trigger::mapping::fallback_primary_allowed(hotkey, bindings)
            .then(|| FALLBACK_PRIMARY.to_string()),
        binding: None,
        mode: if recording_mode == "push_to_talk" {
            "hold"
        } else {
            "toggle"
        },
    }
}

#[tauri::command]
pub fn get_effective_primary_shortcut(app: AppHandle) -> Result<EffectivePrimaryShortcut, String> {
    let store = app.store("settings").map_err(|e| e.to_string())?;
    let hotkey = store
        .get("hotkey")
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| FALLBACK_PRIMARY.to_string());
    let mode = store
        .get("recording_mode")
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "toggle".to_string());
    let bindings = load_shortcut_settings(&app)?;
    Ok(effective_primary(&hotkey, &mode, &bindings.bindings))
}

fn parse_modifier(value: &str) -> Result<ModifierSpec, String> {
    let (modifier, side) = value.split_once(':').ok_or("Invalid bare modifier")?;
    let modifier = match modifier {
        "alt" => ModifierKind::Alt,
        "control" => ModifierKind::Control,
        "meta" => ModifierKind::Meta,
        "shift" => ModifierKind::Shift,
        _ => return Err("Invalid bare modifier".to_string()),
    };
    let side = match side {
        "left" => SideKind::Left,
        "right" => SideKind::Right,
        "either" => SideKind::Either,
        _ => return Err("Invalid modifier side".to_string()),
    };
    Ok(ModifierSpec { modifier, side })
}

pub(super) fn replace_primary(
    hotkey: &str,
    settings: &ShortcutSettings,
    request: &SetPrimaryRecordingShortcutRequest,
) -> Result<(String, String, ShortcutSettings), String> {
    let captured_index = effective_primary_index(hotkey, &settings.bindings);
    let mut next = settings.clone();
    if let Some(binding) = captured_index.and_then(|index| next.bindings.get_mut(index)) {
        binding.enabled = false;
    }
    // Rows the notice reported as lost are turned off; it said so.
    for binding in &mut next.bindings {
        if binding.enabled && crate::trigger::validity::row_lost(binding).is_some() {
            binding.enabled = false;
        }
    }
    // The mode is always the one requested: what the editor shows is what is saved.
    let mode = match request.mode {
        PrimaryShortcutMode::Hold => "push_to_talk",
        PrimaryShortcutMode::Toggle => "toggle",
    };
    match request.kind {
        PrimaryShortcutKind::Combo => {
            let normalized = normalize_shortcut_keys(&request.value);
            if normalized.is_empty() || normalized.len() > 100 {
                return Err("Invalid shortcut format".to_string());
            }
            validate_key_combination_allowing_safe_single_key(&normalized)?;
            crate::trigger::validity::persisted_shortcut_status(
                crate::trigger::validity::StoredShortcut::Combo(&normalized),
            )
            .map_err(|unusable| unusable.refusal().to_string())?;
            Ok((normalized, mode.to_string(), next))
        }
        PrimaryShortcutKind::BareModifier => {
            let modifier = parse_modifier(&request.value)?;
            // Reuse the intended record, including one disabled by a previous combo.
            let reuse = captured_index.or_else(|| {
                next.bindings.iter().position(|b| {
                    crate::trigger::mapping::is_onboarding_primary_id(&b.id)
                        && matches!(
                            b.action,
                            ShortcutAction::HoldToRecord | ShortcutAction::ToggleRecording
                        )
                        && matches!(
                            b.trigger_kind,
                            TriggerKind::ModifierHold | TriggerKind::IsolatedTap
                        )
                })
            });
            // Dispatch resolves an id to its first installed row, so the written
            // row keeps its id only while no other row shares it.
            let unique_id = |index: usize| {
                let id = next.bindings[index].id.trim();
                (!next
                    .bindings
                    .iter()
                    .enumerate()
                    .any(|(other, binding)| other != index && binding.id.trim() == id))
                .then(|| next.bindings[index].id.clone())
            };
            let id = reuse.and_then(unique_id).unwrap_or_else(|| {
                let mut id = crate::trigger::mapping::ONBOARDING_PRIMARY_ID.to_string();
                let mut suffix = 2;
                while next.bindings.iter().any(|binding| binding.id.trim() == id) {
                    id = format!(
                        "{}-{suffix}",
                        crate::trigger::mapping::ONBOARDING_PRIMARY_ID
                    );
                    suffix += 1;
                }
                id
            });
            let binding = ShortcutBinding {
                id: id.clone(),
                action: if matches!(request.mode, PrimaryShortcutMode::Hold) {
                    ShortcutAction::HoldToRecord
                } else {
                    ShortcutAction::ToggleRecording
                },
                shortcut: String::new(),
                trigger: if matches!(request.mode, PrimaryShortcutMode::Hold) {
                    ShortcutTrigger::Hold
                } else {
                    ShortcutTrigger::Pressed
                },
                enabled: true,
                allow_risky_combo: false,
                trigger_kind: if matches!(request.mode, PrimaryShortcutMode::Hold) {
                    TriggerKind::ModifierHold
                } else {
                    TriggerKind::IsolatedTap
                },
                modifier: Some(modifier),
            };
            match reuse {
                Some(index) => next.bindings[index] = binding,
                None => next.bindings.push(binding),
            }
            Ok((String::new(), mode.to_string(), next))
        }
    }
}

/// Synchronize the recording guard from the successfully persisted mode.
pub(crate) fn sync_runtime_recording_mode(state: &AppState, mode: &str) {
    let recording_mode = match mode {
        "push_to_talk" => crate::RecordingMode::PushToTalk,
        _ => crate::RecordingMode::Toggle,
    };
    if let Ok(mut mode_guard) = state.recording_mode.lock() {
        *mode_guard = recording_mode;
        log::info!("Recording mode updated to: {:?}", recording_mode);
    }
}

/// The recording keys after choosing `request` as the primary: the one fix for
/// every stored shortcut that can't record. A separate push-to-talk key that
/// can't record is turned off, since the new primary records in its place,
/// and stored rows this version can't read are removed.
pub(crate) fn next_primary_keys(
    saved: &crate::trigger::policy::RecordingKeys,
    request: &SetPrimaryRecordingShortcutRequest,
) -> Result<crate::trigger::policy::RecordingKeys, String> {
    let (hotkey, recording_mode, bindings) = replace_primary(
        &saved.hotkey,
        &ShortcutSettings {
            bindings: saved.bindings.clone(),
        },
        request,
    )?;
    let ptt_records = saved.ptt_hotkey.as_deref().is_some_and(|ptt| {
        crate::trigger::validity::persisted_shortcut_status(
            crate::trigger::validity::StoredShortcut::Combo(ptt),
        )
        .is_ok()
    });
    Ok(crate::trigger::policy::RecordingKeys {
        hotkey,
        recording_mode,
        use_different_ptt_key: saved.use_different_ptt_key && ptt_records,
        bindings: bindings.bindings,
        unreadable_rows: 0,
        ..saved.clone()
    })
}

#[tauri::command]
pub async fn set_primary_recording_shortcut(
    app: AppHandle,
    request: SetPrimaryRecordingShortcutRequest,
) -> Result<EffectivePrimaryShortcut, String> {
    let primary = save_primary_recording_shortcut(&app, &request)?;
    if let Err(error) = crate::commands::settings::update_tray_menu(app.clone()).await {
        log::warn!("Failed to update tray menu after primary shortcut change: {error}");
    }
    let _ = app.emit("shortcut-settings-changed", ());
    Ok(primary)
}

/// Saves `request` as the primary and applies it: the save and the engine
/// rebuild of [`set_primary_recording_shortcut`].
pub(crate) fn save_primary_recording_shortcut<
    R: crate::commands::recording_runtime::RecordingRuntime,
>(
    app: &AppHandle<R>,
    request: &SetPrimaryRecordingShortcutRequest,
) -> Result<EffectivePrimaryShortcut, String> {
    let written = crate::trigger::policy::write_recording_keys(app, |saved| {
        next_primary_keys(saved, request)
    })?;
    rebuild_after_shortcut_save(app);
    Ok(effective_primary(
        &written.hotkey,
        &written.recording_mode,
        &written.bindings,
    ))
}
