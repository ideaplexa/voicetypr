//! Characterization of how the stored recording shortcut is resolved and
//! installed. Pins today's behaviour before the shortcut storage is reshaped.

use super::{plan_engine_bindings, rebuild_engine_bindings};
use crate::commands::shortcuts::{
    effective_primary, load_shortcut_settings, ModifierKind, ModifierSpec, ShortcutAction,
    ShortcutBinding, ShortcutSettings, ShortcutTrigger, SideKind, TriggerKind, FALLBACK_PRIMARY,
};
use crate::{AppState, RecordingMode};
use tauri::Manager;
use tauri_plugin_store::StoreExt;

const ONBOARDING: &str = "onboarding-primary-hold";
const EXTRA: &str = "my-extra-mod";
const COMBO: &str = "CommandOrControl+Shift+Space";

fn lone_modifier(id: &str, action: ShortcutAction, modifier: ModifierKind) -> ShortcutBinding {
    let hold = action == ShortcutAction::HoldToRecord;
    ShortcutBinding {
        id: id.to_string(),
        action,
        shortcut: String::new(),
        trigger: if hold {
            ShortcutTrigger::Hold
        } else {
            ShortcutTrigger::Pressed
        },
        enabled: true,
        allow_risky_combo: false,
        trigger_kind: if hold {
            TriggerKind::ModifierHold
        } else {
            TriggerKind::IsolatedTap
        },
        modifier: Some(ModifierSpec {
            modifier,
            side: SideKind::Right,
        }),
    }
}

fn onboarding(action: ShortcutAction, enabled: bool) -> ShortcutBinding {
    ShortcutBinding {
        enabled,
        ..lone_modifier(ONBOARDING, action, ModifierKind::Alt)
    }
}

fn extra() -> ShortcutBinding {
    lone_modifier(EXTRA, ShortcutAction::HoldToRecord, ModifierKind::Control)
}

fn app(dir: &std::path::Path) -> tauri::App<tauri::test::MockRuntime> {
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = dir.to_str().unwrap().to_string();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .build(context)
        .unwrap();
    app.manage(AppState::new());
    app
}

fn store_shortcuts(
    app: &tauri::App<tauri::test::MockRuntime>,
    hotkey: &str,
    bindings: Vec<ShortcutBinding>,
) {
    let store = app.store("settings").unwrap();
    store.set("hotkey", serde_json::json!(hotkey));
    store.set("recording_mode", serde_json::json!("toggle"));
    store.set(
        "shortcut_bindings",
        serde_json::to_value(ShortcutSettings { bindings }).unwrap(),
    );
}

fn installed_ids(app: &tauri::App<tauri::test::MockRuntime>) -> Vec<String> {
    app.state::<AppState>()
        .engine_bindings
        .lock()
        .unwrap()
        .iter()
        .map(|binding| binding.id.clone())
        .collect()
}

fn stored(app: &tauri::App<tauri::test::MockRuntime>, id: &str) -> ShortcutBinding {
    load_shortcut_settings(app.handle())
        .unwrap()
        .bindings
        .into_iter()
        .find(|binding| binding.id == id)
        .unwrap()
}

fn assert_combo_and_extra_installed(app: &tauri::App<tauri::test::MockRuntime>) {
    let installed = installed_ids(app);
    assert!(installed.contains(&"primary".to_string()));
    assert!(installed.contains(&EXTRA.to_string()));
    assert!(!installed.contains(&ONBOARDING.to_string()));
}

#[test]
fn rebuild_persist_disables_the_onboarding_primary_when_a_combo_is_stored() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    store_shortcuts(
        &app,
        COMBO,
        vec![onboarding(ShortcutAction::HoldToRecord, true), extra()],
    );

    rebuild_engine_bindings(app.handle());

    assert!(!stored(&app, ONBOARDING).enabled);
    assert!(stored(&app, EXTRA).enabled);
    assert_combo_and_extra_installed(&app);
}

#[test]
fn rebuild_repair_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    {
        let app = app(dir.path());
        store_shortcuts(
            &app,
            COMBO,
            vec![onboarding(ShortcutAction::HoldToRecord, true)],
        );
        rebuild_engine_bindings(app.handle());
    }

    let reopened = app(dir.path());
    assert!(!stored(&reopened, ONBOARDING).enabled);
}

#[test]
fn rebuild_does_not_persist_legacy_binding_repairs() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let legacy = serde_json::json!({ "bindings": [{
        "id": "legacy-tap",
        "action": "toggle_recording",
        "shortcut": "",
        "trigger": "pressed",
        "enabled": true,
        "allow_risky_combo": false,
        "trigger_kind": concat!("double", "_tap"),
        "modifier": { "modifier": "alt", "side": "right" }
    }]});
    store_shortcuts(&app, COMBO, vec![]);
    let store = app.store("settings").unwrap();
    store.set("shortcut_bindings", legacy.clone());

    rebuild_engine_bindings(app.handle());

    assert_eq!(store.get("shortcut_bindings"), Some(legacy));
    assert!(installed_ids(&app).contains(&"legacy-tap".to_string()));
}

#[test]
fn rebuild_redisables_a_recreated_row_and_leaves_settled_bindings_equal() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    store_shortcuts(
        &app,
        COMBO,
        vec![onboarding(ShortcutAction::HoldToRecord, true)],
    );
    rebuild_engine_bindings(app.handle());
    assert!(!stored(&app, ONBOARDING).enabled);

    store_shortcuts(
        &app,
        COMBO,
        vec![onboarding(ShortcutAction::HoldToRecord, true)],
    );
    rebuild_engine_bindings(app.handle());
    assert!(!stored(&app, ONBOARDING).enabled);

    let settled = app.store("settings").unwrap().get("shortcut_bindings");
    rebuild_engine_bindings(app.handle());
    assert_eq!(
        app.store("settings").unwrap().get("shortcut_bindings"),
        settled
    );
}

#[test]
fn rebuild_keeps_a_lone_modifier_primary_until_a_combo_is_stored() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    store_shortcuts(
        &app,
        "",
        vec![onboarding(ShortcutAction::HoldToRecord, true)],
    );
    rebuild_engine_bindings(app.handle());
    assert!(stored(&app, ONBOARDING).enabled);

    app.store("settings")
        .unwrap()
        .set("hotkey", serde_json::json!(COMBO));
    rebuild_engine_bindings(app.handle());

    assert!(!stored(&app, ONBOARDING).enabled);
}

/// With a duplicate id only the exact row the planner chose is left out and
/// disabled; a custom combo that shares the id stays installed and enabled.
#[test]
fn rebuild_repairs_only_the_selected_row_of_a_duplicate_id() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let custom_combo = ShortcutBinding {
        id: ONBOARDING.to_string(),
        action: ShortcutAction::OpenDashboard,
        shortcut: "CommandOrControl+Shift+O".to_string(),
        trigger: ShortcutTrigger::Pressed,
        enabled: true,
        allow_risky_combo: false,
        trigger_kind: TriggerKind::Combo,
        modifier: None,
    };
    store_shortcuts(
        &app,
        COMBO,
        vec![
            onboarding(ShortcutAction::HoldToRecord, true),
            custom_combo.clone(),
        ],
    );

    rebuild_engine_bindings(app.handle());

    let rows = load_shortcut_settings(app.handle()).unwrap().bindings;
    assert_eq!(rows.len(), 2);
    assert!(!rows[0].enabled);
    assert_eq!(rows[0].trigger_kind, TriggerKind::ModifierHold);
    assert_eq!(rows[1], custom_combo);
    let installed = app
        .state::<AppState>()
        .engine_bindings
        .lock()
        .unwrap()
        .clone();
    assert!(installed
        .iter()
        .any(|b| b.id == ONBOARDING && b.action == ShortcutAction::OpenDashboard));
    assert!(!installed
        .iter()
        .any(|b| b.id == ONBOARDING && b.action == ShortcutAction::HoldToRecord));
}

/// A malformed stored combo is not authoritative: the Recording page shows the
/// modifier and the engine installs it, and the modifier stays enabled.
#[test]
fn a_combo_that_cannot_install_leaves_the_modifier_shown_installed_and_enabled() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let malformed = "CommandOrControl+NotAKey";
    let bindings = vec![onboarding(ShortcutAction::HoldToRecord, true)];
    store_shortcuts(&app, malformed, bindings.clone());

    rebuild_engine_bindings(app.handle());

    assert!(stored(&app, ONBOARDING).enabled);
    assert_eq!(installed_ids(&app), vec![ONBOARDING.to_string()]);
    let shown = effective_primary(malformed, "toggle", &bindings);
    assert!(shown.hotkey.is_none());
    assert_eq!(
        shown.binding.map(|binding| binding.id),
        Some(ONBOARDING.to_string())
    );
}

/// Only an explicit empty string means "a modifier owns recording". An absent
/// or non-string hotkey resolves to the default combo, which wins over the
/// stale modifier.
#[test]
fn rebuild_treats_an_absent_or_non_string_hotkey_as_the_default_combo() {
    for stored_hotkey in [None, Some(serde_json::json!(42))] {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path());
        store_shortcuts(
            &app,
            "",
            vec![onboarding(ShortcutAction::HoldToRecord, true)],
        );
        let store = app.store("settings").unwrap();
        match &stored_hotkey {
            Some(value) => store.set("hotkey", value.clone()),
            None => {
                store.delete("hotkey");
            }
        }

        rebuild_engine_bindings(app.handle());

        assert!(!stored(&app, ONBOARDING).enabled, "{:?}", stored_hotkey);
        assert_eq!(installed_ids(&app), vec!["primary".to_string()]);
    }
}

#[test]
fn rebuild_leaves_the_onboarding_primary_enabled_when_the_hotkey_is_empty() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    store_shortcuts(
        &app,
        "",
        vec![onboarding(ShortcutAction::HoldToRecord, true)],
    );

    rebuild_engine_bindings(app.handle());

    assert!(stored(&app, ONBOARDING).enabled);
    assert_eq!(installed_ids(&app), vec![ONBOARDING.to_string()]);
}

struct Case {
    name: &'static str,
    hotkey: Option<&'static str>,
    recording_mode: &'static str,
    bindings: Vec<ShortcutBinding>,
    shown: Shown,
    also_records: Vec<&'static str>,
}

enum Shown {
    Combo(&'static str, &'static str),
    Binding(&'static str, &'static str),
    Nothing,
}

const PASTE: &str = "paste-last";

fn paste_on_default_chord() -> ShortcutBinding {
    ShortcutBinding {
        id: PASTE.to_string(),
        action: ShortcutAction::PasteLastTranscription,
        shortcut: FALLBACK_PRIMARY.to_string(),
        trigger: ShortcutTrigger::Pressed,
        enabled: true,
        allow_risky_combo: false,
        trigger_kind: TriggerKind::Combo,
        modifier: None,
    }
}

/// What the Recording page shows (`effective_primary`) must be what the engine
/// installs (`plan_engine_bindings`). The only extra recording triggers the
/// engine installs are additional lone modifiers the user added on the
/// Shortcuts page, which are kept by design and not shown as the primary.
#[test]
fn shown_primary_matches_installed_bindings_for_every_stored_combination() {
    let hold = ShortcutAction::HoldToRecord;
    let toggle = ShortcutAction::ToggleRecording;
    let cases = vec![
        Case {
            name: "nothing stored",
            hotkey: None,
            recording_mode: "toggle",
            bindings: vec![],
            shown: Shown::Combo(FALLBACK_PRIMARY, "toggle"),
            also_records: vec![],
        },
        Case {
            name: "combo, hold",
            hotkey: Some(COMBO),
            recording_mode: "push_to_talk",
            bindings: vec![],
            shown: Shown::Combo(COMBO, "hold"),
            also_records: vec![],
        },
        Case {
            name: "combo, toggle",
            hotkey: Some(COMBO),
            recording_mode: "toggle",
            bindings: vec![],
            shown: Shown::Combo(COMBO, "toggle"),
            also_records: vec![],
        },
        Case {
            name: "empty hotkey, no binding",
            hotkey: Some(""),
            recording_mode: "push_to_talk",
            bindings: vec![],
            shown: Shown::Combo(FALLBACK_PRIMARY, "hold"),
            also_records: vec![],
        },
        Case {
            name: "empty hotkey, onboarding hold, stale toggle mode",
            hotkey: Some(""),
            recording_mode: "toggle",
            bindings: vec![onboarding(hold, true)],
            shown: Shown::Binding(ONBOARDING, "hold"),
            also_records: vec![],
        },
        Case {
            name: "empty hotkey, onboarding tap, stale hold mode",
            hotkey: Some(""),
            recording_mode: "push_to_talk",
            bindings: vec![onboarding(toggle, true)],
            shown: Shown::Binding(ONBOARDING, "toggle"),
            also_records: vec![],
        },
        Case {
            name: "empty hotkey, onboarding disabled",
            hotkey: Some(""),
            recording_mode: "toggle",
            bindings: vec![onboarding(hold, false)],
            shown: Shown::Combo(FALLBACK_PRIMARY, "toggle"),
            also_records: vec![],
        },
        Case {
            name: "empty hotkey, onboarding disabled, extra lone modifier",
            hotkey: Some(""),
            recording_mode: "toggle",
            bindings: vec![onboarding(hold, false), extra()],
            shown: Shown::Binding(EXTRA, "hold"),
            also_records: vec![],
        },
        Case {
            name: "empty hotkey, extra listed before onboarding",
            hotkey: Some(""),
            recording_mode: "toggle",
            bindings: vec![extra(), onboarding(toggle, true)],
            shown: Shown::Binding(ONBOARDING, "toggle"),
            also_records: vec![EXTRA],
        },
        Case {
            name: "combo, stale onboarding enabled",
            hotkey: Some(COMBO),
            recording_mode: "toggle",
            bindings: vec![onboarding(hold, true)],
            shown: Shown::Combo(COMBO, "toggle"),
            also_records: vec![],
        },
        Case {
            name: "combo, onboarding disabled, extra lone modifier",
            hotkey: Some(COMBO),
            recording_mode: "toggle",
            bindings: vec![onboarding(hold, false), extra()],
            shown: Shown::Combo(COMBO, "toggle"),
            also_records: vec![EXTRA],
        },
        Case {
            name: "combo, stale onboarding enabled, extra lone modifier",
            hotkey: Some(COMBO),
            recording_mode: "push_to_talk",
            bindings: vec![onboarding(toggle, true), extra()],
            shown: Shown::Combo(COMBO, "hold"),
            also_records: vec![EXTRA],
        },
        Case {
            name: "combo that cannot install, onboarding enabled",
            hotkey: Some("CommandOrControl+NotAKey"),
            recording_mode: "toggle",
            bindings: vec![onboarding(hold, true)],
            shown: Shown::Binding(ONBOARDING, "hold"),
            also_records: vec![],
        },
        Case {
            name: "combo that cannot install, no lone modifier",
            hotkey: Some("CommandOrControl+NotAKey"),
            recording_mode: "push_to_talk",
            bindings: vec![],
            shown: Shown::Combo(FALLBACK_PRIMARY, "hold"),
            also_records: vec![],
        },
        Case {
            name: "combo that cannot install, custom action on the default chord",
            hotkey: Some("CommandOrControl+NotAKey"),
            recording_mode: "toggle",
            bindings: vec![paste_on_default_chord()],
            shown: Shown::Nothing,
            also_records: vec![],
        },
        Case {
            name: "empty hotkey, custom action on the default chord",
            hotkey: Some(""),
            recording_mode: "toggle",
            bindings: vec![paste_on_default_chord()],
            shown: Shown::Combo(FALLBACK_PRIMARY, "toggle"),
            also_records: vec![],
        },
        Case {
            name: "empty hotkey, onboarding row missing its modifier",
            hotkey: Some(""),
            recording_mode: "toggle",
            bindings: vec![ShortcutBinding {
                modifier: None,
                ..onboarding(hold, true)
            }],
            shown: Shown::Combo(FALLBACK_PRIMARY, "toggle"),
            also_records: vec![],
        },
    ];

    for case in cases {
        let hotkey = case.hotkey.unwrap_or(FALLBACK_PRIMARY);
        let mode = if case.recording_mode == "push_to_talk" {
            RecordingMode::PushToTalk
        } else {
            RecordingMode::Toggle
        };
        let effective = effective_primary(hotkey, case.recording_mode, &case.bindings);
        let (installed, _) = plan_engine_bindings(&case.bindings, hotkey, mode, false, None, false);
        let records = |binding: &&ShortcutBinding| {
            matches!(
                binding.action,
                ShortcutAction::HoldToRecord | ShortcutAction::ToggleRecording
            )
        };
        let action_for = |mode: &str| {
            if mode == "hold" {
                ShortcutAction::HoldToRecord
            } else {
                ShortcutAction::ToggleRecording
            }
        };

        let shown_id = match case.shown {
            Shown::Combo(shortcut, shown_mode) => {
                assert_eq!(effective.hotkey.as_deref(), Some(shortcut), "{}", case.name);
                assert!(effective.binding.is_none(), "{}", case.name);
                assert_eq!(effective.mode, shown_mode, "{}", case.name);
                let primary = installed
                    .iter()
                    .find(|binding| binding.id == "primary")
                    .unwrap_or_else(|| panic!("{}: combo primary not installed", case.name));
                assert_eq!(primary.shortcut, shortcut, "{}", case.name);
                assert_eq!(primary.action, action_for(shown_mode), "{}", case.name);
                "primary"
            }
            Shown::Binding(id, shown_mode) => {
                let binding = effective
                    .binding
                    .as_ref()
                    .unwrap_or_else(|| panic!("{}: no binding shown", case.name));
                assert_eq!(binding.id, id, "{}", case.name);
                assert!(effective.hotkey.is_none(), "{}", case.name);
                assert_eq!(effective.mode, shown_mode, "{}", case.name);
                let installed_binding = installed
                    .iter()
                    .find(|binding| binding.id == id)
                    .unwrap_or_else(|| panic!("{}: shown binding not installed", case.name));
                assert_eq!(
                    installed_binding.action,
                    action_for(shown_mode),
                    "{}",
                    case.name
                );
                assert!(
                    !installed.iter().any(|binding| binding.id == "primary"),
                    "{}",
                    case.name
                );
                id
            }
            Shown::Nothing => {
                assert!(effective.hotkey.is_none(), "{}", case.name);
                assert!(effective.binding.is_none(), "{}", case.name);
                ""
            }
        };

        let also: Vec<&str> = installed
            .iter()
            .filter(records)
            .map(|binding| binding.id.as_str())
            .filter(|id| *id != shown_id)
            .collect();
        assert_eq!(also, case.also_records, "{}", case.name);
    }
}

/// A stored `escape-cancel` row is always installed on Escape, so its stored
/// chord never blocks the default fallback.
#[test]
fn an_escape_cancel_row_on_the_default_chord_does_not_block_the_fallback() {
    let hotkey = "CommandOrControl+NotAKey";
    let bindings = vec![ShortcutBinding {
        id: "escape-cancel".to_string(),
        action: ShortcutAction::CancelRecording,
        ..paste_on_default_chord()
    }];
    let (installed, _) =
        plan_engine_bindings(&bindings, hotkey, RecordingMode::Toggle, false, None, false);
    let primary = installed
        .iter()
        .find(|binding| binding.id == "primary")
        .expect("default combo installed");
    assert_eq!(primary.shortcut, FALLBACK_PRIMARY);
    let shown = effective_primary(hotkey, "toggle", &bindings);
    assert_eq!(shown.hotkey.as_deref(), Some(FALLBACK_PRIMARY));
    assert!(shown.binding.is_none());
}

/// A malformed stored combo must not hand the default chord to recording when
/// a custom action already owns it; an empty hotkey keeps the release's
/// fallback and installs both.
#[test]
fn default_fallback_yields_to_a_custom_action_only_for_a_malformed_hotkey() {
    let bindings = vec![paste_on_default_chord()];
    for (hotkey, primary_installed) in [("CommandOrControl+NotAKey", false), ("", true)] {
        let (installed, _) =
            plan_engine_bindings(&bindings, hotkey, RecordingMode::Toggle, false, None, false);
        let ids: Vec<&str> = installed
            .iter()
            .map(|binding| binding.id.as_str())
            .collect();
        assert!(ids.contains(&PASTE), "{hotkey:?}: {ids:?}");
        assert_eq!(
            ids.contains(&"primary"),
            primary_installed,
            "{hotkey:?}: {ids:?}"
        );
        let shown = effective_primary(hotkey, "toggle", &bindings);
        assert_eq!(
            shown.hotkey.as_deref(),
            primary_installed.then_some(FALLBACK_PRIMARY),
            "{hotkey:?}"
        );
        assert!(shown.binding.is_none(), "{hotkey:?}");
    }
}

#[test]
fn hybrid_only_changes_the_primary_and_never_arms_a_separate_ptt() {
    let rows = [extra(), onboarding(ShortcutAction::ToggleRecording, true)];
    let plan = |key| {
        plan_engine_bindings(
            &rows,
            key,
            RecordingMode::Hybrid,
            true,
            Some("Control+Shift+P"),
            false,
        )
        .0
    };
    let bare = plan("");
    assert_eq!(bare[0].action, ShortcutAction::HoldToRecord);
    assert_eq!(bare[1].action, ShortcutAction::HybridRecording);
    assert!(matches!(
        crate::trigger::mapping::installed_trigger(&bare[1]),
        Some(keytrigger::Trigger::IsolatedHold { .. })
    ));
    let combo = plan(COMBO);
    assert_eq!(combo.len(), 2);
    assert_eq!(combo[1].id, "primary");
    assert_eq!(combo[1].action, ShortcutAction::HybridRecording);
    assert!(matches!(
        crate::trigger::mapping::installed_trigger(&combo[1]),
        Some(keytrigger::Trigger::ComboExact { .. })
    ));
}
