use super::*;
fn item<'a>(items: &'a [Item], needle: &str) -> &'a Item {
    items.iter().find(|item| matches!(item, Item::Action { id, .. } | Item::Submenu { id, .. } if id == needle)).unwrap()
}
fn label(item: &Item) -> &str {
    match item {
        Item::Action { label, .. } | Item::Submenu { label, .. } => label,
        Item::Separator => "",
    }
}
fn children(item: &Item) -> &[Item] {
    match item {
        Item::Submenu { items, .. } => items,
        _ => panic!("Expected submenu"),
    }
}
#[test]
fn ready_platform_order_and_shortcut() {
    for windows in [false, true] {
        let s = Snapshot {
            windows,
            engine: "Parakeet TDT".into(),
            shortcut: if windows {
                "Ctrl+Alt+Space"
            } else {
                "⌥Space"
            }
            .into(),
            polish: "Clean".into(),
            updates: true,
            ..Default::default()
        };
        let items = build(&s);
        assert_eq!(
            label(&items[0]),
            format!(
                "● Ready · Parakeet TDT · on this {}",
                if windows { "PC" } else { "Mac" }
            )
        );
        assert!(label(item(&items, "dictate")).ends_with(&s.shortcut));
        let ids = items
            .iter()
            .filter_map(|i| match i {
                Item::Action { id, .. } | Item::Submenu { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            ids,
            [
                "status",
                "dictate",
                "polish",
                "models",
                "microphones",
                "languages",
                "copy_last_transcription",
                "nav_home",
                "nav_settings",
                "check_updates",
                "quit"
            ]
        );
    }
}
#[test]
fn lean_menu_has_no_removed_items_and_keeps_order_with_kept_clip() {
    let items = build(&Snapshot {
        blocked: Some("Microphone missing".into()),
        kept: Some(("clip".into(), Some("Whisper Tiny".into()))),
        has_history: true,
        updates: true,
        ..Default::default()
    });
    let ids = items
        .iter()
        .filter_map(|i| match i {
            Item::Action { id, .. } | Item::Submenu { id, .. } => Some(id.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        ids,
        [
            "status",
            "fix",
            "dictate",
            "retry_clip",
            "discard_clip",
            "polish",
            "models",
            "microphones",
            "languages",
            "copy_last_transcription",
            "nav_home",
            "nav_settings",
            "check_updates",
            "quit"
        ]
    );
    for removed in [
        "live_preview",
        "recording_mode",
        "nav_file",
        "recent",
        "paste_last",
        "nav_insights",
        "nav_help",
    ] {
        assert!(!ids.contains(&removed));
    }
    assert!(matches!(
        item(&items, "copy_last_transcription"),
        Item::Action { enabled: true, .. }
    ));
    assert!(matches!(
        item(&build(&Snapshot::default()), "copy_last_transcription"),
        Item::Action { enabled: false, .. }
    ));
}
#[test]
fn unsaved_dictation_actions_address_only_the_numbered_take() {
    for windows in [false, true] {
        let items = build(&Snapshot {
            windows,
            unsaved: vec![(42, false), (17, true)],
            ..Default::default()
        });
        let ready = item(&items, "held_42");
        assert!(label(ready).ends_with(" #42"));
        assert_eq!(label(item(children(ready), "held_copy_42")), "Copy");
        assert_eq!(label(item(children(ready), "held_discard_42")), "Discard");
        let failed = children(item(&items, "held_17"));
        let retry = label(item(failed, "held_copy_17"));
        assert!(retry.to_lowercase().contains("try again"));
        assert_eq!(label(item(failed, "held_discard_17")), "Discard");
    }
}

#[test]
fn recording_has_stop_and_clock_without_fix() {
    let s = Snapshot {
        recording: Some(7),
        blocked: Some("Mic busy".into()),
        ..Default::default()
    };
    let items = build(&s);
    assert_eq!(label(&items[0]), "● Recording · 0:07");
    assert!(label(item(&items, "dictate")).starts_with("Stop Dictation"));
    assert!(!items
        .iter()
        .any(|i| matches!(i, Item::Action { id, .. } if id == "fix")));
    assert_eq!(recording_label(67), "● Recording · 1:07");
}
#[test]
fn blocked_and_kept_are_keyboard_actions() {
    let s = Snapshot {
        blocked: Some("Microphone missing".into()),
        kept: Some(("opaque".into(), Some("Whisper Tiny".into()))),
        ..Default::default()
    };
    let items = build(&s);
    assert_eq!(label(&items[0]), "● Microphone missing");
    assert_eq!(label(&items[1]), "Fix…");
    assert_eq!(
        label(item(&items, "retry_opaque")),
        "Retry Last Dictation with Whisper Tiny"
    );
    assert_eq!(
        label(item(&items, "discard_opaque")),
        "Discard Last Recording"
    );
}
#[test]
fn the_microphone_menu_names_the_input_a_dictation_would_use() {
    let mut s = Snapshot {
        devices: vec![
            "Wireless Microphone".into(),
            "MacBook Pro Microphone".into(),
        ],
        default_mic: Some("MacBook Pro Microphone".into()),
        ..Snapshot::default()
    };
    let items = build(&s);
    let mics = item(&items, "microphones");
    assert_eq!(label(mics), "Microphone: MacBook Pro Microphone");
    assert_eq!(
        label(item(children(mics), "microphone_default")),
        "System Default (MacBook Pro Microphone)"
    );

    s.default_mic = Some("Wireless Microphone".into());
    assert_eq!(
        label(item(&build(&s), "microphones")),
        "Microphone: Wireless Microphone"
    );

    s.mic = Some("AirPods Pro".into());
    let items = build(&s);
    let mics = item(&items, "microphones");
    assert_eq!(label(mics), "Microphone: Wireless Microphone");
    assert!(matches!(
        item(children(mics), "microphone_AirPods Pro"),
        Item::Action { label, enabled: false, checked: Some(true), .. } if label == "AirPods Pro (not connected)"
    ));

    s.devices.push("AirPods Pro".into());
    assert_eq!(
        label(item(&build(&s), "microphones")),
        "Microphone: AirPods Pro"
    );
}
#[test]
fn no_models_still_has_download_and_system_mic() {
    let items = build(&Snapshot::default());
    assert!(matches!(
        item(children(item(&items, "models")), "nav_models"),
        Item::Action { enabled: true, .. }
    ));
    assert!(matches!(
        item(children(item(&items, "microphones")), "microphone_default"),
        Item::Action {
            checked: Some(true),
            ..
        }
    ));
}
#[test]
fn groups_remote_and_cloud_in_engine_menu() {
    let s = Snapshot {
        engines: vec![
            ("tiny".into(), "Whisper Tiny".into(), "local".into(), false),
            ("soniox".into(), "Soniox".into(), "cloud".into(), false),
            (
                "remote_lan".into(),
                "Studio · Parakeet TDT".into(),
                "network".into(),
                true,
            ),
        ],
        ..Default::default()
    };
    let items = build(&s);
    let engines = children(item(&items, "models"));
    assert!(matches!(
        item(engines, "header_network"),
        Item::Action { enabled: false, .. }
    ));
    assert!(matches!(
        item(engines, "model_remote_lan"),
        Item::Action {
            checked: Some(true),
            ..
        }
    ));
}
#[test]
fn many_languages_caps_at_eight_and_links_to_transcription() {
    let s = Snapshot {
        language: "3".into(),
        languages: (0..12)
            .map(|n| (n.to_string(), format!("Language {n}")))
            .collect(),
        ..Default::default()
    };
    let items = build(&s);
    let languages = children(item(&items, "languages"));
    assert_eq!(languages.len(), 9);
    assert!(matches!(
        item(languages, "language_3"),
        Item::Action {
            checked: Some(true),
            ..
        }
    ));
    assert_eq!(label(languages.last().unwrap()), "More…");
}
#[test]
fn busy_kept_clip_keeps_discard_accessible() {
    let items = build(&Snapshot {
        kept: Some(("clip".into(), Some("Whisper Tiny".into()))),
        kept_busy: true,
        ..Default::default()
    });
    assert!(items
        .iter()
        .any(|i| matches!(i, Item::Action { id, enabled: false, .. } if id == "retry_clip")));
    assert!(items
        .iter()
        .any(|i| matches!(i, Item::Action { id, enabled: true, .. } if id == "discard_clip")));
}

#[test]
fn the_status_line_names_where_the_selected_engine_runs() {
    let status = |windows, engine: &str, location| {
        label(
            &build(&Snapshot {
                windows,
                engine: engine.into(),
                location,
                ..Default::default()
            })[0],
        )
        .to_owned()
    };
    use EngineLocation::*;
    assert_eq!(
        status(false, "Parakeet", ThisComputer),
        "● Ready · Parakeet · on this Mac"
    );
    assert_eq!(
        status(true, "Parakeet", ThisComputer),
        "● Ready · Parakeet · on this PC"
    );
    for windows in [false, true] {
        assert_eq!(status(windows, "Soniox", Cloud), "● Ready · Soniox · cloud");
        assert_eq!(
            status(windows, "Parakeet", Remote("Studio Mac".into())),
            "● Ready · Parakeet · on Studio Mac"
        );
    }
}
#[test]
fn a_licence_still_being_checked_is_neither_ready_nor_a_problem_to_fix() {
    let items = build(&Snapshot {
        checking: true,
        ..Default::default()
    });
    assert_eq!(label(&items[0]), "● Checking your license…");
    assert!(!items
        .iter()
        .any(|i| matches!(i, Item::Action { id, .. } if id == "fix")));
}
#[test]
fn a_kept_clip_can_be_retried_on_the_engine_that_failed() {
    let items = build(&Snapshot {
        kept: Some(("clip".into(), None)),
        ..Default::default()
    });
    assert!(matches!(
        item(&items, "retry_clip"),
        Item::Action { enabled: true, label, .. } if label == "Retry Last Dictation"
    ));
}
#[test]
fn polish_left_on_without_a_provider_says_it_needs_setup() {
    let items = build(&Snapshot {
        polish: "Clean".into(),
        polish_needs_setup: true,
        ..Default::default()
    });
    assert_eq!(label(item(&items, "polish")), "Polish: Needs Setup");
}
#[test]
fn the_active_language_leads_the_short_list() {
    let mut s = Snapshot {
        language: "9".into(),
        languages: (0..12)
            .map(|n| (n.to_string(), format!("Language {n}")))
            .collect(),
        ..Default::default()
    };
    let items = build(&s);
    let languages = children(item(&items, "languages"));
    assert_eq!(label(&languages[0]), "Language 9");
    assert!(matches!(
        &languages[0],
        Item::Action {
            checked: Some(true),
            ..
        }
    ));
    assert_eq!(label(&languages[1]), "Language 0");
    assert_eq!(languages.len(), 9);

    // A language the source does not list leaves the usual order alone.
    s.language = "xx".into();
    assert_eq!(
        label(&children(item(&build(&s), "languages"))[0]),
        "Language 0"
    );
}
