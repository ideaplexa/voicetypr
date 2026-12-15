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
    let engine_id = state
        .engine_bindings
        .lock()
        .unwrap()
        .iter()
        .find(|binding| binding.id == HOLD_ID)
        .unwrap()
        .engine_id
        .clone();
    let mut active = state.active_custom_hold_bindings.lock().unwrap();
    hold_shortcut_transition(&mut active, &engine_id, phase)
}

/// Both shortcut writers end a save with `rebuild_after_shortcut_save`: a
/// hold that is still held and unchanged keeps its owner, so the user's
/// key-up still stops the take.
#[test]
fn saving_shortcuts_keeps_an_unchanged_holds_key_up() {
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
    let state = app.state::<AppState>();
    state
        .ptt_key_held
        .store(true, std::sync::atomic::Ordering::SeqCst);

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
    rebuild_after_shortcut_save(app.handle());

    assert!(state.ptt_key_held.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(hold(&app, KeyPhase::Released), CustomHoldTransition::Stop);
}

/// A save that removes the held binding ends that hold without its key-up:
/// its owner is gone and the hold is no longer marked held. (How its take
/// stops is pinned in `recording/hotkeys/hold_release_tests.rs`.)
#[test]
fn saving_shortcuts_without_the_held_binding_ends_the_hold() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let custom_hold = combo_binding(
        HOLD_ID,
        ShortcutAction::HoldToRecord,
        "CommandOrControl+Shift+H",
    );
    store_bindings(&app, vec![custom_hold]);
    rebuild_engine_bindings(app.handle());
    let state = app.state::<AppState>();
    assert_eq!(hold(&app, KeyPhase::Pressed), CustomHoldTransition::Start);
    state
        .ptt_key_held
        .store(true, std::sync::atomic::Ordering::SeqCst);

    store_bindings(&app, vec![]);
    rebuild_after_shortcut_save(app.handle());

    assert!(state.active_custom_hold_bindings.lock().unwrap().is_empty());
    assert!(!state.ptt_key_held.load(std::sync::atomic::Ordering::SeqCst));
}
