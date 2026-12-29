use super::*;

#[test]
fn persisted_primary_mode_updates_the_recording_guard() {
    let state = AppState::new();
    *state.recording_mode.lock().unwrap() = crate::RecordingMode::PushToTalk;
    sync_runtime_recording_mode(&state, "toggle");
    assert_eq!(
        *state.recording_mode.lock().unwrap(),
        crate::RecordingMode::Toggle
    );
    sync_runtime_recording_mode(&state, "push_to_talk");
    assert_eq!(
        *state.recording_mode.lock().unwrap(),
        crate::RecordingMode::PushToTalk
    );
}

fn bare(id: &str, action: ShortcutAction, enabled: bool) -> ShortcutBinding {
    ShortcutBinding {
        id: id.into(),
        action,
        shortcut: String::new(),
        trigger: if action == ShortcutAction::HoldToRecord {
            ShortcutTrigger::Hold
        } else {
            ShortcutTrigger::Pressed
        },
        enabled,
        allow_risky_combo: false,
        trigger_kind: if action == ShortcutAction::HoldToRecord {
            TriggerKind::ModifierHold
        } else {
            TriggerKind::IsolatedTap
        },
        modifier: Some(ModifierSpec {
            modifier: ModifierKind::Alt,
            side: SideKind::Left,
        }),
    }
}
fn request(
    kind: PrimaryShortcutKind,
    value: &str,
    mode: PrimaryShortcutMode,
) -> SetPrimaryRecordingShortcutRequest {
    SetPrimaryRecordingShortcutRequest {
        kind,
        value: value.into(),
        mode,
    }
}
/// Settings' "Use suggested shortcut" after the user flips Hold to talk off:
/// the saved mode follows the switch, not the lone modifier being replaced.
#[test]
fn combo_replacing_a_native_hold_saves_the_requested_mode() {
    let settings = ShortcutSettings {
        bindings: vec![bare(
            "onboarding-primary-hold",
            ShortcutAction::HoldToRecord,
            true,
        )],
    };
    assert_eq!(
        effective_primary("", "toggle", &settings.bindings).mode,
        "hold"
    );
    let (hotkey, mode, next) = replace_primary(
        "",
        &settings,
        &request(
            PrimaryShortcutKind::Combo,
            "CommandOrControl+Space",
            PrimaryShortcutMode::Toggle,
        ),
    )
    .unwrap();
    assert_eq!(hotkey, "CommandOrControl+Space");
    assert_eq!(mode, "toggle");
    assert!(!next.bindings[0].enabled);
}
/// The same save with the switch left on keeps hold, as Settings did before.
#[test]
fn combo_replacing_a_native_hold_keeps_hold_when_hold_is_requested() {
    let settings = ShortcutSettings {
        bindings: vec![bare(
            "onboarding-primary-hold",
            ShortcutAction::HoldToRecord,
            true,
        )],
    };
    let (_, mode, _) = replace_primary(
        "",
        &settings,
        &request(
            PrimaryShortcutKind::Combo,
            "CommandOrControl+Space",
            PrimaryShortcutMode::Hold,
        ),
    )
    .unwrap();
    assert_eq!(mode, "push_to_talk");
}
#[test]
fn combo_replacement_disables_only_captured_primary() {
    let settings = ShortcutSettings {
        bindings: vec![
            bare("A", ShortcutAction::HoldToRecord, true),
            bare("B", ShortcutAction::ToggleRecording, true),
            ShortcutBinding {
                id: "cancel".into(),
                action: ShortcutAction::CancelRecording,
                shortcut: "Escape".into(),
                trigger: ShortcutTrigger::Pressed,
                enabled: true,
                allow_risky_combo: false,
                trigger_kind: TriggerKind::Combo,
                modifier: None,
            },
        ],
    };
    let (_, _, next) = replace_primary(
        "",
        &settings,
        &request(
            PrimaryShortcutKind::Combo,
            "CommandOrControl+Space",
            PrimaryShortcutMode::Hold,
        ),
    )
    .unwrap();
    assert!(!next.bindings[0].enabled);
    assert!(next.bindings[1].enabled);
    assert!(next.bindings[2].enabled);
}
#[test]
fn bare_combo_bare_round_trip_reuses_id() {
    let empty = ShortcutSettings::default();
    let (_, _, first) = replace_primary(
        "",
        &empty,
        &request(
            PrimaryShortcutKind::BareModifier,
            "alt:left",
            PrimaryShortcutMode::Hold,
        ),
    )
    .unwrap();
    let (_, _, combo) = replace_primary(
        "",
        &first,
        &request(
            PrimaryShortcutKind::Combo,
            "CommandOrControl+Space",
            PrimaryShortcutMode::Hold,
        ),
    )
    .unwrap();
    let (_, _, second) = replace_primary(
        "CommandOrControl+Space",
        &combo,
        &request(
            PrimaryShortcutKind::BareModifier,
            "alt:right",
            PrimaryShortcutMode::Toggle,
        ),
    )
    .unwrap();
    assert_eq!(second.bindings.len(), 1);
    assert_eq!(second.bindings[0].id, "onboarding-primary-hold");
    assert_eq!(second.bindings[0].modifier.unwrap().side, SideKind::Right);
    assert!(second.bindings[0].enabled);
}
#[test]
fn empty_and_disabled_only_resolve_backend_fallback() {
    for bindings in [
        vec![],
        vec![bare(
            "onboarding-primary-hold",
            ShortcutAction::HoldToRecord,
            false,
        )],
    ] {
        let effective = effective_primary("", "toggle", &bindings);
        assert_eq!(effective.hotkey.as_deref(), Some(FALLBACK_PRIMARY));
        assert!(effective.binding.is_none());
    }
}

/// A custom combo listed first shares the onboarding id. Saving a combo or
/// a lone modifier as the primary changes only the shown modifier row.
#[test]
fn primary_saves_change_only_the_shown_row_when_an_unrelated_row_shares_its_id() {
    let custom = ShortcutBinding {
        id: "onboarding-primary-hold".into(),
        action: ShortcutAction::OpenDashboard,
        shortcut: "CommandOrControl+Shift+O".into(),
        trigger: ShortcutTrigger::Pressed,
        enabled: true,
        allow_risky_combo: false,
        trigger_kind: TriggerKind::Combo,
        modifier: None,
    };
    let settings = ShortcutSettings {
        bindings: vec![
            custom.clone(),
            bare(
                "onboarding-primary-hold",
                ShortcutAction::HoldToRecord,
                true,
            ),
        ],
    };

    let (_, _, combo) = replace_primary(
        "",
        &settings,
        &request(
            PrimaryShortcutKind::Combo,
            "CommandOrControl+Space",
            PrimaryShortcutMode::Hold,
        ),
    )
    .unwrap();
    assert_eq!(combo.bindings.len(), 2);
    assert_eq!(combo.bindings[0], custom);
    assert!(!combo.bindings[1].enabled);

    let (_, _, lone) = replace_primary(
        "",
        &settings,
        &request(
            PrimaryShortcutKind::BareModifier,
            "alt:right",
            PrimaryShortcutMode::Toggle,
        ),
    )
    .unwrap();
    assert_eq!(lone.bindings.len(), 2);
    assert_eq!(lone.bindings[0], custom);
    assert_eq!(lone.bindings[1].trigger_kind, TriggerKind::IsolatedTap);
    assert_eq!(lone.bindings[1].modifier.unwrap().side, SideKind::Right);
    assert!(lone.bindings[1].enabled);
    assert_records_on_dispatch(&lone, 1);

    let (_, _, reenabled) = replace_primary(
        "CommandOrControl+Space",
        &combo,
        &request(
            PrimaryShortcutKind::BareModifier,
            "alt:left",
            PrimaryShortcutMode::Hold,
        ),
    )
    .unwrap();
    assert_eq!(reenabled.bindings.len(), 2);
    assert_eq!(reenabled.bindings[0], custom);
    assert!(reenabled.bindings[1].enabled);
    assert_records_on_dispatch(&reenabled, 1);

    let mut padded = bare(
        "onboarding-primary-hold",
        ShortcutAction::HoldToRecord,
        true,
    );
    padded.id = " onboarding-primary-hold ".into();
    let (_, _, saved) = replace_primary(
        "",
        &ShortcutSettings {
            bindings: vec![custom.clone(), padded],
        },
        &request(
            PrimaryShortcutKind::BareModifier,
            "alt:right",
            PrimaryShortcutMode::Hold,
        ),
    )
    .unwrap();
    assert_eq!(saved.bindings[0], custom);
    assert_ne!(saved.bindings[1].id.trim(), custom.id);
    assert_records_on_dispatch(&saved, 1);
}

/// Dispatch looks an id up by its first match; the saved modifier's id must
/// resolve to that row's recording action.
fn assert_records_on_dispatch(settings: &ShortcutSettings, row: usize) {
    let id = &settings.bindings[row].id;
    let dispatched = settings
        .bindings
        .iter()
        .find(|binding| binding.enabled && &binding.id == id)
        .unwrap();
    assert!(crate::trigger::mapping::is_onboarding_primary_id(id));
    assert!(matches!(
        dispatched.action,
        ShortcutAction::HoldToRecord | ShortcutAction::ToggleRecording
    ));
    assert_eq!(dispatched, &settings.bindings[row]);
}

#[test]
fn hybrid_round_trips_combo_and_compatible_bare_hold_row() {
    let (hotkey, mode, settings) = replace_primary(
        "Alt+Space",
        &ShortcutSettings::default(),
        &request(
            PrimaryShortcutKind::BareModifier,
            "alt:right",
            PrimaryShortcutMode::Hybrid,
        ),
    )
    .unwrap();
    assert_eq!(mode, "hybrid");
    let stored: ShortcutSettings =
        serde_json::from_value(serde_json::to_value(settings).unwrap()).unwrap();
    assert_eq!(stored.bindings[0].action, ShortcutAction::HoldToRecord);
    assert_eq!(
        effective_primary(&hotkey, &mode, &stored.bindings).mode,
        "hybrid"
    );
    let (combo, mode, settings) = replace_primary(
        &hotkey,
        &stored,
        &request(
            PrimaryShortcutKind::Combo,
            "Control+Space",
            PrimaryShortcutMode::Hybrid,
        ),
    )
    .unwrap();
    assert!(!settings.bindings[0].enabled);
    assert_eq!(
        effective_primary(&combo, &mode, &settings.bindings).mode,
        "hybrid"
    );
    let state = AppState::new();
    sync_runtime_recording_mode(&state, &mode);
    assert_eq!(
        *state.recording_mode.lock().unwrap(),
        crate::RecordingMode::Hybrid
    );
}
