//! A custom hold binding held while shortcuts are saved.

use super::*;
use crate::trigger::engine_host::rebuild_engine_bindings;

const HOLD_ID: &str = "custom-hold";

fn combo_binding(id: &str, action: ShortcutAction, shortcut: &str) -> ShortcutBinding {
    ShortcutBinding {
        id: id.to_string(),
        action,
        shortcut: shortcut.to_string(),
        trigger: if action == ShortcutAction::HoldToRecord {
            ShortcutTrigger::Hold
        } else {
            ShortcutTrigger::Pressed
        },
        enabled: true,
        allow_risky_combo: false,
        trigger_kind: TriggerKind::Combo,
        modifier: None,
    }
}

fn app(dir: &std::path::Path) -> tauri::App<tauri::test::MockRuntime> {
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = dir.to_str().unwrap().to_string();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .build(context)
        .unwrap();
    app.manage(AppState::new());
    let store = app.store("settings").unwrap();
    store.set("hotkey", serde_json::json!("CommandOrControl+Shift+Space"));
    store.set("recording_mode", serde_json::json!("toggle"));
    app
}

fn store_bindings(app: &tauri::App<tauri::test::MockRuntime>, bindings: Vec<ShortcutBinding>) {
    app.store("settings").unwrap().set(
        SHORTCUT_BINDINGS_KEY,
        serde_json::to_value(ShortcutSettings { bindings }).unwrap(),
    );
}

fn hold(app: &tauri::App<tauri::test::MockRuntime>, phase: KeyPhase) -> CustomHoldTransition {
    let state = app.state::<AppState>();
    let mut active = state.active_custom_hold_bindings.lock().unwrap();
    hold_shortcut_transition(&mut active, HOLD_ID, phase)
}

/// Replays the tail both shortcut writers run after a save (rebuild, then
/// clear every hold owner) without calling the commands themselves: the
/// key-up of a hold that is still held and unchanged becomes a no-op.
#[test]
fn rebuild_then_clearing_hold_owners_turns_an_unchanged_holds_key_up_into_noop() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let custom_hold = combo_binding(
        HOLD_ID,
        ShortcutAction::HoldToRecord,
        "CommandOrControl+Shift+H",
    );
    store_bindings(&app, vec![custom_hold.clone()]);
    rebuild_engine_bindings(app.handle());
    assert_eq!(hold(&app, KeyPhase::Pressed), CustomHoldTransition::Start);

    store_bindings(
        &app,
        vec![
            custom_hold,
            combo_binding(
                "open",
                ShortcutAction::OpenDashboard,
                "CommandOrControl+Shift+O",
            ),
        ],
    );
    rebuild_engine_bindings(app.handle());
    clear_active_custom_shortcut_state(&app.state::<AppState>());

    assert_eq!(hold(&app, KeyPhase::Released), CustomHoldTransition::Noop);
}
