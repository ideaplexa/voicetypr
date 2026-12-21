use super::{
    bindings_needing_release, engine_id, escape_cancel_eligible, plan_engine_bindings,
    stale_primary_candidate,
};
use crate::commands::shortcuts::{
    ModifierKind, ModifierSpec, ShortcutAction, ShortcutBinding, ShortcutTrigger, SideKind,
    TriggerKind,
};
use crate::trigger::EngineBinding;
use crate::{RecordingMode, RecordingState};

#[test]
fn complete_installed_bindings_never_consume_escape() {
    for mode in [RecordingMode::Toggle, RecordingMode::PushToTalk] {
        for state in [
            RecordingState::Starting,
            RecordingState::Recording,
            RecordingState::Stopping,
            RecordingState::Transcribing,
        ] {
            let (bindings, _) = plan_engine_bindings(
                &[],
                "Alt+Space",
                mode,
                true,
                Some("Control+Space"),
                escape_cancel_eligible(state),
            );
            let mut triggers: Vec<_> = bindings
                .iter()
                .filter(|b| b.enabled && super::mapping::is_engine_kind(b))
                .filter_map(|b| super::installed_trigger(b).map(|t| (b.id.clone(), t)))
                .collect();
            assert!(triggers.iter().any(|(id, _)| id == "escape-cancel"));
            triggers.push((
                "island-escape-observer".into(),
                super::island_escape_trigger(),
            ));
            let consume = keytrigger::ConsumeSet::from_bindings(&triggers);
            assert!(!consume.consumes(
                keytrigger::KeySpec::Named(keytrigger::NamedKey::Escape),
                keytrigger::ModSet::empty()
            ));
        }
    }
}
#[test]
fn a_hold_key_equal_to_the_primary_is_not_bound_twice() {
    let (bindings, _) = plan_engine_bindings(
        &[],
        "Alt+Space",
        RecordingMode::PushToTalk,
        true,
        Some("alt+space"),
        false,
    );
    assert!(bindings.iter().any(|b| b.id == "primary"));
    assert!(!bindings.iter().any(|b| b.id == "ptt"));
}
#[test]
fn island_escape_is_observed_without_consuming_target_app_keys() {
    let trigger = super::island_escape_trigger();
    let consume =
        keytrigger::ConsumeSet::from_bindings(&[("island-escape-observer".into(), trigger)]);
    assert!(!consume.consumes(
        keytrigger::KeySpec::Named(keytrigger::NamedKey::Escape),
        keytrigger::ModSet::empty()
    ));
}
#[test]
fn escape_cancel_is_eligible_during_starting_and_recording() {
    assert!(escape_cancel_eligible(RecordingState::Starting));
    assert!(escape_cancel_eligible(RecordingState::Recording));
    assert!(!escape_cancel_eligible(RecordingState::Idle));
    assert!(escape_cancel_eligible(RecordingState::Stopping));
    assert!(escape_cancel_eligible(RecordingState::Transcribing));

    let (starting_bindings, _) = plan_engine_bindings(
        &[],
        "CommandOrControl+Space",
        RecordingMode::Toggle,
        false,
        None,
        escape_cancel_eligible(RecordingState::Starting),
    );
    assert!(starting_bindings.iter().any(|binding| {
        binding.id == "escape-cancel" && binding.action == ShortcutAction::CancelRecording
    }));
}

fn binding(id: &str, action: ShortcutAction, trigger: ShortcutTrigger) -> EngineBinding {
    EngineBinding {
        id: id.to_string(),
        engine_id: id.to_string(),
        action,
        trigger,
        key: f13(),
    }
}

fn f13() -> keytrigger::Trigger {
    keytrigger::Trigger::SingleKey {
        key: keytrigger::KeySpec::Named(keytrigger::NamedKey::F13),
    }
}

#[test]
fn a_binding_moved_to_another_key_under_the_same_id_is_released() {
    let old = vec![binding(
        "hold",
        ShortcutAction::HoldToRecord,
        ShortcutTrigger::Hold,
    )];
    let moved = vec![EngineBinding {
        engine_id: "hold#9".into(),
        key: keytrigger::Trigger::SingleKey {
            key: keytrigger::KeySpec::Named(keytrigger::NamedKey::F14),
        },
        ..old[0].clone()
    }];
    assert_eq!(bindings_needing_release(&old, &moved).len(), 1);
    assert!(bindings_needing_release(&old, &old).is_empty());
}

#[test]
fn a_hold_binding_gets_a_new_engine_id_only_when_it_changes() {
    let row = crate::commands::shortcuts::ShortcutBinding {
        id: "hold".into(),
        action: ShortcutAction::HoldToRecord,
        shortcut: String::new(),
        trigger: ShortcutTrigger::Hold,
        enabled: true,
        allow_risky_combo: false,
        trigger_kind: crate::commands::shortcuts::TriggerKind::Combo,
        modifier: None,
    };
    let first = engine_id(&[], &row, f13());
    assert_ne!(first, "hold");
    let old = vec![EngineBinding {
        engine_id: first.clone(),
        ..binding("hold", ShortcutAction::HoldToRecord, ShortcutTrigger::Hold)
    }];
    assert_eq!(engine_id(&old, &row, f13()), first);
    let f14 = keytrigger::Trigger::SingleKey {
        key: keytrigger::KeySpec::Named(keytrigger::NamedKey::F14),
    };
    assert_ne!(engine_id(&old, &row, f14), first);
    let toggle = crate::commands::shortcuts::ShortcutBinding {
        id: "open".into(),
        action: ShortcutAction::OpenDashboard,
        trigger: ShortcutTrigger::Pressed,
        ..row
    };
    assert_eq!(engine_id(&old, &toggle, f13()), "open");
}

/// Fix E: a stable id (`primary`) that persists but flips its action/trigger
/// when recording mode changes must be treated as needing a synthetic
/// `Released`, carried out with the OLD binding so it routes through the old
/// hold/PTT handler and recording is not left stuck.
#[test]
fn fix_e_changed_action_or_trigger_marks_for_release() {
    let old = vec![binding(
        "primary",
        ShortcutAction::HoldToRecord,
        ShortcutTrigger::Hold,
    )];
    let new = vec![binding(
        "primary",
        ShortcutAction::ToggleRecording,
        ShortcutTrigger::Pressed,
    )];
    let needs = bindings_needing_release(&old, &new);
    assert_eq!(needs.len(), 1, "a changed persistent id must be released");
    assert_eq!(needs[0].id, "primary");
    // The release must carry the OLD action/trigger to hit the old handler.
    assert_eq!(needs[0].action, ShortcutAction::HoldToRecord);
    assert_eq!(needs[0].trigger, ShortcutTrigger::Hold);
}

#[test]
fn fix_e_unchanged_persistent_id_is_not_released() {
    let old = vec![binding(
        "primary",
        ShortcutAction::ToggleRecording,
        ShortcutTrigger::Pressed,
    )];
    let new = vec![binding(
        "primary",
        ShortcutAction::ToggleRecording,
        ShortcutTrigger::Pressed,
    )];
    assert!(bindings_needing_release(&old, &new).is_empty());
}

/// A genuinely removed id (e.g. escape-cancel when recording stops) must
/// still be released — Fix E broadens the release path, it does not replace it.
#[test]
fn fix_e_removed_id_is_still_released() {
    let old = vec![binding(
        "escape-cancel",
        ShortcutAction::CancelRecording,
        ShortcutTrigger::Pressed,
    )];
    let new: Vec<EngineBinding> = vec![];
    let needs = bindings_needing_release(&old, &new);
    assert_eq!(needs.len(), 1);
    assert_eq!(needs[0].id, "escape-cancel");
}

#[test]
fn fix_e_action_only_change_marks_for_release() {
    // Same trigger, different action — still a changed binding.
    let old = vec![binding(
        "x",
        ShortcutAction::HoldToRecord,
        ShortcutTrigger::Hold,
    )];
    let new = vec![binding(
        "x",
        ShortcutAction::ToggleRecording,
        ShortcutTrigger::Hold,
    )];
    assert_eq!(bindings_needing_release(&old, &new).len(), 1);
}

#[test]
fn fix_e_trigger_only_change_marks_for_release() {
    // Same action, different trigger — still a changed binding.
    let old = vec![binding(
        "x",
        ShortcutAction::ToggleRecording,
        ShortcutTrigger::Pressed,
    )];
    let new = vec![binding(
        "x",
        ShortcutAction::ToggleRecording,
        ShortcutTrigger::Hold,
    )];
    assert_eq!(bindings_needing_release(&old, &new).len(), 1);
}

fn modifier_hold_binding(id: &str) -> ShortcutBinding {
    ShortcutBinding {
        id: id.to_string(),
        action: ShortcutAction::HoldToRecord,
        shortcut: String::new(),
        trigger: ShortcutTrigger::Hold,
        enabled: true,
        allow_risky_combo: false,
        trigger_kind: TriggerKind::ModifierHold,
        modifier: Some(ModifierSpec {
            modifier: ModifierKind::Alt,
            side: SideKind::Right,
        }),
    }
}

/// Issue A: on upgrade a saved combo hotkey must arm even when a stale
/// enabled bare-modifier recording primary is present. The stale primary is
/// flagged for a durable disable and removed from the runtime rebuild; the
/// combo `primary` is synthesized from settings.hotkey.
#[test]
fn nonempty_hotkey_disables_stale_bare_primary_and_synthesizes_combo() {
    let stale = modifier_hold_binding("onboarding-primary-hold");
    let (bindings, stale_id) = plan_engine_bindings(
        &[stale],
        "CommandOrControl+Space",
        RecordingMode::Toggle,
        false,
        None,
        false,
    );

    assert_eq!(stale_id, Some(0), "the onboarding-primary-hold row");
    assert!(
        !bindings.iter().any(|b| b.id == "onboarding-primary-hold"),
        "stale bare primary must not be installed"
    );

    let primary = bindings
        .iter()
        .find(|b| b.id == "primary")
        .expect("combo primary must be synthesized when hotkey is non-empty");
    assert_eq!(primary.trigger_kind, TriggerKind::Combo);
    assert_eq!(primary.shortcut, "CommandOrControl+Space");
    assert!(primary.enabled);
}

fn isolated_tap_binding(id: &str) -> ShortcutBinding {
    ShortcutBinding {
        id: id.to_string(),
        action: ShortcutAction::ToggleRecording,
        shortcut: String::new(),
        trigger: ShortcutTrigger::Pressed,
        enabled: true,
        allow_risky_combo: false,
        trigger_kind: TriggerKind::IsolatedTap,
        modifier: Some(ModifierSpec {
            modifier: ModifierKind::Alt,
            side: SideKind::Right,
        }),
    }
}

/// Issue A migration also covers an `IsolatedTap` stale primary
/// (`stale_primary_candidate` matches both ModifierHold and IsolatedTap):
/// a non-empty combo hotkey disables the tap primary and synthesizes the combo.
#[test]
fn nonempty_hotkey_disables_stale_isolated_tap_primary() {
    let stale = isolated_tap_binding("onboarding-primary-hold");
    let (bindings, stale_id) = plan_engine_bindings(
        &[stale],
        "CommandOrControl+Space",
        RecordingMode::Toggle,
        false,
        None,
        false,
    );

    assert_eq!(stale_id, Some(0), "the onboarding-primary-hold row");
    assert!(
        !bindings.iter().any(|b| b.id == "onboarding-primary-hold"),
        "stale isolated-tap primary must not be installed"
    );
    assert!(
        bindings
            .iter()
            .any(|b| b.id == "primary" && b.trigger_kind == TriggerKind::Combo),
        "combo primary must be synthesized over a stale isolated-tap primary"
    );
}

/// Empty hotkey + a valid bare-modifier primary: the bare primary owns
/// recording, no combo is synthesized, and nothing is migrated (unchanged
/// behavior).
#[test]
fn empty_hotkey_with_bare_primary_synthesizes_no_combo() {
    let bare = modifier_hold_binding("onboarding-primary-hold");
    let (bindings, stale_id) =
        plan_engine_bindings(&[bare], "", RecordingMode::Toggle, false, None, false);

    assert!(
        stale_id.is_none(),
        "empty hotkey must not trigger migration"
    );
    assert!(
        bindings
            .iter()
            .any(|b| b.id == "onboarding-primary-hold" && b.enabled),
        "bare primary must stay enabled"
    );
    assert!(
        !bindings.iter().any(|b| b.id == "primary"),
        "no combo primary when a bare primary owns recording"
    );
}

/// A non-empty combo hotkey with both the stale primary and an extra
/// user-added bare-modifier shortcut: only the single primary candidate is
/// disabled; the additional shortcut is preserved and stays enabled.
#[test]
fn additional_bare_modifier_shortcut_is_not_disabled() {
    let stale = modifier_hold_binding("onboarding-primary-hold");
    let mut extra = modifier_hold_binding("my-extra-mod");
    extra.modifier = Some(ModifierSpec {
        modifier: ModifierKind::Control,
        side: SideKind::Left,
    });
    let (bindings, stale_id) = plan_engine_bindings(
        &[stale, extra],
        "CommandOrControl+Space",
        RecordingMode::Toggle,
        false,
        None,
        false,
    );

    assert_eq!(stale_id, Some(0), "the onboarding-primary-hold row");
    let extra_installed = bindings
        .iter()
        .find(|b| b.id == "my-extra-mod")
        .expect("additional bare-modifier shortcut must stay installed");
    assert!(
        extra_installed.enabled,
        "additional shortcut must stay enabled"
    );
    assert!(bindings
        .iter()
        .any(|b| b.id == "primary" && b.trigger_kind == TriggerKind::Combo));
    assert!(!bindings.iter().any(|b| b.id == "onboarding-primary-hold"));
    let mut persisted = vec![
        modifier_hold_binding("onboarding-primary-hold"),
        modifier_hold_binding("my-extra-mod"),
    ];
    persisted[0].enabled = false;
    let (_, repeated_stale_id) = plan_engine_bindings(
        &persisted,
        "CommandOrControl+Space",
        RecordingMode::Toggle,
        false,
        None,
        false,
    );
    assert_eq!(
        repeated_stale_id, None,
        "later rebuilds must preserve the additional binding"
    );
}

/// Without the onboarding-owned id, no candidate is migrated. A rebuild
/// must not consume arbitrary additional recording bindings.
#[test]
fn repeated_rebuild_does_not_disable_additional_bindings() {
    let first = modifier_hold_binding("legacy-hold");
    let mut second = modifier_hold_binding("legacy-hold-2");
    second.modifier = Some(ModifierSpec {
        modifier: ModifierKind::Control,
        side: SideKind::Left,
    });
    let (bindings, stale_id) = plan_engine_bindings(
        &[first, second],
        "CommandOrControl+Space",
        RecordingMode::Toggle,
        false,
        None,
        false,
    );

    assert_eq!(stale_id, None);
    assert!(bindings.iter().any(|b| b.id == "legacy-hold" && b.enabled));
    assert!(bindings
        .iter()
        .any(|b| b.id == "legacy-hold-2" && b.enabled));
    assert!(bindings
        .iter()
        .any(|b| b.id == "primary" && b.trigger_kind == TriggerKind::Combo));
}

/// `stale_primary_candidate` is a pure no-op for an empty hotkey even when a
/// bare-modifier recording binding exists.
#[test]
fn stale_primary_candidate_returns_none_for_empty_hotkey() {
    let onboarding = modifier_hold_binding("onboarding-primary-hold");
    assert_eq!(stale_primary_candidate(&[(0, &onboarding)], ""), None);
    assert_eq!(
        stale_primary_candidate(&[(0, &onboarding)], "   "),
        None,
        "whitespace-only hotkey is treated as empty"
    );
}
