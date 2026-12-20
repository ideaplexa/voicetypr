use super::test_support::*;
use super::*;

mod tests {
    use super::*;

    #[test]
    fn dictate_and_send_gets_the_recording_shortcut_checks() {
        let mut binding = lone_binding("send", TriggerKind::IsolatedTap);
        binding.action = ShortcutAction::DictateAndSend;
        assert_eq!(
            RecordingShortcut::from_binding(&binding),
            Some(lone(Gesture::Tap))
        );
        binding.action = ShortcutAction::CopyLastTranscription;
        assert_eq!(RecordingShortcut::from_binding(&binding), None);
    }

    #[test]
    fn windows_refuses_a_lone_modifier_tap_or_hold_and_suggests_control_space() {
        for gesture in [Gesture::Tap, Gesture::Hold] {
            assert_eq!(
                recording_shortcut_verdict(&lone(gesture), Platform::Windows),
                Verdict::Refused {
                    reason: RefusalReason::LoneModifierUnreliable,
                    message: WINDOWS_LONE_MODIFIER.to_string(),
                    suggested: Some("Control+Space".to_string()),
                }
            );
        }
    }

    #[test]
    fn macos_accepts_a_lone_modifier_tap_or_hold() {
        for gesture in [Gesture::Tap, Gesture::Hold] {
            assert_eq!(
                recording_shortcut_verdict(&lone(gesture), Platform::MacOs),
                Verdict::Ok
            );
        }
    }

    #[test]
    fn combos_and_safe_single_keys_follow_the_existing_validation_on_both_platforms() {
        for platform in [Platform::MacOs, Platform::Windows] {
            for ok in ["Alt+Space", "CommandOrControl+Shift+Space", "F5", "Numpad1"] {
                assert_eq!(
                    recording_shortcut_verdict(&combo(ok), platform),
                    Verdict::Ok,
                    "{ok}"
                );
            }
            assert_eq!(
                reason(recording_shortcut_verdict(&combo("A"), platform)),
                Some(RefusalReason::TypingKey)
            );
            assert_eq!(
                reason(recording_shortcut_verdict(&combo("Escape"), platform)),
                Some(RefusalReason::ReservedEscape)
            );
            for invalid in ["", "Alt", "Shift+A+B"] {
                assert_eq!(
                    reason(recording_shortcut_verdict(&combo(invalid), platform)),
                    Some(RefusalReason::Invalid),
                    "{invalid}"
                );
            }
        }
    }

    #[test]
    fn a_refusal_suggests_this_platforms_default_shortcut() {
        let Verdict::Refused { suggested, .. } =
            recording_shortcut_verdict(&combo("A"), Platform::current())
        else {
            panic!("a typing key must be refused");
        };
        assert_eq!(suggested.as_deref(), Some(FALLBACK_PRIMARY));
        let Verdict::Refused { suggested, .. } =
            recording_shortcut_verdict(&combo("A"), Platform::MacOs)
        else {
            panic!("a typing key must be refused");
        };
        assert_eq!(suggested.as_deref(), Some("Alt+Space"));
    }

    #[test]
    fn verdict_serializes_to_the_shape_the_screens_read() {
        assert_eq!(
            serde_json::to_value(Verdict::Ok).unwrap(),
            serde_json::json!({ "ok": true })
        );
        assert_eq!(
            serde_json::to_value(recording_shortcut_verdict(
                &lone(Gesture::Tap),
                Platform::Windows
            ))
            .unwrap(),
            serde_json::json!({
                "ok": false,
                "reason": "lone_modifier_unreliable",
                "message": WINDOWS_LONE_MODIFIER,
                "suggested": "Control+Space",
            })
        );
        let parsed: RecordingShortcut = serde_json::from_value(serde_json::json!({
            "kind": "lone_modifier", "modifier": "alt", "side": "right", "gesture": "hold"
        }))
        .unwrap();
        assert_eq!(parsed, lone(Gesture::Hold));
    }

    #[test]
    fn saving_shortcuts_on_windows_refuses_a_new_lone_modifier_recording_binding() {
        for kind in [TriggerKind::ModifierHold, TriggerKind::IsolatedTap] {
            assert_eq!(
                check_recording_bindings(&[lone_binding("new", kind)], &[], Platform::Windows),
                Err(WINDOWS_LONE_MODIFIER.to_string())
            );
            assert_eq!(
                check_recording_bindings(&[lone_binding("new", kind)], &[], Platform::MacOs),
                Ok(())
            );
        }
    }

    #[test]
    fn a_copy_of_a_saved_lone_modifier_row_is_checked_like_a_new_one() {
        let row = lone_binding("my-hold", TriggerKind::ModifierHold);
        let saved = RecordingKeys {
            bindings: vec![row.clone()],
            ..keys("Control+Space", "toggle", false, None)
        };
        let next = RecordingKeys {
            bindings: vec![row.clone(), row],
            ..saved.clone()
        };
        assert_eq!(
            settle_recording_keys(next.clone(), &saved, Platform::Windows),
            Err(WINDOWS_LONE_MODIFIER.to_string())
        );
        assert_eq!(
            check_recording_bindings(&next.bindings, &saved.bindings, Platform::Windows),
            Err(WINDOWS_LONE_MODIFIER.to_string())
        );
        assert!(settle_recording_keys(saved.clone(), &saved, Platform::Windows).is_ok());
    }

    #[test]
    fn saving_shortcuts_on_windows_keeps_an_already_saved_lone_modifier() {
        let saved = lone_binding("onboarding-primary-hold", TriggerKind::ModifierHold);
        assert_eq!(
            check_recording_bindings(
                std::slice::from_ref(&saved),
                std::slice::from_ref(&saved),
                Platform::Windows
            ),
            Ok(())
        );
        let switched_to_tap = lone_binding("onboarding-primary-hold", TriggerKind::IsolatedTap);
        assert!(check_recording_bindings(&[switched_to_tap], &[saved], Platform::Windows).is_err());
    }

    #[test]
    fn a_recording_key_is_checked_when_it_changes_or_becomes_active() {
        for platform in [Platform::MacOs, Platform::Windows] {
            assert!(check_changed_combo("A", None, platform).is_err());
            assert!(check_changed_combo("Escape", Some("Alt+Space"), platform).is_err());
            assert_eq!(check_changed_combo("F5", None, platform), Ok(()));
            assert_eq!(check_changed_combo("A", Some("A"), platform), Ok(()));
        }
    }

    #[test]
    fn a_kept_push_to_talk_key_is_checked_when_it_becomes_active() {
        let saved = keys("Alt+Space", "toggle", false, Some("A"));
        let next = keys("Alt+Space", "push_to_talk", true, Some("A"));
        assert!(check_recording_keys(&next, &saved, Platform::MacOs).is_err());
        assert_eq!(check_recording_keys(&next, &next, Platform::MacOs), Ok(()));
        assert_eq!(
            check_recording_keys(&saved, &saved, Platform::MacOs),
            Ok(())
        );
    }

    #[test]
    fn a_changed_push_to_talk_key_is_checked_even_while_dormant() {
        let saved = keys("Alt+Space", "toggle", false, Some("F5"));
        let next = keys("Alt+Space", "toggle", false, Some("A"));
        assert!(check_recording_keys(&next, &saved, Platform::Windows).is_err());
    }

    #[test]
    fn only_the_exact_empty_hotkey_skips_the_rule() {
        let saved = keys("Alt+Space", "toggle", false, None);
        assert_eq!(
            check_recording_keys(&keys("", "toggle", false, None), &saved, Platform::MacOs),
            Ok(())
        );
        assert!(
            check_recording_keys(&keys("  ", "toggle", false, None), &saved, Platform::MacOs)
                .is_err()
        );
    }

    #[test]
    fn recording_bindings_in_the_next_state_go_through_the_rule() {
        let saved = keys("Alt+Space", "toggle", false, None);
        let next = RecordingKeys {
            bindings: vec![lone_binding("new", TriggerKind::ModifierHold)],
            ..saved.clone()
        };
        assert_eq!(
            check_recording_keys(&next, &saved, Platform::Windows),
            Err(WINDOWS_LONE_MODIFIER.to_string())
        );
    }

    #[test]
    fn saving_shortcuts_ignores_disabled_and_non_recording_bindings() {
        let mut disabled = lone_binding("off", TriggerKind::ModifierHold);
        disabled.enabled = false;
        let mut paste = lone_binding("paste", TriggerKind::IsolatedTap);
        paste.action = ShortcutAction::PasteLastTranscription;
        assert_eq!(
            check_recording_bindings(&[disabled, paste], &[], Platform::Windows),
            Ok(())
        );
    }
}
