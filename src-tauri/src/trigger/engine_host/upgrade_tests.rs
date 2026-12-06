//! What a stored recording shortcut becomes when an older version's settings
//! are opened by this one: each shape any 1.x, 2.0.x or 2.1 beta could write,
//! loaded through the real startup path (rebuild from the store, then the
//! shortcut screen's first read), and what records afterwards.

use super::rebuild_engine_bindings;
use crate::commands::shortcuts::{effective_primary, load_shortcut_settings, FALLBACK_PRIMARY};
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
    /// The stored shortcut is not installed; the default combo records instead,
    /// and nothing but a log line says so.
    SilentFallback,
    /// Nothing records: the stored list cannot be read at all.
    NothingRecords,
}

struct Case {
    name: &'static str,
    hotkey: Option<&'static str>,
    recording_mode: &'static str,
    bindings: Value,
    after: After,
    /// Ids of stored rows still installed besides the primary.
    also_installed: &'static [&'static str],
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
            hotkey: Some("CommandOrControl+Shift+Space"),
            recording_mode: "toggle",
            bindings: json!([]),
            after: After::Combo("CommandOrControl+Shift+Space"),
            also_installed: &[],
        },
        Case {
            name: "1.x combo in loose spelling",
            hotkey: Some("cmd+shift+space"),
            recording_mode: "push_to_talk",
            bindings: json!([]),
            after: After::Combo("cmd+shift+space"),
            also_installed: &[],
        },
        Case {
            name: "2.0 safe single key",
            hotkey: Some("F13"),
            recording_mode: "toggle",
            bindings: json!([]),
            after: After::Combo("F13"),
            also_installed: &[],
        },
        Case {
            name: "combo whose key the engine maps on one platform only",
            hotkey: Some("Shift+NumpadEnter"),
            recording_mode: "toggle",
            bindings: json!([]),
            after: After::Combo("Shift+NumpadEnter"),
            also_installed: &[],
        },
        Case {
            name: "1.x/2.0.0-2.0.4 combo with a key the engine cannot install",
            hotkey: Some("Alt+CapsLock"),
            recording_mode: "toggle",
            bindings: json!([]),
            after: After::SilentFallback,
            also_installed: &[],
        },
        Case {
            name: "1.x combo with a system key",
            hotkey: Some("Control+PrintScreen"),
            recording_mode: "toggle",
            bindings: json!([]),
            after: After::SilentFallback,
            also_installed: &[],
        },
        Case {
            name: "1.x combo with a media key",
            hotkey: Some("CommandOrControl+MediaPlayPause"),
            recording_mode: "toggle",
            bindings: json!([]),
            after: After::SilentFallback,
            also_installed: &[],
        },
        Case {
            name: "modifier-only combo",
            hotkey: Some("Control+Shift"),
            recording_mode: "toggle",
            bindings: json!([]),
            after: After::SilentFallback,
            also_installed: &[],
        },
        Case {
            name: "2.0 onboarding hold a modifier (left Control)",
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
        },
        Case {
            name: "2.0 onboarding tap a modifier (right Alt)",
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
        },
        Case {
            name: "2.0 onboarding hold Meta, either side",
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
        },
        Case {
            name: "2.0.0 double tap, converted to a tap",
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
        },
        Case {
            name: "hold a modifier stored with the press trigger",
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
            after: After::SilentFallback,
            also_installed: &[],
        },
        Case {
            name: "hold a modifier stored as a toggle",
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
            after: After::SilentFallback,
            also_installed: &[],
        },
        Case {
            name: "lone-modifier row without its modifier",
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
            after: After::SilentFallback,
            also_installed: &[],
        },
        Case {
            name: "a row naming a modifier this version does not know",
            hotkey: Some(""),
            recording_mode: "push_to_talk",
            bindings: json!([lone(
                ONBOARDING,
                "modifier_hold",
                "hold_to_record",
                "hold",
                "fn",
                "left"
            )]),
            after: After::NothingRecords,
            also_installed: &[],
        },
        Case {
            name: "combo and an enabled onboarding row both stored",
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
        },
        Case {
            name: "extra lone-modifier shortcut beside the combo",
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
        },
        Case {
            name: "no hotkey ever stored",
            hotkey: None,
            recording_mode: "toggle",
            bindings: json!([]),
            after: After::Combo(FALLBACK_PRIMARY),
            also_installed: &[],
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
        store.set("shortcut_bindings", case.bindings.clone());

        rebuild_engine_bindings(app.handle());
        let installed = installed(&app);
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
            After::SilentFallback => {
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
            After::NothingRecords => {
                assert!(loaded.is_err(), "{}", case.name);
                assert!(installed.is_empty(), "{}: {installed:?}", case.name);
            }
        }
        for id in case.also_installed {
            assert!(installed.contains(&id.to_string()), "{}: {id}", case.name);
        }
    }
}
