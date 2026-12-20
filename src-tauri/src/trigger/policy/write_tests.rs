use super::test_support::*;
use super::*;

mod tests {
    use super::*;

    #[test]
    fn overlapping_writes_cannot_combine_into_an_unchecked_push_to_talk_key() {
        use std::sync::mpsc;
        use std::time::Duration;

        let (app, _root) = mock_app();
        let store = app.store("settings").unwrap();
        store.set("hotkey", serde_json::json!("Alt+Space"));
        store.set("recording_mode", serde_json::json!("toggle"));
        store.set("use_different_ptt_key", serde_json::json!(false));
        store.set("ptt_hotkey", serde_json::json!("A"));

        let (inside, entered) = mpsc::channel();
        let first_handle = app.handle().clone();
        let first = std::thread::spawn(move || {
            write_recording_keys(&first_handle, |saved| {
                inside.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(200));
                Ok(RecordingKeys {
                    use_different_ptt_key: true,
                    ..saved.clone()
                })
            })
        });
        entered.recv().unwrap();
        let mut seen_switch = None;
        let second = write_recording_keys(app.handle(), |saved| {
            seen_switch = Some(saved.use_different_ptt_key);
            Ok(RecordingKeys {
                recording_mode: "push_to_talk".to_string(),
                ..saved.clone()
            })
        });

        assert!(first.join().unwrap().is_ok());
        assert_eq!(seen_switch, Some(true));
        assert!(second.is_err());
        assert_eq!(
            store.get("recording_mode"),
            Some(serde_json::json!("toggle"))
        );
    }

    #[test]
    fn the_engine_reads_recording_keys_only_between_writes() {
        use std::sync::mpsc;
        use std::time::Duration;

        let (app, _root) = mock_app();
        let store = app.store("settings").unwrap();
        store.set("hotkey", serde_json::json!("Alt+Space"));
        store.set("recording_mode", serde_json::json!("toggle"));
        store.set("ptt_hotkey", serde_json::json!("F5"));

        let (inside, entered) = mpsc::channel();
        let writer_handle = app.handle().clone();
        let writer = std::thread::spawn(move || {
            write_recording_keys(&writer_handle, |saved| {
                inside.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(200));
                Ok(RecordingKeys {
                    recording_mode: "push_to_talk".to_string(),
                    use_different_ptt_key: true,
                    ..saved.clone()
                })
            })
        });
        entered.recv().unwrap();
        let read = read_recording_keys(app.handle()).unwrap();

        assert!(writer.join().unwrap().is_ok());
        assert_eq!(read.recording_mode, "push_to_talk");
        assert!(read.use_different_ptt_key);
    }

    #[test]
    fn an_untouched_padded_id_lone_modifier_survives_an_unrelated_edit_on_windows() {
        let mut padded = lone_binding(" onboarding-primary-hold ", TriggerKind::ModifierHold);
        padded.shortcut = String::new();
        let paste = ShortcutBinding {
            id: "paste".to_string(),
            action: ShortcutAction::PasteLastTranscription,
            shortcut: "CommandOrControl+Shift+V".to_string(),
            trigger: ShortcutTrigger::Pressed,
            enabled: true,
            allow_risky_combo: false,
            trigger_kind: TriggerKind::Combo,
            modifier: None,
        };
        let saved = RecordingKeys {
            bindings: vec![padded.clone(), paste.clone()],
            ..keys("Alt+Space", "toggle", false, None)
        };
        let edited_paste = ShortcutBinding {
            shortcut: " CommandOrControl+Shift+B ".to_string(),
            ..paste
        };
        let next = RecordingKeys {
            bindings: vec![padded.clone(), edited_paste],
            ..saved.clone()
        };

        let settled = settle_recording_keys(next, &saved, Platform::Windows).unwrap();

        assert_eq!(settled.bindings[0], padded);
        assert_eq!(settled.bindings[1].shortcut, "CommandOrControl+Shift+B");
    }

    #[cfg(unix)]
    #[test]
    fn a_settings_save_that_fails_to_write_leaves_every_setting_as_it_was() {
        let (app, root) = mock_app();
        let store = app.store("settings").unwrap();
        store.set("hotkey", serde_json::json!("Alt+Space"));
        store.set("theme", serde_json::json!("light"));
        store.set("sharing_password", serde_json::json!("legacy"));
        store.save().unwrap();
        let file_before = std::fs::read(root.path().join("settings")).unwrap();

        fail_saves(root.path(), true);
        let result = write_recording_keys_with(
            app.handle(),
            |saved| {
                Ok(RecordingKeys {
                    recording_mode: "push_to_talk".to_string(),
                    ..saved.clone()
                })
            },
            |store| {
                store.set("theme", serde_json::json!("dark"));
                store.set("launch_at_startup", serde_json::json!(true));
                store.delete("sharing_password");
                Ok(())
            },
            "not saved",
        );
        fail_saves(root.path(), false);

        assert_eq!(result.unwrap_err(), "not saved");
        assert_eq!(
            std::fs::read(root.path().join("settings")).unwrap(),
            file_before
        );
        assert_eq!(store.get("theme"), Some(serde_json::json!("light")));
        assert_eq!(store.get("launch_at_startup"), None);
        assert_eq!(
            store.get("sharing_password"),
            Some(serde_json::json!("legacy"))
        );
        assert_eq!(store.get("recording_mode"), None);
    }

    #[test]
    fn a_settings_save_that_fails_part_way_through_staging_writes_nothing() {
        let (app, root) = mock_app();
        let store = app.store("settings").unwrap();
        store.set("theme", serde_json::json!("light"));
        store.save().unwrap();
        let file_before = std::fs::read(root.path().join("settings")).unwrap();

        let result = write_recording_keys_with(
            app.handle(),
            |saved| Ok(saved.clone()),
            |store| {
                store.set("theme", serde_json::json!("dark"));
                Err("staging failed".to_string())
            },
            "not saved",
        );

        assert_eq!(result.unwrap_err(), "staging failed");
        assert_eq!(store.get("theme"), Some(serde_json::json!("light")));
        assert_eq!(
            std::fs::read(root.path().join("settings")).unwrap(),
            file_before
        );
    }

    #[test]
    fn a_settings_save_writes_its_settings_and_recording_keys_together() {
        let (app, root) = mock_app();
        let store = app.store("settings").unwrap();
        store.set("hotkey", serde_json::json!("Alt+Space"));
        store.save().unwrap();

        write_recording_keys_with(
            app.handle(),
            |saved| {
                Ok(RecordingKeys {
                    recording_mode: "push_to_talk".to_string(),
                    ..saved.clone()
                })
            },
            |store| {
                store.set("theme", serde_json::json!("dark"));
                Ok(())
            },
            "not saved",
        )
        .unwrap();

        let text = std::fs::read_to_string(root.path().join("settings")).unwrap();
        let saved: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(saved["theme"], serde_json::json!("dark"));
        assert_eq!(saved["recording_mode"], serde_json::json!("push_to_talk"));
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_write_restores_recording_keys_exactly_even_ones_that_were_absent() {
        let (app, root) = mock_app();
        let store = app.store("settings").unwrap();
        store.set("hotkey", serde_json::json!("Alt+Space"));
        store.save().unwrap();
        assert_eq!(store.get("recording_mode"), None);

        fail_saves(root.path(), true);
        let result = write_recording_keys(app.handle(), |saved| {
            Ok(RecordingKeys {
                recording_mode: "push_to_talk".to_string(),
                ..saved.clone()
            })
        });
        fail_saves(root.path(), false);

        assert!(result.is_err());
        assert_eq!(store.get("recording_mode"), None);
        assert_eq!(store.get("hotkey"), Some(serde_json::json!("Alt+Space")));
    }

    #[cfg(unix)]
    #[test]
    fn a_generic_save_that_fails_leaves_no_recording_change_even_after_a_primary_save() {
        let (app, root) = mock_app();
        let store = app.store("settings").unwrap();
        store.set("hotkey", serde_json::json!("Alt+Space"));
        store.set("recording_mode", serde_json::json!("toggle"));
        store.set("use_different_ptt_key", serde_json::json!(false));
        store.save().unwrap();
        let generic = |saved: &RecordingKeys| {
            Ok(RecordingKeys {
                use_different_ptt_key: true,
                ptt_hotkey: Some("F6".to_string()),
                ..saved.clone()
            })
        };

        check_recording_keys_now(app.handle(), generic).unwrap();
        write_recording_keys(app.handle(), |saved| {
            Ok(RecordingKeys {
                recording_mode: "push_to_talk".to_string(),
                ..saved.clone()
            })
        })
        .unwrap();
        assert_eq!(on_disk(root.path(), "ptt_hotkey"), None);
        assert_eq!(store.get("ptt_hotkey"), None);

        fail_saves(root.path(), true);
        let result = write_recording_keys(app.handle(), generic);
        fail_saves(root.path(), false);

        assert!(result.is_err());
        assert_eq!(store.get("ptt_hotkey"), None);
        assert_eq!(
            store.get("use_different_ptt_key"),
            Some(serde_json::json!(false))
        );
        assert_eq!(on_disk(root.path(), "ptt_hotkey"), None);
        assert_eq!(
            on_disk(root.path(), "recording_mode"),
            Some(serde_json::json!("push_to_talk"))
        );
    }
}
