use std::collections::HashMap;

use crate::commands::key_normalizer::{
    is_single_key_shortcut, normalize_shortcut_keys, validate_key_combination,
    validate_key_combination_allowing_safe_single_key,
};

use super::model::{
    ExistingShortcutStrings, ShortcutAction, ShortcutBinding, ShortcutSettings, ShortcutTrigger,
    TriggerKind,
};

pub const MAX_SINGLE_KEY_BINDINGS: usize = 5;

#[cfg(test)]
pub fn normalized_custom_shortcut_conflict(
    normalized_shortcut: &str,
    settings: &ShortcutSettings,
) -> Option<String> {
    settings
        .bindings
        .iter()
        .filter(|binding| binding.enabled)
        .find(|binding| normalize_shortcut_keys(&binding.shortcut) == normalized_shortcut)
        .map(|binding| binding.id.clone())
}

#[cfg(test)]
pub fn validate_shortcut_settings(
    settings: ShortcutSettings,
    existing: &ExistingShortcutStrings,
) -> Result<ShortcutSettings, String> {
    prepare_shortcut_settings(settings, existing, &[])
        .map(|prepared| ShortcutSettings { bindings: prepared })
}

/// Like [`validate_shortcut_settings`], where `unchanged[i]` marks the i-th
/// known-action row as saved exactly as before: two such rows on one key were
/// both saved already, so they don't block saving something else.
pub(crate) fn validate_shortcut_settings_keeping(
    settings: ShortcutSettings,
    existing: &ExistingShortcutStrings,
    unchanged: &[bool],
) -> Result<ShortcutSettings, String> {
    prepare_shortcut_settings(settings, existing, unchanged)
        .map(|prepared| ShortcutSettings { bindings: prepared })
}

fn prepare_shortcut_settings(
    settings: ShortcutSettings,
    existing: &ExistingShortcutStrings,
    unchanged: &[bool],
) -> Result<Vec<ShortcutBinding>, String> {
    let mut seen_enabled = HashMap::new();
    let primary = existing
        .primary_hotkey
        .as_deref()
        .map(normalize_shortcut_keys)
        .filter(|value| !value.is_empty())
        .map(|value| trigger_dedup_key(&value));
    let ptt = existing
        .ptt_hotkey
        .as_deref()
        .map(normalize_shortcut_keys)
        .filter(|value| !value.is_empty())
        .map(|value| trigger_dedup_key(&value));

    // The primary recording hotkey and the push-to-talk hotkey must not resolve
    // to the SAME physical trigger. The retired OS shortcut registrar rejected
    // this; without the check engine_host would synthesize both a `primary` and a
    // `ptt` binding for one keypress. Compared on the resolved trigger, not the
    // raw string.
    if let (Some(primary_key), Some(ptt_key)) = (&primary, &ptt) {
        if primary_key == ptt_key {
            return Err("The recording hotkey and the push-to-talk hotkey are the \
                        same. Choose a different push-to-talk key."
                .to_string());
        }
    }

    let mut prepared = Vec::with_capacity(settings.bindings.len());
    let mut single_keys = 0;
    let mut new_single_keys = 0;
    for binding in settings.bindings {
        if binding.action == ShortcutAction::Unknown {
            continue;
        }
        let kept = unchanged.get(prepared.len()).copied().unwrap_or(false);
        // Counted as it will be stored: a kept row keeps its original spelling.
        let stored_shortcut = if kept {
            binding.shortcut.clone()
        } else {
            binding.shortcut.trim().to_string()
        };

        let sanitized = ShortcutBinding {
            id: binding.id.trim().to_string(),
            shortcut: binding.shortcut.trim().to_string(),
            ..binding
        };

        if sanitized.action == ShortcutAction::CommandMode
            && crate::trigger::mapping::to_trigger(&sanitized).is_none()
        {
            return Err("Command Mode requires a pressed key combination".into());
        }
        if sanitized.enabled {
            prepare_enabled_shortcut(
                &sanitized,
                &stored_shortcut,
                primary.as_deref(),
                ptt.as_deref(),
                &mut seen_enabled,
                kept,
            )?;
            if !stored_shortcut.is_empty()
                && is_single_key_shortcut(&normalize_shortcut_keys(&stored_shortcut))
            {
                single_keys += 1;
                if !kept {
                    new_single_keys += 1;
                }
            }
        }
        prepared.push(sanitized);
    }

    // Rows saved before the limit existed stay as they are; only a new or
    // changed single key is refused while the list is over the limit.
    if new_single_keys > 0 && single_keys > MAX_SINGLE_KEY_BINDINGS {
        return Err(format!(
            "You can set at most {} single-key shortcuts -- you have {}. \
             Disable or remove some single-key bindings.",
            MAX_SINGLE_KEY_BINDINGS, single_keys
        ));
    }

    Ok(prepared)
}

/// Canonical dedup/collision key for a NORMALIZED shortcut string, resolved
/// through the engine's `parse_combo` so platform-equivalent combos compare
/// equal (e.g. on Windows `CommandOrControl+A` and `Control+A` both resolve to
/// the same Control+A trigger). Falls back to the normalized string for inputs
/// the engine cannot parse. `ModSet` is a `u8` bitset so the trigger's `Debug`
/// is a stable canonical key.
fn trigger_dedup_key(normalized: &str) -> String {
    match crate::trigger::mapping::parse_combo(normalized) {
        Ok(trigger) => format!("{:?}", trigger),
        Err(_) => normalized.to_string(),
    }
}

/// `stored_shortcut` is the spelling that will be stored, which a kept row keeps
/// untrimmed; clashes are judged on it, since that is the key the engine installs.
fn prepare_enabled_shortcut(
    binding: &ShortcutBinding,
    stored_shortcut: &str,
    primary: Option<&str>,
    ptt: Option<&str>,
    seen_enabled: &mut HashMap<String, bool>,
    kept: bool,
) -> Result<(), String> {
    if binding.trigger_kind != TriggerKind::Combo {
        if !kept {
            crate::trigger::mapping::validate(binding)?;
        }
        return Ok(());
    }

    // A row saved exactly as before keeps working as it does; only its clash
    // with what changes now (the primary, push-to-talk or another row) counts.
    if !kept {
        validate_enabled_binding(binding)?;
        crate::trigger::mapping::validate(binding)?;
    }

    let normalized = normalize_shortcut_keys(stored_shortcut);
    // Dedup/collision on the RESOLVED trigger, not the raw string: on Windows
    // `CommandOrControl+A` and `Control+A` are distinct strings that parse_combo
    // collapses to one trigger, so a string compare would let both fire at once.
    let dedup_key = trigger_dedup_key(&normalized);

    if primary == Some(dedup_key.as_str()) {
        return Err(format!(
            "Shortcut '{}' duplicates the primary recording hotkey",
            binding.shortcut
        ));
    }
    if ptt == Some(dedup_key.as_str()) {
        return Err(format!(
            "Shortcut '{}' duplicates the push-to-talk hotkey",
            binding.shortcut
        ));
    }
    if let Some(seen_kept) = seen_enabled.insert(dedup_key, kept) {
        if kept && seen_kept {
            return Ok(());
        }
        return Err(format!(
            "Duplicate enabled shortcut binding: {}",
            binding.shortcut
        ));
    }

    if normalized == "Escape" && !kept {
        return Err("Escape is reserved for recording cancellation".to_string());
    }

    Ok(())
}

fn validate_enabled_binding(binding: &ShortcutBinding) -> Result<(), String> {
    if binding.id.is_empty() {
        return Err("Shortcut binding id is required".to_string());
    }
    if binding.shortcut.is_empty() || binding.shortcut.len() > 100 {
        return Err(format!("Invalid shortcut for binding '{}'", binding.id));
    }

    validate_trigger_matches_action(binding)?;

    let normalized = normalize_shortcut_keys(&binding.shortcut);
    if allows_single_key(binding) {
        validate_key_combination_allowing_safe_single_key(&normalized)?;
    } else {
        validate_key_combination(&normalized)?;
    }

    Ok(())
}

fn validate_trigger_matches_action(binding: &ShortcutBinding) -> Result<(), String> {
    match (binding.action, binding.trigger) {
        (ShortcutAction::HoldToRecord, ShortcutTrigger::Hold) => Ok(()),
        (ShortcutAction::HoldToRecord, ShortcutTrigger::Pressed) => {
            Err("Hold-to-record shortcuts must use the hold trigger".to_string())
        }
        (_, ShortcutTrigger::Pressed) => Ok(()),
        (_, ShortcutTrigger::Hold) => {
            Err("Only hold-to-record shortcuts can use the hold trigger".to_string())
        }
    }
}

fn allows_single_key(binding: &ShortcutBinding) -> bool {
    binding.allow_risky_combo
}
