use super::test_support::*;
use super::*;

mod tests {
    use super::*;

    #[test]
    fn the_stale_row_repair_leaves_a_row_that_changed_under_the_same_id() {
        let (app, _root) = mock_app();
        let store = app.store("settings").unwrap();
        let planned = lone_binding("onboarding-primary-hold", TriggerKind::ModifierHold);
        let swapped = ShortcutBinding {
            modifier: Some(ModifierSpec {
                modifier: ModifierKind::Control,
                side: SideKind::Left,
            }),
            ..planned.clone()
        };
        store.set("hotkey", serde_json::json!("Alt+Space"));
        store.set(
            SHORTCUT_BINDINGS_KEY,
            serde_json::json!({ "bindings": [swapped.clone()] }),
        );

        assert_eq!(
            disable_stale_onboarding_binding(app.handle(), 0, &planned),
            Ok(false)
        );
        assert_eq!(
            read_shortcut_settings(app.handle()).unwrap().bindings,
            vec![swapped]
        );

        store.set(
            SHORTCUT_BINDINGS_KEY,
            serde_json::json!({ "bindings": [planned.clone()] }),
        );
        assert_eq!(
            disable_stale_onboarding_binding(app.handle(), 0, &planned),
            Ok(true)
        );
        assert!(!read_shortcut_settings(app.handle()).unwrap().bindings[0].enabled);
    }

    /// A modifier row and a custom combo share the onboarding id. Only the
    /// selected row is disabled; a failed save restores both rows exactly, in
    /// memory and on disk.
    #[cfg(unix)]
    #[test]
    fn the_stale_row_repair_touches_only_the_selected_duplicate_and_rolls_back_a_failed_save() {
        let (app, root) = mock_app();
        let store = app.store("settings").unwrap();
        let planned = lone_binding("onboarding-primary-hold", TriggerKind::ModifierHold);
        let combo = ShortcutBinding {
            id: "onboarding-primary-hold".into(),
            action: ShortcutAction::OpenDashboard,
            shortcut: "CommandOrControl+Shift+O".into(),
            trigger: ShortcutTrigger::Pressed,
            enabled: true,
            allow_risky_combo: false,
            trigger_kind: TriggerKind::Combo,
            modifier: None,
        };
        let rows = serde_json::json!({ "bindings": [planned.clone(), combo.clone()] });
        store.set("hotkey", serde_json::json!("Alt+Space"));
        store.set(SHORTCUT_BINDINGS_KEY, rows.clone());
        store.save().unwrap();

        fail_saves(root.path(), true);
        let failed = disable_stale_onboarding_binding(app.handle(), 0, &planned);
        fail_saves(root.path(), false);
        assert!(failed.is_err());
        assert_eq!(store.get(SHORTCUT_BINDINGS_KEY), Some(rows.clone()));
        assert_eq!(on_disk(root.path(), SHORTCUT_BINDINGS_KEY), Some(rows));

        assert_eq!(
            disable_stale_onboarding_binding(app.handle(), 0, &planned),
            Ok(true)
        );
        let saved = read_shortcut_settings(app.handle()).unwrap().bindings;
        assert!(!saved[0].enabled);
        assert_eq!(saved[1], combo);
        assert_eq!(
            disable_stale_onboarding_binding(app.handle(), 0, &planned),
            Ok(false)
        );
        assert_eq!(
            read_shortcut_settings(app.handle()).unwrap().bindings[1],
            combo
        );
    }

    #[test]
    fn a_legacy_migration_waits_for_a_save_and_does_not_undo_it() {
        use std::sync::mpsc;
        use std::time::Duration;

        let (app, _root) = mock_app();
        let store = app.store("settings").unwrap();
        store.set("hotkey", serde_json::json!("Alt+Space"));
        store.set(
            SHORTCUT_BINDINGS_KEY,
            serde_json::json!({ "bindings": [{
                "id": "legacy-tap",
                "action": "toggle_recording",
                "shortcut": "",
                "trigger": "pressed",
                "enabled": true,
                "allow_risky_combo": false,
                "trigger_kind": concat!("double", "_tap"),
                "modifier": { "modifier": "alt", "side": "right" },
            }]}),
        );
        let saved_by_user = vec![ShortcutBinding {
            id: "paste".to_string(),
            action: ShortcutAction::PasteLastTranscription,
            shortcut: "CommandOrControl+Shift+V".to_string(),
            trigger: ShortcutTrigger::Pressed,
            enabled: true,
            allow_risky_combo: false,
            trigger_kind: TriggerKind::Combo,
            modifier: None,
        }];

        let (inside, entered) = mpsc::channel();
        let writer_handle = app.handle().clone();
        let user_bindings = saved_by_user.clone();
        let writer = std::thread::spawn(move || {
            write_recording_keys(&writer_handle, |saved| {
                inside.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(200));
                Ok(RecordingKeys {
                    bindings: user_bindings,
                    ..saved.clone()
                })
            })
        });
        entered.recv().unwrap();
        let loaded = crate::commands::shortcuts::load_shortcut_settings(app.handle()).unwrap();

        assert!(writer.join().unwrap().is_ok());
        assert_eq!(loaded.bindings, saved_by_user);
        assert_eq!(
            read_shortcut_settings(app.handle()).unwrap().bindings,
            saved_by_user
        );
    }

    #[test]
    fn the_stale_row_repair_changes_only_that_rows_enabled_flag() {
        let (app, _root) = mock_app();
        let store = app.store("settings").unwrap();
        let planned = lone_binding("onboarding-primary-hold", TriggerKind::ModifierHold);
        let retired = serde_json::json!({
            "id": "retired",
            "action": "summon_assistant",
            "shortcut": "CommandOrControl+Shift+K",
            "trigger": "pressed",
            "enabled": true,
            "allow_risky_combo": false,
            "trigger_kind": "combo",
            "modifier": null,
        });
        let legacy_tap = serde_json::json!({
            "id": "legacy-tap",
            "action": "toggle_recording",
            "shortcut": "",
            "trigger": "pressed",
            "enabled": true,
            "allow_risky_combo": false,
            "trigger_kind": concat!("double", "_tap"),
            concat!("double", "_tap_ms"): 300,
            "modifier": { "modifier": "alt", "side": "right" },
        });
        let stored = serde_json::json!({ "bindings": [
            retired.clone(),
            legacy_tap.clone(),
            serde_json::to_value(&planned).unwrap(),
        ]});
        store.set("hotkey", serde_json::json!("Alt+Space"));
        store.set(SHORTCUT_BINDINGS_KEY, stored.clone());
        let decoded_index = read_shortcut_settings(app.handle())
            .unwrap()
            .bindings
            .iter()
            .position(|binding| *binding == planned)
            .unwrap();

        assert_eq!(
            disable_stale_onboarding_binding(app.handle(), decoded_index, &planned),
            Ok(true)
        );

        let mut expected = stored;
        expected["bindings"][2]["enabled"] = serde_json::json!(false);
        assert_eq!(store.get(SHORTCUT_BINDINGS_KEY), Some(expected));
    }

    #[test]
    fn migrating_a_legacy_binding_keeps_the_same_key_and_it_keeps_working() {
        let legacy = serde_json::json!({ "bindings": [{
            "id": "onboarding-primary-hold",
            "action": "toggle_recording",
            "shortcut": "",
            "trigger": "pressed",
            "enabled": true,
            "allow_risky_combo": false,
            "trigger_kind": concat!("double", "_tap"),
            concat!("double", "_tap_ms"): 300,
            "modifier": { "modifier": "alt", "side": "right" },
        }]});
        let migrated = crate::commands::shortcuts::decode_shortcut_settings_value(legacy)
            .unwrap()
            .settings
            .bindings;
        assert_eq!(migrated.len(), 1);
        let binding = &migrated[0];
        assert_eq!(binding.id, "onboarding-primary-hold");
        assert_eq!(binding.action, ShortcutAction::ToggleRecording);
        assert_eq!(binding.trigger_kind, TriggerKind::IsolatedTap);
        assert_eq!(
            binding.modifier,
            Some(ModifierSpec {
                modifier: ModifierKind::Alt,
                side: SideKind::Right,
            })
        );
        assert_eq!(
            check_recording_bindings(&migrated, &migrated, Platform::Windows),
            Ok(())
        );
    }
}
