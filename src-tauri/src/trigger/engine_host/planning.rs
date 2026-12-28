use crate::commands::shortcuts::{ShortcutAction, ShortcutBinding, ShortcutTrigger, TriggerKind};
use crate::trigger::mapping;
use crate::RecordingMode;

/// Pure decision core for [`super::rebuild_engine_bindings`]. Given the persisted
/// bindings and runtime state, returns:
///   * the final engine binding list to install, and
///   * the index in `persisted` of the onboarding-owned stale bare-modifier
///     primary row to persist-disable, or `None`.
///
/// When the combo `hotkey` is non-empty and installable it is authoritative: the combo
/// `primary` always wins, and a stale enabled bare-modifier recording binding
/// (left by an older migration) is repaired by removing that single primary
/// candidate row from this rebuild and flagging it for persistence. When `hotkey`
/// is empty, a remaining bare-modifier primary owns recording and no combo is
/// synthesized (default-combo fallback otherwise). Other bare-modifier bindings
/// the user added as additional shortcuts are never touched.
///
/// Pure (no app handle) so the migration decision can be unit-tested directly.
pub(super) fn plan_engine_bindings(
    persisted: &[ShortcutBinding],
    hotkey: &str,
    recording_mode: RecordingMode,
    use_different_ptt_key: bool,
    ptt_hotkey: Option<&str>,
    escape_cancel_active: bool,
) -> (Vec<ShortcutBinding>, Option<usize>) {
    // Persisted bindings may predate current validation rules; the update/save
    // path rejects them, but at startup we read straight from the store. Skip
    // any enabled binding `persisted_shortcut_status` rejects so it is not
    // installed (the rebuild reports them once). At minimum this excludes a
    // custom combo that resolves to bare `SingleKey(Escape)`, reserved for the
    // synthesized `escape-cancel`. The synthesized escape-cancel/primary/ptt
    // ids are appended below and bypass this gate.
    let installable: Vec<(usize, &ShortcutBinding)> = persisted
        .iter()
        .enumerate()
        .filter(|(_, binding)| {
            if !binding.enabled {
                return false;
            }
            crate::trigger::validity::binding_is_usable(binding)
        })
        .collect();

    // Issue A: a non-empty combo hotkey makes the combo `primary` authoritative.
    // A stale enabled bare-modifier recording binding left by an older migration
    // would otherwise suppress combo synthesis below; repair it by removing the
    // onboarding-owned primary from this rebuild and flagging that exact row
    // for a durable disable. Additional bare-modifier shortcuts are preserved.
    let stale_index = stale_primary_candidate(&installable, hotkey);
    let mut bindings: Vec<ShortcutBinding> = installable
        .into_iter()
        .filter(|(index, _)| Some(*index) != stale_index)
        .map(|(_, binding)| binding.clone())
        .collect();

    // Synthesize the combo `primary` when the combo owns recording. A set
    // combo the engine can install always wins (the repair above removed the
    // stale bare-modifier row). Otherwise a remaining bare-modifier primary owns
    // recording and we synthesize no combo, or we fall back to the default
    // combo so the user always has a way to start recording.
    let combo_owns_primary = mapping::combo_is_authoritative(hotkey);
    let has_bare_modifier_primary = bindings.iter().any(mapping::records_as_lone_modifier);
    let fallback_allowed = mapping::fallback_primary_allowed(hotkey, persisted);
    if !combo_owns_primary && !has_bare_modifier_primary && !fallback_allowed {
        log::warn!(
            "keytrigger: no recording shortcut installed: reason=fallback_taken_by_custom_binding"
        );
    }
    if combo_owns_primary || (!has_bare_modifier_primary && fallback_allowed) {
        // Default-combo fallback: if the stored hotkey is empty/blank and there
        // is no bare-modifier primary either, the user would otherwise be left
        // with NO way to start recording by hotkey. The retired
        // global-shortcut startup fell back to this same default for that
        // inconsistent state.
        let combo_hotkey = if combo_owns_primary {
            hotkey.to_string()
        } else {
            crate::commands::shortcuts::FALLBACK_PRIMARY.to_string()
        };
        let hold_to_record = recording_mode != RecordingMode::Toggle;
        bindings.push(ShortcutBinding {
            id: "primary".to_string(),
            action: if recording_mode == RecordingMode::Hybrid {
                ShortcutAction::HybridRecording
            } else if hold_to_record {
                ShortcutAction::HoldToRecord
            } else {
                ShortcutAction::ToggleRecording
            },
            shortcut: combo_hotkey,
            trigger: if hold_to_record {
                ShortcutTrigger::Hold
            } else {
                ShortcutTrigger::Pressed
            },
            enabled: true,
            allow_risky_combo: false,
            trigger_kind: TriggerKind::Combo,
            modifier: None,
        });
    }

    // Only the effective primary gets Hybrid semantics. Additional holds stay holds.
    if !combo_owns_primary && recording_mode == RecordingMode::Hybrid {
        if let Some((index, _)) = crate::commands::shortcuts::active_native_primary(&bindings) {
            let primary = &mut bindings[index];
            primary.action = ShortcutAction::HybridRecording;
            primary.trigger = ShortcutTrigger::Hold;
            primary.trigger_kind = TriggerKind::ModifierHold;
        }
    }

    if recording_mode == RecordingMode::PushToTalk && use_different_ptt_key {
        if let Some(ptt_hotkey) = ptt_hotkey.filter(|value| !value.trim().is_empty()) {
            let usable = crate::trigger::validity::persisted_shortcut_status(
                crate::trigger::validity::StoredShortcut::Combo(ptt_hotkey),
            )
            .is_ok();
            // A hold key equal to the primary is just the primary (already Hold).
            let same_as_primary = bindings.iter().any(|binding| {
                binding.id == "primary"
                    && crate::trigger::mapping::same_shortcut(&binding.shortcut, ptt_hotkey)
            });
            if usable && !same_as_primary {
                bindings.push(ShortcutBinding {
                    id: "ptt".to_string(),
                    action: ShortcutAction::HoldToRecord,
                    shortcut: ptt_hotkey.to_string(),
                    trigger: ShortcutTrigger::Hold,
                    enabled: true,
                    allow_risky_combo: false,
                    trigger_kind: TriggerKind::Combo,
                    modifier: None,
                });
            }
        } else {
            log::warn!(
                "keytrigger: push-to-talk is set to use a different PTT key, but ptt_hotkey is empty — PTT will not arm"
            );
        }
    }

    if escape_cancel_active {
        bindings.push(ShortcutBinding {
            id: "escape-cancel".to_string(),
            action: ShortcutAction::CancelRecording,
            shortcut: "Escape".to_string(),
            trigger: ShortcutTrigger::Pressed,
            enabled: true,
            allow_risky_combo: true,
            trigger_kind: TriggerKind::Combo,
            modifier: None,
        });
    }

    (bindings, stale_index)
}

/// Identify only the onboarding-owned stale primary. Once it is disabled,
/// subsequent rebuilds return `None` even if additional recording bindings
/// remain enabled. A stored combo the engine cannot install is not
/// authoritative, so the modifier is kept. Pure (no app state).
pub(super) fn stale_primary_candidate(
    installable: &[(usize, &ShortcutBinding)],
    hotkey: &str,
) -> Option<usize> {
    if !mapping::combo_is_authoritative(hotkey) {
        return None;
    }
    let is_primary_candidate = |b: &ShortcutBinding| {
        b.enabled
            && matches!(
                b.action,
                ShortcutAction::HoldToRecord | ShortcutAction::ToggleRecording
            )
            && matches!(
                b.trigger_kind,
                TriggerKind::ModifierHold | TriggerKind::IsolatedTap
            )
    };
    // Only the onboarding-owned primary is migrated. Once disabled, later
    // rebuilds must never consume an additional user recording shortcut.
    installable
        .iter()
        .find(|(_, b)| mapping::is_onboarding_primary_id(&b.id) && is_primary_candidate(b))
        .map(|(index, _)| *index)
}
