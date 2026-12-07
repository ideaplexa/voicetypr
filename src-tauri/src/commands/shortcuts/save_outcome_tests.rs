//! MOI-1257: a shortcut save that fails part-way, or races another save,
//! leaves the store and the installed bindings agreeing, and says why.

use super::*;
use crate::trigger::engine_host::rebuild_engine_bindings;
use crate::trigger::policy::{write_recording_keys, RecordingKeys, NOT_SAVED};

type MockApp = tauri::App<tauri::test::MockRuntime>;

fn app(dir: &std::path::Path) -> MockApp {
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
    store.save().unwrap();
    app
}

/// Makes the store's file and folder read-only so the next save fails.
#[cfg(unix)]
fn fail_saves(root: &std::path::Path, failing: bool) {
    use std::os::unix::fs::PermissionsExt;
    let (file_mode, dir_mode) = if failing {
        (0o400, 0o500)
    } else {
        (0o600, 0o700)
    };
    let file = root.join("settings");
    if file.exists() {
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(file_mode)).unwrap();
    }
    std::fs::set_permissions(root, std::fs::Permissions::from_mode(dir_mode)).unwrap();
}

fn combo(id: &str, action: ShortcutAction, shortcut: &str) -> ShortcutBinding {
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

fn installed(app: &MockApp) -> Vec<(String, ShortcutAction, String)> {
    let mut ids: Vec<_> = app
        .state::<AppState>()
        .engine_bindings
        .lock()
        .unwrap()
        .iter()
        .map(|binding| {
            (
                binding.id.clone(),
                binding.action,
                format!("{:?}", binding.key),
            )
        })
        .collect();
    ids.sort_by(|a, b| a.0.cmp(&b.0));
    ids
}

fn stored(app: &MockApp) -> RecordingKeys {
    crate::trigger::policy::read_recording_keys(app.handle()).unwrap()
}

fn primary(value: &str, mode: PrimaryShortcutMode) -> SetPrimaryRecordingShortcutRequest {
    SetPrimaryRecordingShortcutRequest {
        kind: PrimaryShortcutKind::Combo,
        value: value.to_string(),
        mode,
    }
}

fn mode(app: &MockApp) -> crate::RecordingMode {
    *app.state::<AppState>().recording_mode.lock().unwrap()
}

#[cfg(unix)]
#[test]
fn a_shortcut_list_save_that_cannot_be_written_changes_nothing_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let open = combo(
        "open",
        ShortcutAction::OpenDashboard,
        "CommandOrControl+Shift+O",
    );
    save_shortcut_settings(
        app.handle(),
        ShortcutSettings {
            bindings: vec![open.clone()],
        },
        None,
    )
    .unwrap();
    let keys_before = stored(&app);
    let installed_before = installed(&app);

    fail_saves(dir.path(), true);
    let result = save_shortcut_settings(
        app.handle(),
        ShortcutSettings {
            bindings: vec![
                open,
                combo(
                    "copy",
                    ShortcutAction::CopyLastTranscription,
                    "CommandOrControl+Shift+C",
                ),
            ],
        },
        None,
    );
    fail_saves(dir.path(), false);

    assert_eq!(result.unwrap_err(), NOT_SAVED);
    assert_eq!(stored(&app), keys_before);
    assert_eq!(installed(&app), installed_before);
    // What is on disk is what the app holds: reading the file back changes nothing.
    app.store("settings").unwrap().reload().unwrap();
    assert_eq!(stored(&app), keys_before);
}

#[cfg(unix)]
#[test]
fn a_primary_save_that_cannot_be_written_changes_nothing_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    rebuild_engine_bindings(app.handle());
    let keys_before = stored(&app);
    let installed_before = installed(&app);

    fail_saves(dir.path(), true);
    let result = save_primary_recording_shortcut(
        app.handle(),
        &primary("CommandOrControl+Shift+K", PrimaryShortcutMode::Hold),
    );
    fail_saves(dir.path(), false);

    assert_eq!(result.unwrap_err(), NOT_SAVED);
    assert_eq!(stored(&app), keys_before);
    assert_eq!(installed(&app), installed_before);
    assert_eq!(mode(&app), crate::RecordingMode::Toggle);
}

#[test]
fn a_refused_primary_save_changes_nothing_and_gives_the_rules_reason() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    rebuild_engine_bindings(app.handle());
    let keys_before = stored(&app);
    let installed_before = installed(&app);

    let refusal = save_primary_recording_shortcut(
        app.handle(),
        &primary("Escape", PrimaryShortcutMode::Toggle),
    )
    .unwrap_err();

    assert_ne!(refusal, NOT_SAVED);
    assert!(!refusal.is_empty());
    assert_eq!(stored(&app), keys_before);
    assert_eq!(installed(&app), installed_before);
}

/// A settings save sent with a copy read before a primary save carries the old
/// primary; unless that action changed it, the newer primary stays.
#[test]
fn a_settings_save_from_an_older_copy_never_puts_back_the_old_primary() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let older_copy = crate::commands::settings::Settings {
        hotkey: "CommandOrControl+Shift+Space".to_string(),
        recording_mode: "toggle".to_string(),
        ..Default::default()
    };
    save_primary_recording_shortcut(
        app.handle(),
        &primary("CommandOrControl+Shift+K", PrimaryShortcutMode::Hold),
    )
    .unwrap();

    write_recording_keys(app.handle(), |saved| {
        Ok(crate::commands::settings::recording_keys_changed_by(
            &older_copy,
            &["theme".to_string()],
            saved,
        ))
    })
    .unwrap();
    rebuild_engine_bindings(app.handle());

    let keys = stored(&app);
    assert_eq!(keys.hotkey, "CommandOrControl+Shift+K");
    assert_eq!(keys.recording_mode, "push_to_talk");
    assert_eq!(mode(&app), crate::RecordingMode::PushToTalk);

    // An action that did change the mode still writes it.
    write_recording_keys(app.handle(), |saved| {
        Ok(crate::commands::settings::recording_keys_changed_by(
            &older_copy,
            &["recording_mode".to_string()],
            saved,
        ))
    })
    .unwrap();
    let keys = stored(&app);
    assert_eq!(keys.hotkey, "CommandOrControl+Shift+K");
    assert_eq!(keys.recording_mode, "toggle");
}

/// Two saves whose engine rebuilds run in the other order: the recording
/// guard ends on what the store holds, not on the first save's late copy.
#[test]
fn the_recording_mode_ends_on_the_last_save_whatever_order_the_rebuilds_run() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    // Save A (toggle) is written; save B (hold) is written and applied.
    write_recording_keys(app.handle(), |saved| {
        next_primary_keys(
            saved,
            &primary("CommandOrControl+Shift+K", PrimaryShortcutMode::Toggle),
        )
    })
    .unwrap();
    save_primary_recording_shortcut(
        app.handle(),
        &primary("CommandOrControl+Shift+J", PrimaryShortcutMode::Hold),
    )
    .unwrap();
    // A's apply runs last.
    rebuild_after_shortcut_save(app.handle());

    assert_eq!(stored(&app).recording_mode, "push_to_talk");
    assert_eq!(mode(&app), crate::RecordingMode::PushToTalk);
    let primary_installed = app
        .state::<AppState>()
        .engine_bindings
        .lock()
        .unwrap()
        .iter()
        .any(|binding| binding.action == ShortcutAction::HoldToRecord);
    assert!(
        primary_installed,
        "the hold primary of the last save is installed"
    );
}

/// The shortcut list is written whole. One made from a list read before a
/// primary save would undo it (re-enable the old primary row), so it is refused.
#[test]
fn a_shortcut_list_save_from_a_list_read_before_a_newer_save_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    save_primary_recording_shortcut(
        app.handle(),
        &SetPrimaryRecordingShortcutRequest {
            kind: PrimaryShortcutKind::BareModifier,
            value: "meta:right".to_string(),
            mode: PrimaryShortcutMode::Hold,
        },
    )
    .unwrap();
    let read_by_the_list = stored(&app).bindings;
    // Another window replaces the primary with a combo: the modifier row is turned off.
    save_primary_recording_shortcut(
        app.handle(),
        &primary("CommandOrControl+Shift+K", PrimaryShortcutMode::Hold),
    )
    .unwrap();
    let keys_before = stored(&app);
    let installed_before = installed(&app);

    let mut stale = read_by_the_list.clone();
    stale.push(combo(
        "open",
        ShortcutAction::OpenDashboard,
        "CommandOrControl+Shift+O",
    ));
    let refusal = save_shortcut_settings(
        app.handle(),
        ShortcutSettings { bindings: stale },
        Some(ShortcutSettings {
            bindings: read_by_the_list,
        }),
    )
    .unwrap_err();

    assert_eq!(refusal, crate::trigger::policy::SHORTCUTS_CHANGED);
    assert_eq!(stored(&app), keys_before);
    assert_eq!(installed(&app), installed_before);

    // Made from the current list, the same change saves.
    let mut current = keys_before.bindings.clone();
    current.push(combo(
        "open",
        ShortcutAction::OpenDashboard,
        "CommandOrControl+Shift+O",
    ));
    save_shortcut_settings(
        app.handle(),
        ShortcutSettings { bindings: current },
        Some(ShortcutSettings {
            bindings: keys_before.bindings,
        }),
    )
    .unwrap();
    assert!(installed(&app).iter().any(|(id, _, _)| id == "open"));
}

/// Another save of the settings file (any other setting, or its autosave) can
/// write the staged shortcut before this save fails. The file must not keep a
/// shortcut the engine never installed.
#[test]
fn a_primary_save_that_fails_after_another_save_wrote_it_leaves_the_file_as_installed() {
    use crate::trigger::policy::{BEFORE_COMMIT_SAVE, FAILING_COMMIT_SAVES};
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    rebuild_engine_bindings(app.handle());
    let keys_before = stored(&app);
    let installed_before = installed(&app);

    let foreign = app.handle().clone();
    BEFORE_COMMIT_SAVE.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            foreign.store("settings").unwrap().save().unwrap();
            FAILING_COMMIT_SAVES.with(|left| left.set(1));
        }))
    });
    let result = save_primary_recording_shortcut(
        app.handle(),
        &primary("CommandOrControl+Shift+K", PrimaryShortcutMode::Hold),
    );

    assert_eq!(result.unwrap_err(), NOT_SAVED);
    assert_eq!(installed(&app), installed_before);
    assert_eq!(stored(&app), keys_before);
    let on_disk: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.path().join("settings")).unwrap()).unwrap();
    assert_eq!(
        on_disk["hotkey"],
        serde_json::json!("CommandOrControl+Shift+Space")
    );
    assert_eq!(on_disk["recording_mode"], serde_json::json!("toggle"));
}

/// As above, but the file stays unwritable for the rollback's own save too:
/// once writes work again the file still ends up with what the engine runs.
#[cfg(unix)]
#[test]
fn a_rollback_whose_own_save_fails_still_reaches_the_file() {
    use crate::trigger::policy::BEFORE_COMMIT_SAVE;
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    rebuild_engine_bindings(app.handle());
    let installed_before = installed(&app);

    let foreign = app.handle().clone();
    let root = dir.path().to_path_buf();
    BEFORE_COMMIT_SAVE.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            foreign.store("settings").unwrap().save().unwrap();
            fail_saves(&root, true);
        }))
    });
    let result = save_primary_recording_shortcut(
        app.handle(),
        &primary("CommandOrControl+Shift+K", PrimaryShortcutMode::Hold),
    );
    fail_saves(dir.path(), false);
    assert_eq!(result.unwrap_err(), NOT_SAVED);
    assert_eq!(installed(&app), installed_before);

    let on_disk = || -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(dir.path().join("settings")).unwrap()).unwrap()
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while on_disk()["hotkey"] != serde_json::json!("CommandOrControl+Shift+Space")
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(
        on_disk()["hotkey"],
        serde_json::json!("CommandOrControl+Shift+Space")
    );
    assert_eq!(on_disk()["recording_mode"], serde_json::json!("toggle"));
}

/// After a failed save another save had already written, the file is ahead of
/// the engine. A later settings save that fails too reloads the store from the
/// file; that must not bring the shortcut the engine never installed back.
#[cfg(unix)]
#[test]
fn a_failed_settings_save_after_a_rolled_back_shortcut_keeps_the_installed_one() {
    use crate::trigger::policy::BEFORE_COMMIT_SAVE;
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    rebuild_engine_bindings(app.handle());
    let keys_before = stored(&app);
    let installed_before = installed(&app);

    let foreign = app.handle().clone();
    let root = dir.path().to_path_buf();
    BEFORE_COMMIT_SAVE.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            foreign.store("settings").unwrap().save().unwrap();
            fail_saves(&root, true);
        }))
    });
    let result = save_primary_recording_shortcut(
        app.handle(),
        &primary("CommandOrControl+Shift+K", PrimaryShortcutMode::Hold),
    );
    assert_eq!(result.unwrap_err(), NOT_SAVED);

    let store = app.store("settings").unwrap();
    store.set("pill_position", serde_json::json!([1, 2]));
    let generic =
        tauri::async_runtime::block_on(crate::commands::settings::persist_generic_settings(&store));
    assert!(generic.is_err());
    assert_eq!(stored(&app), keys_before);
    assert_eq!(installed(&app), installed_before);

    fail_saves(dir.path(), false);
    let on_disk = || -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(dir.path().join("settings")).unwrap()).unwrap()
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while on_disk()["hotkey"] != serde_json::json!("CommandOrControl+Shift+Space")
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(
        on_disk()["hotkey"],
        serde_json::json!("CommandOrControl+Shift+Space")
    );
    assert_eq!(on_disk()["recording_mode"], serde_json::json!("toggle"));
}
