//! What a stored recording shortcut becomes when an older version's settings
//! are opened by this one: each shape any 1.x, 2.0.x or 2.1 beta could write,
//! loaded through the real startup path (rebuild from the store, then the
//! shortcut screen's first read), what records afterwards, and what the
//! rebuild reports as unusable.

use super::rebuild_engine_bindings;
use crate::commands::shortcuts::{
    effective_primary, load_shortcut_settings, stored_unreadable_rows, FALLBACK_PRIMARY,
    SHORTCUT_BINDINGS_KEY,
};
use crate::trigger::shortcut_status::{get_shortcut_status, ShortcutStatus, StoredKey};
use crate::trigger::validity::{StoredShortcutReport, Unusable};
use crate::AppState;
use serde_json::{json, Value};
use tauri::Manager;
use tauri_plugin_store::StoreExt;

/// What records after the upgrade.
#[derive(Debug, PartialEq)]
enum After {
    /// The stored combo records, unchanged.
    Combo(&'static str),
    /// The stored lone-modifier row records.
    LoneModifier(&'static str),
    /// The stored shortcut is not installed; the default combo records instead.
    Fallback,
}

struct Case {
    name: &'static str,
    hotkey: Option<&'static str>,
    ptt_hotkey: Option<&'static str>,
    recording_mode: &'static str,
    bindings: Value,
    after: After,
    /// Ids of stored rows still installed besides the primary.
    also_installed: &'static [&'static str],
    /// What the rebuild reports: the primary combo's problem, unusable rows by
    /// reason, and unreadable rows.
    report: (Option<Unusable>, Option<Unusable>, Vec<Unusable>, usize),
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

fn lone(id: &str, kind: &str, action: &str, trigger: &str, modifier: &str, side: &str) -> Value {
    json!({
        "id": id,
        "action": action,
        "shortcut": "",
        "trigger": trigger,
        "enabled": true,
        "allow_risky_combo": false,
        "trigger_kind": kind,
        "modifier": { "modifier": modifier, "side": side },
    })
}

fn installed(app: &tauri::App<tauri::test::MockRuntime>) -> Vec<String> {
    app.state::<AppState>()
        .engine_bindings
        .lock()
        .unwrap()
        .iter()
        .map(|binding| binding.id.clone())
        .collect()
}

#[test]
fn every_stored_shortcut_shape_after_an_upgrade() {
    const ONBOARDING: &str = "onboarding-primary-hold";
    let cases = vec![
        Case {
            name: "1.x/2.0 combo",
            ptt_hotkey: None,
            hotkey: Some("CommandOrControl+Shift+Space"),
            recording_mode: "toggle",
            bindings: json!([]),
            after: After::Combo("CommandOrControl+Shift+Space"),
            also_installed: &[],
            report: (None, None, vec![], 0),
        },
        Case {
            name: "1.x combo in loose spelling",
            ptt_hotkey: None,
            hotkey: Some("cmd+shift+space"),
            recording_mode: "push_to_talk",
            bindings: json!([]),
            after: After::Combo("cmd+shift+space"),
            also_installed: &[],
            report: (None, None, vec![], 0),
        },
        Case {
            name: "2.0 safe single key",
            ptt_hotkey: None,
            hotkey: Some("F13"),
            recording_mode: "toggle",
            bindings: json!([]),
            after: After::Combo("F13"),
            also_installed: &[],
            report: (None, None, vec![], 0),
        },
        Case {
            name: "combo whose key Windows never reports",
            ptt_hotkey: None,
            hotkey: Some("Shift+NumpadEnter"),
            recording_mode: "toggle",
            bindings: json!([]),
            after: if cfg!(target_os = "windows") {
                After::Fallback
            } else {
                After::Combo("Shift+NumpadEnter")
            },
            also_installed: &[],
            report: (
                cfg!(target_os = "windows").then_some(Unusable::NeverFires),
                None,
                vec![],
                0,
            ),
        },
        Case {
            name: "single key macOS never reports",
            ptt_hotkey: None,
            hotkey: Some("F21"),
            recording_mode: "toggle",
            bindings: json!([]),
            after: if cfg!(target_os = "macos") {
                After::Fallback
            } else {
                After::Combo("F21")
            },
            also_installed: &[],
            report: (
                cfg!(target_os = "macos").then_some(Unusable::NeverFires),
                None,
                vec![],
                0,
            ),
        },
        Case {
            name: "1.x/2.0.0-2.0.4 combo with a key the engine cannot install",
            ptt_hotkey: None,
            hotkey: Some("Alt+CapsLock"),
            recording_mode: "toggle",
            bindings: json!([]),
            after: After::Fallback,
            also_installed: &[],
            report: (Some(Unusable::UnsupportedKey), None, vec![], 0),
        },
        Case {
            name: "1.x combo with a system key",
            ptt_hotkey: None,
            hotkey: Some("Control+PrintScreen"),
            recording_mode: "toggle",
            bindings: json!([]),
            after: After::Fallback,
            also_installed: &[],
            report: (Some(Unusable::UnsupportedKey), None, vec![], 0),
        },
        Case {
            name: "1.x combo with a media key",
            ptt_hotkey: None,
            hotkey: Some("CommandOrControl+MediaPlayPause"),
            recording_mode: "toggle",
            bindings: json!([]),
            after: After::Fallback,
            also_installed: &[],
            report: (Some(Unusable::UnsupportedKey), None, vec![], 0),
        },
        Case {
            name: "modifier-only combo",
            ptt_hotkey: None,
            hotkey: Some("Control+Shift"),
            recording_mode: "toggle",
            bindings: json!([]),
            after: After::Fallback,
            also_installed: &[],
            report: (Some(Unusable::UnsupportedKey), None, vec![], 0),
        },
        Case {
            name: "2.0 onboarding hold a modifier (left Control)",
            ptt_hotkey: None,
            hotkey: Some(""),
            recording_mode: "push_to_talk",
            bindings: json!([lone(
                ONBOARDING,
                "modifier_hold",
                "hold_to_record",
                "hold",
                "control",
                "left"
            )]),
            after: After::LoneModifier(ONBOARDING),
            also_installed: &[],
            report: (None, None, vec![], 0),
        },
        Case {
            name: "2.0 onboarding tap a modifier (right Alt)",
            ptt_hotkey: None,
            hotkey: Some(""),
            recording_mode: "toggle",
            bindings: json!([lone(
                ONBOARDING,
                "isolated_tap",
                "toggle_recording",
                "pressed",
                "alt",
                "right"
            )]),
            after: After::LoneModifier(ONBOARDING),
            also_installed: &[],
            report: (None, None, vec![], 0),
        },
        Case {
            name: "2.0 onboarding hold Meta, either side",
            ptt_hotkey: None,
            hotkey: Some(""),
            recording_mode: "push_to_talk",
            bindings: json!([lone(
                ONBOARDING,
                "modifier_hold",
                "hold_to_record",
                "hold",
                "meta",
                "either"
            )]),
            after: After::LoneModifier(ONBOARDING),
            also_installed: &[],
            report: (None, None, vec![], 0),
        },
        Case {
            name: "2.0.0 double tap, converted to a tap",
            ptt_hotkey: None,
            hotkey: Some(""),
            recording_mode: "toggle",
            bindings: json!([{
                "id": ONBOARDING,
                "action": "toggle_recording",
                "shortcut": "",
                "trigger": "pressed",
                "enabled": true,
                "allow_risky_combo": false,
                "trigger_kind": "double_tap",
                "double_tap_ms": 300,
                "modifier": { "modifier": "shift", "side": "left" },
            }]),
            after: After::LoneModifier(ONBOARDING),
            also_installed: &[],
            report: (None, None, vec![], 0),
        },
        Case {
            name: "hold a modifier stored with the press trigger",
            ptt_hotkey: None,
            hotkey: Some(""),
            recording_mode: "push_to_talk",
            bindings: json!([lone(
                ONBOARDING,
                "modifier_hold",
                "hold_to_record",
                "pressed",
                "control",
                "left"
            )]),
            after: After::Fallback,
            also_installed: &[],
            report: (None, None, vec![Unusable::Malformed], 0),
        },
        Case {
            name: "hold a modifier stored as a toggle",
            ptt_hotkey: None,
            hotkey: Some(""),
            recording_mode: "toggle",
            bindings: json!([lone(
                ONBOARDING,
                "modifier_hold",
                "toggle_recording",
                "pressed",
                "control",
                "left"
            )]),
            after: After::Fallback,
            also_installed: &[],
            report: (None, None, vec![Unusable::Malformed], 0),
        },
        Case {
            name: "lone-modifier row without its modifier",
            ptt_hotkey: None,
            hotkey: Some(""),
            recording_mode: "push_to_talk",
            bindings: json!([{
                "id": ONBOARDING,
                "action": "hold_to_record",
                "shortcut": "",
                "trigger": "hold",
                "enabled": true,
                "allow_risky_combo": false,
                "trigger_kind": "modifier_hold",
            }]),
            after: After::Fallback,
            also_installed: &[],
            report: (None, None, vec![Unusable::Malformed], 0),
        },
        Case {
            name: "a row naming a modifier this version does not know",
            ptt_hotkey: None,
            hotkey: Some(""),
            recording_mode: "push_to_talk",
            bindings: json!([
                lone(
                    ONBOARDING,
                    "modifier_hold",
                    "hold_to_record",
                    "hold",
                    "fn",
                    "left"
                ),
                lone(
                    "my-extra",
                    "modifier_hold",
                    "hold_to_record",
                    "hold",
                    "shift",
                    "right"
                ),
            ]),
            after: After::LoneModifier("my-extra"),
            also_installed: &[],
            report: (None, None, vec![], 1),
        },
        Case {
            name: "combo and an enabled onboarding row both stored",
            ptt_hotkey: None,
            hotkey: Some("Alt+Space"),
            recording_mode: "toggle",
            bindings: json!([lone(
                ONBOARDING,
                "isolated_tap",
                "toggle_recording",
                "pressed",
                "alt",
                "right"
            )]),
            after: After::Combo("Alt+Space"),
            also_installed: &[],
            report: (None, None, vec![], 0),
        },
        Case {
            name: "extra lone-modifier shortcut beside the combo",
            ptt_hotkey: None,
            hotkey: Some("Alt+Space"),
            recording_mode: "toggle",
            bindings: json!([lone(
                "my-extra",
                "modifier_hold",
                "hold_to_record",
                "hold",
                "shift",
                "right"
            )]),
            after: After::Combo("Alt+Space"),
            also_installed: &["my-extra"],
            report: (None, None, vec![], 0),
        },
        Case {
            name: "separate push-to-talk key the engine cannot install",
            ptt_hotkey: Some("Alt+CapsLock"),
            hotkey: Some("Alt+Space"),
            recording_mode: "push_to_talk",
            bindings: json!([]),
            after: After::Combo("Alt+Space"),
            also_installed: &[],
            report: (None, Some(Unusable::UnsupportedKey), vec![], 0),
        },
        Case {
            name: "no hotkey ever stored",
            ptt_hotkey: None,
            hotkey: None,
            recording_mode: "toggle",
            bindings: json!([]),
            after: After::Combo(FALLBACK_PRIMARY),
            also_installed: &[],
            report: (None, None, vec![], 0),
        },
    ];

    for case in cases {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path());
        let store = app.store("settings").unwrap();
        if let Some(hotkey) = case.hotkey {
            store.set("hotkey", json!(hotkey));
        }
        store.set("recording_mode", json!(case.recording_mode));
        if let Some(ptt) = case.ptt_hotkey {
            store.set("ptt_hotkey", json!(ptt));
            store.set("use_different_ptt_key", json!(true));
        }
        store.set("shortcut_bindings", case.bindings.clone());

        rebuild_engine_bindings(app.handle());
        let installed = installed(&app);
        let keys = crate::trigger::policy::read_recording_keys(app.handle()).unwrap();
        let report = StoredShortcutReport::of(&keys, stored_unreadable_rows(app.handle()));
        let (primary, push_to_talk, rows, unreadable_rows) = case.report;
        assert_eq!(report.primary, primary, "{}", case.name);
        assert_eq!(report.push_to_talk, push_to_talk, "{}", case.name);
        assert_eq!(
            report
                .rows
                .iter()
                .map(|(_, unusable)| *unusable)
                .collect::<Vec<_>>(),
            rows,
            "{}",
            case.name
        );
        assert_eq!(report.unreadable_rows, unreadable_rows, "{}", case.name);
        let clean =
            primary.is_none() && push_to_talk.is_none() && rows.is_empty() && unreadable_rows == 0;
        match get_shortcut_status(app.handle().clone()) {
            ShortcutStatus::Usable => assert!(clean, "{}: no status", case.name),
            ShortcutStatus::Unusable { using, .. } => {
                assert!(!clean, "{}: status without a problem", case.name);
                if case.after == After::Fallback {
                    assert_eq!(
                        using.and_then(|using| using.hotkey).as_deref(),
                        Some(FALLBACK_PRIMARY),
                        "{}: the notice names the fallback",
                        case.name
                    );
                }
            }
        }
        let loaded = load_shortcut_settings(app.handle());
        let hotkey = case.hotkey.unwrap_or(FALLBACK_PRIMARY);

        match case.after {
            After::Combo(shortcut) => {
                let shown =
                    effective_primary(hotkey, case.recording_mode, &loaded.unwrap().bindings);
                assert_eq!(shown.hotkey.as_deref(), Some(shortcut), "{}", case.name);
                assert!(installed.contains(&"primary".to_string()), "{}", case.name);
            }
            After::LoneModifier(id) => {
                let shown =
                    effective_primary(hotkey, case.recording_mode, &loaded.unwrap().bindings);
                assert_eq!(
                    shown.binding.map(|b| b.id).as_deref(),
                    Some(id),
                    "{}",
                    case.name
                );
                assert!(installed.contains(&id.to_string()), "{}", case.name);
                assert!(!installed.contains(&"primary".to_string()), "{}", case.name);
            }
            After::Fallback => {
                let shown =
                    effective_primary(hotkey, case.recording_mode, &loaded.unwrap().bindings);
                assert_eq!(
                    shown.hotkey.as_deref(),
                    Some(FALLBACK_PRIMARY),
                    "{}",
                    case.name
                );
                assert!(shown.binding.is_none(), "{}", case.name);
                assert!(installed.contains(&"primary".to_string()), "{}", case.name);
                assert!(
                    !installed.contains(&ONBOARDING.to_string()),
                    "{}",
                    case.name
                );
            }
        }
        if case.ptt_hotkey.is_some() {
            assert!(!installed.contains(&"ptt".to_string()), "{}", case.name);
        }
        for id in case.also_installed {
            assert!(installed.contains(&id.to_string()), "{}: {id}", case.name);
        }
    }
}

#[test]
fn an_unreadable_row_survives_every_write_of_the_list() {
    let unknown = lone(
        "from-a-newer-version",
        "modifier_hold",
        "hold_to_record",
        "hold",
        "fn",
        "left",
    );
    let mut legacy = lone(
        "legacy-tap",
        "double_tap",
        "toggle_recording",
        "pressed",
        "shift",
        "right",
    );
    legacy["double_tap_ms"] = json!(300);
    let extra = lone(
        "my-extra",
        "modifier_hold",
        "hold_to_record",
        "hold",
        "shift",
        "right",
    );
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let store = app.store("settings").unwrap();
    store.set("hotkey", json!("Alt+Space"));
    store.set(
        SHORTCUT_BINDINGS_KEY,
        json!([unknown.clone(), legacy, extra]),
    );

    let migrated = load_shortcut_settings(app.handle()).unwrap();
    assert_eq!(migrated.bindings.len(), 2);
    let rows = |store: &tauri_plugin_store::Store<_>| {
        store.get(SHORTCUT_BINDINGS_KEY).unwrap()["bindings"]
            .as_array()
            .unwrap()
            .clone()
    };
    assert!(
        rows(&store).contains(&unknown),
        "the legacy migration kept it"
    );

    crate::trigger::policy::write_recording_keys(app.handle(), |saved| {
        let mut next = saved.clone();
        next.bindings.retain(|binding| binding.id != "my-extra");
        Ok(next)
    })
    .unwrap();
    let after_edit = rows(&store);
    assert_eq!(after_edit.len(), 2);
    assert!(after_edit.contains(&unknown), "editing another row kept it");
    assert_eq!(stored_unreadable_rows(app.handle()), 1);
}

fn status(app: &tauri::App<tauri::test::MockRuntime>) -> ShortcutStatus {
    get_shortcut_status(app.handle().clone())
}

/// Saves `value` as the primary the way the Recording page does, then rebuilds.
fn save_primary(app: &tauri::App<tauri::test::MockRuntime>, value: &str) -> Result<(), String> {
    use crate::commands::shortcuts::{
        next_primary_keys, PrimaryShortcutKind, PrimaryShortcutMode,
        SetPrimaryRecordingShortcutRequest,
    };
    let request = SetPrimaryRecordingShortcutRequest {
        kind: PrimaryShortcutKind::Combo,
        value: value.to_string(),
        mode: PrimaryShortcutMode::Toggle,
    };
    let saved = crate::trigger::policy::write_recording_keys(app.handle(), |saved| {
        next_primary_keys(saved, &request)
    });
    rebuild_engine_bindings(app.handle());
    saved.map(|_| ())
}

#[test]
fn choosing_a_usable_primary_clears_every_status() {
    let malformed_onboarding = {
        let mut row = lone(
            "onboarding-primary-hold",
            "modifier_hold",
            "hold_to_record",
            "pressed",
            "alt",
            "right",
        );
        row["trigger"] = json!("pressed");
        row
    };
    let cases = [
        (
            "unsupported primary combo",
            "Alt+CapsLock",
            None,
            json!([]),
            StoredKey::Primary,
            Some("Alt+CapsLock"),
        ),
        (
            "separate push-to-talk key that can't record",
            "Alt+Space",
            Some("Alt+CapsLock"),
            json!([]),
            StoredKey::PushToTalk,
            Some("Alt+CapsLock"),
        ),
        (
            "onboarding primary row that can't record",
            "",
            None,
            json!([malformed_onboarding]),
            StoredKey::Shortcut,
            None,
        ),
    ];
    for (name, hotkey, ptt, bindings, expected_key, expected_shortcut) in cases {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path());
        let store = app.store("settings").unwrap();
        store.set("hotkey", json!(hotkey));
        store.set(
            "recording_mode",
            json!(if ptt.is_some() {
                "push_to_talk"
            } else {
                "toggle"
            }),
        );
        if let Some(ptt) = ptt {
            store.set("ptt_hotkey", json!(ptt));
            store.set("use_different_ptt_key", json!(true));
        }
        store.set(SHORTCUT_BINDINGS_KEY, bindings);
        rebuild_engine_bindings(app.handle());
        let ShortcutStatus::Unusable {
            key,
            shortcut,
            using,
            ..
        } = status(&app)
        else {
            panic!("{name}: no status");
        };
        assert_eq!(key, expected_key, "{name}");
        assert_eq!(shortcut.as_deref(), expected_shortcut, "{name}");
        assert!(
            using.is_some(),
            "{name}: the notice names what records instead"
        );

        if cfg!(target_os = "macos") {
            assert!(
                save_primary(&app, "F21").is_err(),
                "{name}: a key macOS never reports is refused"
            );
        }
        if cfg!(target_os = "windows") {
            assert!(
                save_primary(&app, "Shift+NumpadEnter").is_err(),
                "{name}: a key Windows never reports is refused"
            );
        }
        assert_ne!(status(&app), ShortcutStatus::Usable, "{name}");

        save_primary(&app, "Control+Shift+K").unwrap();
        assert_eq!(status(&app), ShortcutStatus::Usable, "{name}");
    }
}

#[test]
fn choosing_a_shortcut_turns_off_any_row_that_cannot_record_and_removes_unreadable_rows() {
    let never_fires = if cfg!(target_os = "windows") {
        "Shift+NumpadEnter"
    } else {
        "Shift+F21"
    };
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let store = app.store("settings").unwrap();
    store.set("hotkey", json!("Alt+Space"));
    store.set(
        SHORTCUT_BINDINGS_KEY,
        json!([
            lone("from-a-newer-version", "modifier_hold", "hold_to_record", "hold", "fn", "left"),
            {
                "id": "my-extra",
                "action": "hold_to_record",
                "shortcut": never_fires,
                "trigger": "hold",
                "enabled": true,
                "allow_risky_combo": false,
                "trigger_kind": "combo",
                "modifier": null,
            },
        ]),
    );
    rebuild_engine_bindings(app.handle());
    if cfg!(any(target_os = "macos", target_os = "windows")) {
        assert!(matches!(
            status(&app),
            ShortcutStatus::Unusable {
                key: StoredKey::Shortcut,
                ..
            }
        ));
    }

    crate::trigger::policy::write_recording_keys(app.handle(), |saved| {
        let mut next = saved.clone();
        next.recording_mode = "push_to_talk".to_string();
        Ok(next)
    })
    .unwrap();
    assert_eq!(
        stored_unreadable_rows(app.handle()),
        1,
        "other saves keep it"
    );

    save_primary(&app, "Control+Shift+K").unwrap();
    assert_eq!(status(&app), ShortcutStatus::Usable);
    assert_eq!(stored_unreadable_rows(app.handle()), 0);
    if cfg!(any(target_os = "macos", target_os = "windows")) {
        let keys = crate::trigger::policy::read_recording_keys(app.handle()).unwrap();
        let extra = keys
            .bindings
            .iter()
            .find(|binding| binding.id == "my-extra")
            .unwrap();
        assert!(
            !extra.enabled,
            "the row that never fires is turned off, not deleted"
        );
    }
}

#[test]
fn a_shortcut_list_that_is_not_a_list_is_only_replaced_by_choosing_a_shortcut() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let store = app.store("settings").unwrap();
    store.set("hotkey", json!("Alt+Space"));
    store.set(SHORTCUT_BINDINGS_KEY, json!("not a list"));
    rebuild_engine_bindings(app.handle());
    assert!(installed(&app).contains(&"primary".to_string()));
    assert!(matches!(
        status(&app),
        ShortcutStatus::Unusable {
            key: StoredKey::Unreadable,
            ..
        }
    ));

    let lone_primary = crate::commands::shortcuts::SetPrimaryRecordingShortcutRequest {
        kind: crate::commands::shortcuts::PrimaryShortcutKind::BareModifier,
        value: "alt:right".to_string(),
        mode: crate::commands::shortcuts::PrimaryShortcutMode::Hold,
    };
    let added = crate::trigger::policy::write_recording_keys(app.handle(), |saved| {
        let mut next = saved.clone();
        next.bindings =
            crate::commands::shortcuts::next_primary_keys(saved, &lone_primary)?.bindings;
        Ok(next)
    });
    assert!(added.is_err(), "an ordinary write never overwrites it");
    assert_eq!(store.get(SHORTCUT_BINDINGS_KEY), Some(json!("not a list")));

    save_primary(&app, "Control+Shift+K").unwrap();
    assert_eq!(status(&app), ShortcutStatus::Usable);
}

#[test]
fn any_shortcut_row_on_a_key_that_never_fires_is_refused() {
    let Some(combo) = (if cfg!(target_os = "macos") {
        Some("Shift+F21")
    } else if cfg!(target_os = "windows") {
        Some("Shift+NumpadEnter")
    } else {
        None
    }) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let row: crate::commands::shortcuts::ShortcutBinding = serde_json::from_value(json!({
        "id": "open-home",
        "action": "open_dashboard",
        "shortcut": combo,
        "trigger": "pressed",
        "enabled": true,
        "allow_risky_combo": false,
        "trigger_kind": "combo",
        "modifier": null,
    }))
    .unwrap();
    let saved = crate::trigger::policy::write_recording_keys(app.handle(), |saved| {
        let mut next = saved.clone();
        next.bindings.push(row);
        Ok(next)
    });
    assert!(saved.is_err());
}

#[test]
fn a_stored_row_on_escape_does_not_block_choosing_a_shortcut() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let store = app.store("settings").unwrap();
    store.set("hotkey", json!("Alt+CapsLock"));
    store.set(
        SHORTCUT_BINDINGS_KEY,
        json!([{
            "id": "cancel",
            "action": "cancel_recording",
            "shortcut": "Escape",
            "trigger": "pressed",
            "enabled": true,
            "allow_risky_combo": false,
            "trigger_kind": "combo",
            "modifier": null,
        }]),
    );
    rebuild_engine_bindings(app.handle());
    let ShortcutStatus::Unusable { lost_rows, .. } = status(&app) else {
        panic!("the unsupported primary shows a status");
    };
    assert_eq!(
        lost_rows, 0,
        "Escape still cancels, so the row isn't reported lost"
    );

    save_primary(&app, "Control+Shift+K").unwrap();
    assert_eq!(status(&app), ShortcutStatus::Usable);
}

#[test]
fn usable_saved_rows_do_not_block_choosing_a_shortcut() {
    let row = |id: &str, shortcut: &str| {
        json!({
            "id": id,
            "action": "open_dashboard",
            "shortcut": shortcut,
            "trigger": "pressed",
            "enabled": true,
            "allow_risky_combo": true,
            "trigger_kind": "combo",
            "modifier": null,
        })
    };
    let cases = [
        (
            "a row stored as a literal space",
            json!([row("space", " ")]),
        ),
        (
            "two saved rows on one key",
            json!([
                row("first", "Control+Shift+J"),
                row("second", "Control+Shift+J")
            ]),
        ),
    ];
    for (name, bindings) in cases {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path());
        let store = app.store("settings").unwrap();
        store.set("hotkey", json!("Alt+CapsLock"));
        store.set(SHORTCUT_BINDINGS_KEY, bindings.clone());
        rebuild_engine_bindings(app.handle());
        assert!(!matches!(status(&app), ShortcutStatus::Usable), "{name}");

        save_primary(&app, "Control+Shift+K").unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(status(&app), ShortcutStatus::Usable, "{name}");
        let kept = crate::trigger::policy::read_recording_keys(app.handle()).unwrap();
        assert!(
            kept.bindings.iter().all(|binding| binding.enabled),
            "{name}: usable rows stay on"
        );
    }
}

#[test]
fn a_new_row_on_the_key_of_a_saved_row_is_still_refused() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let row: crate::commands::shortcuts::ShortcutBinding = serde_json::from_value(json!({
        "id": "first",
        "action": "open_dashboard",
        "shortcut": "Control+Shift+J",
        "trigger": "pressed",
        "enabled": true,
        "allow_risky_combo": false,
        "trigger_kind": "combo",
        "modifier": null,
    }))
    .unwrap();
    let add = |id: &str| {
        crate::trigger::policy::write_recording_keys(app.handle(), |saved| {
            let mut next = saved.clone();
            next.bindings
                .push(crate::commands::shortcuts::ShortcutBinding {
                    id: id.to_string(),
                    ..row.clone()
                });
            Ok(next)
        })
    };
    add("first").unwrap();
    assert!(add("second").is_err());
}

#[test]
fn a_saved_row_vouches_for_one_copy_and_counts_as_stored() {
    let row = |id: &str, shortcut: &str| -> crate::commands::shortcuts::ShortcutBinding {
        serde_json::from_value(json!({
            "id": id,
            "action": "open_dashboard",
            "shortcut": shortcut,
            "trigger": "pressed",
            "enabled": true,
            "allow_risky_combo": true,
            "trigger_kind": "combo",
            "modifier": null,
        }))
        .unwrap()
    };
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let store = app.store("settings").unwrap();
    store.set(
        SHORTCUT_BINDINGS_KEY,
        json!([row("saved", "Control+Shift+J"), row("space", " ")]),
    );
    let write = |bindings: Vec<crate::commands::shortcuts::ShortcutBinding>| {
        crate::trigger::policy::write_recording_keys(app.handle(), |saved| {
            let mut next = saved.clone();
            next.bindings.extend(bindings);
            Ok(next)
        })
    };
    assert!(
        write(vec![row("saved", "Control+Shift+J")]).is_err(),
        "a second copy of a saved row is checked like a new one"
    );
    let single_keys: Vec<_> = (13..=17)
        .map(|n| row(&format!("f{n}"), &format!("F{n}")))
        .collect();
    assert!(
        write(single_keys).unwrap_err().contains("at most"),
        "the saved space row counts toward the single-key limit"
    );
}

#[test]
fn a_saved_row_clashes_by_the_key_it_installs() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let store = app.store("settings").unwrap();
    store.set("hotkey", json!("Alt+Space"));
    store.set(
        SHORTCUT_BINDINGS_KEY,
        json!([{
            "id": "open-home",
            "action": "open_dashboard",
            "shortcut": "Control+Shift+ ",
            "trigger": "pressed",
            "enabled": true,
            "allow_risky_combo": false,
            "trigger_kind": "combo",
            "modifier": null,
        }]),
    );
    rebuild_engine_bindings(app.handle());
    assert!(installed(&app).contains(&"open-home".to_string()));
    assert!(save_primary(&app, "Control+Shift+Space").is_err());
}

#[test]
fn six_saved_single_keys_still_save_but_a_seventh_is_refused() {
    let row = |id: &str, shortcut: &str| {
        json!({
            "id": id,
            "action": "open_dashboard",
            "shortcut": shortcut,
            "trigger": "pressed",
            "enabled": true,
            "allow_risky_combo": true,
            "trigger_kind": "combo",
            "modifier": null,
        })
    };
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let store = app.store("settings").unwrap();
    store.set(
        SHORTCUT_BINDINGS_KEY,
        Value::Array(
            (13..=18)
                .map(|n| row(&format!("f{n}"), &format!("F{n}")))
                .collect(),
        ),
    );

    let stored = || load_shortcut_settings(app.handle()).unwrap().bindings;
    let six = stored();
    assert_eq!(six.iter().filter(|row| row.enabled).count(), 6);

    save_primary(&app, "Control+Shift+Space").expect("the recovery save keeps the saved rows");
    assert_eq!(stored(), six);
    crate::trigger::policy::write_recording_keys(app.handle(), |saved| {
        Ok(crate::trigger::policy::RecordingKeys {
            recording_mode: "push_to_talk".to_string(),
            ..saved.clone()
        })
    })
    .expect("a save that changes no key keeps the saved rows");
    assert_eq!(stored(), six);

    let refused = crate::trigger::policy::write_recording_keys(app.handle(), |saved| {
        let mut next = saved.clone();
        next.bindings
            .push(serde_json::from_value(row("f19", "F19")).unwrap());
        Ok(next)
    })
    .unwrap_err();
    assert!(
        refused.contains("at most 5 single-key shortcuts"),
        "{refused}"
    );
    assert_eq!(stored(), six);
}
