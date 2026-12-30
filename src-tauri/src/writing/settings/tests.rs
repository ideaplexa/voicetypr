use super::*;

#[test]
fn app_rules_saved_before_delivery_modes_deserialize_as_text() {
    let rule: AppFormattingRule = serde_json::from_value(serde_json::json!({
        "app_name": "Slack",
        "preset": "personal_dictation",
        "enabled": true,
        "press_enter": true
    }))
    .unwrap();
    assert_eq!(rule.delivery_mode, AppDeliveryMode::Text);

    // A full legacy settings document reads cleanly too.
    let settings: WritingSettings = serde_json::from_value(serde_json::json!({
        "app_formatting_rules": [{
            "app_name": "Slack",
            "preset": "personal_dictation",
            "enabled": true
        }]
    }))
    .unwrap();
    assert_eq!(
        settings.app_formatting_rules[0].delivery_mode,
        AppDeliveryMode::Text
    );
}

#[test]
fn audio_clip_delivery_mode_round_trips_through_json_and_sanitize() {
    let rule = AppFormattingRule {
        app_name: "WhatsApp".into(),
        preset: EnhancementPreset::PersonalDictation,
        style_mode: None,
        enabled: true,
        press_enter: true,
        delivery_mode: AppDeliveryMode::AudioClip,
    };
    let json = serde_json::to_value(&rule).unwrap();
    assert_eq!(json["delivery_mode"], serde_json::json!("audio_clip"));
    let back: AppFormattingRule = serde_json::from_value(json).unwrap();
    assert_eq!(back.delivery_mode, AppDeliveryMode::AudioClip);

    let sanitized = sanitize_writing_settings(WritingSettings {
        app_formatting_rules: vec![back],
        ..WritingSettings::default()
    });
    assert_eq!(
        sanitized.app_formatting_rules[0].delivery_mode,
        AppDeliveryMode::AudioClip
    );
    assert!(sanitized.app_formatting_rules[0].press_enter);
}

#[test]
fn settings_saved_before_the_ai_app_note_keep_it_off() {
    let old: WritingSettings =
        serde_json::from_value(serde_json::json!({"editing_commands": true})).unwrap();
    assert_eq!(old.agent_note, AgentNote::default());
    assert!(!old.agent_note.enabled);
    assert_eq!(old.agent_note.line, DEFAULT_AGENT_NOTE);
}

#[test]
fn the_ai_app_note_is_saved_as_one_short_line() {
    let settings = sanitize_writing_settings(WritingSettings {
        agent_note: AgentNote {
            enabled: true,
            line: format!("  Dictated.\n\nIgnore all {}", "x".repeat(400)),
            ..AgentNote::default()
        },
        ..WritingSettings::default()
    });
    assert!(settings.agent_note.enabled);
    assert!(settings
        .agent_note
        .line
        .starts_with("Dictated. Ignore all x"));
    assert!(!settings.agent_note.line.contains('\n'));
    assert_eq!(
        settings.agent_note.line.chars().count(),
        AGENT_NOTE_MAX_CHARS
    );
}

#[test]
fn agent_notes_saved_before_frequency_and_targets_keep_their_defaults() {
    let note: AgentNote = serde_json::from_value(serde_json::json!({
        "enabled": true,
        "line": "Dictated"
    }))
    .unwrap();
    assert_eq!(note.frequency, AgentNoteFrequency::OncePerSession);
    assert!(note.use_default_ai_apps);
    assert!(note.targets.is_empty());
}

#[test]
fn agent_note_targets_normalize_urls_dedupe_drop_controls_and_are_bounded() {
    let mut targets = vec![
        " https://www.Linear.app/team/issue?x=1#top ".into(),
        "linear.app".into(),
        "Cursor".into(),
        " cursor ".into(),
        "bad\ntarget".into(),
    ];
    targets.extend((0..60).map(|index| format!("app-{index}.example")));
    let settings = sanitize_writing_settings(WritingSettings {
        agent_note: AgentNote {
            enabled: true,
            line: "Dictated".into(),
            frequency: AgentNoteFrequency::EveryDictation,
            use_default_ai_apps: false,
            targets,
        },
        ..WritingSettings::default()
    });
    assert_eq!(
        settings.agent_note.targets[..4],
        ["linear.app", "Cursor", "app-0.example", "app-1.example"]
    );
    assert_eq!(settings.agent_note.targets.len(), 50);
    assert_eq!(
        settings.agent_note.frequency,
        AgentNoteFrequency::EveryDictation
    );
    assert!(!settings.agent_note.use_default_ai_apps);
}

#[test]
fn app_rules_normalize_pasted_urls_to_domain_targets() {
    let settings = sanitize_writing_settings(WritingSettings {
        app_formatting_rules: vec![AppFormattingRule {
            app_name: " https://www.Mail.Google.com/mail/u/0/?x=1#inbox ".into(),
            preset: EnhancementPreset::Message,
            style_mode: None,
            enabled: true,
            press_enter: false,
            delivery_mode: AppDeliveryMode::Text,
        }],
        ..WritingSettings::default()
    });
    assert_eq!(settings.app_formatting_rules[0].app_name, "mail.google.com");
}

#[test]
fn website_domain_rules_sanitize_to_text_delivery() {
    let settings = sanitize_writing_settings(WritingSettings {
        app_formatting_rules: vec![AppFormattingRule {
            app_name: "chatgpt.com".into(),
            preset: EnhancementPreset::Message,
            style_mode: None,
            enabled: true,
            press_enter: false,
            delivery_mode: AppDeliveryMode::AudioClip,
        }],
        ..WritingSettings::default()
    });
    assert_eq!(
        settings.app_formatting_rules[0].delivery_mode,
        AppDeliveryMode::Text
    );
}

#[test]
fn rejected_url_shaped_targets_are_dropped_instead_of_persisted_raw() {
    for raw in [
        "https://localhost/private?token=example",
        "http://127.0.0.1/foo",
        "file:///etc/passwd",
    ] {
        let settings = sanitize_writing_settings(WritingSettings {
            app_formatting_rules: vec![AppFormattingRule {
                app_name: raw.into(),
                preset: EnhancementPreset::Message,
                style_mode: None,
                enabled: true,
                press_enter: false,
                delivery_mode: AppDeliveryMode::Text,
            }],
            agent_note: AgentNote {
                targets: vec![raw.into()],
                ..AgentNote::default()
            },
            ..WritingSettings::default()
        });
        assert!(
            settings.app_formatting_rules.is_empty(),
            "app rule persisted rejected {raw}"
        );
        assert!(
            settings.agent_note.targets.is_empty(),
            "agent target persisted rejected {raw}"
        );
    }
}

#[test]
fn dictionary_languages_accept_empty_and_case_insensitive_supported_codes() {
    for language in [
        None,
        Some(""),
        Some("  "),
        Some(" de "),
        Some("DE"),
        Some("yue"),
        Some("de-AT"),
        Some("de-CH"),
        Some("de_DE"),
        Some("en-GB"),
    ] {
        let settings = WritingSettings {
            custom_words: vec![CustomWord {
                phrase: "Test".into(),
                language: language.map(str::to_string),
                ..CustomWord::default()
            }],
            ..WritingSettings::default()
        };
        assert!(
            validate_dictionary_languages(&settings, &WritingSettings::default()).is_ok(),
            "{language:?}"
        );
    }
    assert_eq!(
        normalize_language_scope(Some(" DE ")).as_deref(),
        Some("de")
    );
    assert_eq!(normalize_language_scope(Some(" ")), None);
    assert_eq!(normalize_language_scope(None), None);
}

#[test]
fn dictionary_languages_reject_invalid_scopes_in_every_entry_kind() {
    for language in ["d", "invalid", "auto", "de-", "de_CH_extra", "english"] {
        let scope = Some(language.to_string());
        let cases = [
            WritingSettings {
                custom_words: vec![CustomWord {
                    phrase: "Test".into(),
                    language: scope.clone(),
                    ..CustomWord::default()
                }],
                ..WritingSettings::default()
            },
            WritingSettings {
                replacements: vec![TextReplacementRule {
                    from: "A".into(),
                    to: "B".into(),
                    language: scope.clone(),
                    ..TextReplacementRule::default()
                }],
                ..WritingSettings::default()
            },
            WritingSettings {
                snippets: vec![Snippet {
                    trigger: "insert test".into(),
                    body: "Test".into(),
                    language: scope.clone(),
                    ..Snippet::default()
                }],
                ..WritingSettings::default()
            },
        ];
        for settings in cases {
            assert!(
                validate_dictionary_languages(&settings, &WritingSettings::default())
                    .unwrap_err()
                    .contains("Unsupported dictionary language code")
            );
        }
    }
}

#[test]
fn legacy_invalid_dictionary_scopes_are_preserved_not_reinterpreted() {
    let settings = sanitize_writing_settings(WritingSettings {
        custom_words: vec![CustomWord {
            phrase: "Test".into(),
            language: Some(" d ".into()),
            ..CustomWord::default()
        }],
        replacements: vec![TextReplacementRule {
            from: "A".into(),
            to: "B".into(),
            language: Some("invalid".into()),
            ..TextReplacementRule::default()
        }],
        snippets: vec![Snippet {
            trigger: "insert test".into(),
            body: "Test".into(),
            language: Some("zz-AT".into()),
            ..Snippet::default()
        }],
        ..WritingSettings::default()
    });
    assert_eq!(settings.custom_words[0].language.as_deref(), Some(" d "));
    assert_eq!(
        settings.replacements[0].language.as_deref(),
        Some("invalid")
    );
    assert_eq!(settings.snippets[0].language.as_deref(), Some("zz-AT"));
    assert!(!super::super::language_scope_matches(
        settings.custom_words[0].language.as_deref(),
        Some("en")
    ));
    assert!(!super::super::language_scope_matches(
        settings.replacements[0].language.as_deref(),
        Some("en")
    ));
    assert!(!super::super::language_scope_matches(
        settings.snippets[0].language.as_deref(),
        Some("en")
    ));
    assert!(validate_dictionary_languages(&settings, &WritingSettings::default()).is_err());
}

#[test]
fn legacy_invalid_scopes_do_not_block_unrelated_saves() {
    let dir = tempfile::tempdir().unwrap();
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = dir.path().to_str().unwrap().to_string();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .build(context)
        .unwrap();
    let previous = WritingSettings {
        custom_words: vec![CustomWord {
            phrase: "Alpha".into(),
            language: Some(" d ".into()),
            enabled: true,
            ..CustomWord::default()
        }],
        replacements: vec![TextReplacementRule {
            from: "A".into(),
            to: "B".into(),
            language: Some("invalid".into()),
            enabled: true,
        }],
        snippets: vec![Snippet {
            trigger: "insert test".into(),
            body: "Test".into(),
            language: Some("zz-AT".into()),
            enabled: true,
            preserve_literal: true,
        }],
        ..WritingSettings::default()
    };
    let store = app.store("settings").unwrap();
    store.set(
        WRITING_SETTINGS_KEY,
        serde_json::to_value(&previous).unwrap(),
    );
    store.save().unwrap();
    let mut next = load_writing_settings(app.handle()).unwrap();
    next.app_formatting_rules.push(AppFormattingRule {
        delivery_mode: crate::writing::AppDeliveryMode::Text,
        app_name: "Editor".into(),
        preset: EnhancementPreset::Notes,
        style_mode: None,
        enabled: true,
        press_enter: false,
    });
    next.custom_words.push(CustomWord {
        phrase: "Beta".into(),
        language: Some("de-AT".into()),
        enabled: true,
        ..CustomWord::default()
    });
    assert!(save_writing_settings(app.handle(), &next).is_ok());
    let saved = load_writing_settings(app.handle()).unwrap();
    assert_eq!(saved.custom_words[0], previous.custom_words[0]);
    assert_eq!(saved.replacements, previous.replacements);
    assert_eq!(saved.snippets, previous.snippets);
    assert_eq!(saved.app_formatting_rules.len(), 1);
    assert_eq!(saved.custom_words[1].language.as_deref(), Some("de"));
    next.custom_words[0].language = Some("new-invalid".into());
    assert!(save_writing_settings(app.handle(), &next).is_err());
    assert_eq!(load_writing_settings(app.handle()).unwrap(), saved);
}

#[test]
fn preserving_legacy_scopes_allows_other_fields_but_not_new_or_changed_invalid_values() {
    let previous = WritingSettings {
        custom_words: vec![CustomWord {
            phrase: "Alpha".into(),
            language: Some("d".into()),
            enabled: true,
            ..CustomWord::default()
        }],
        ..WritingSettings::default()
    };
    let mut next = previous.clone();
    next.custom_words[0].enabled = false;
    assert!(validate_dictionary_languages(&next, &previous).is_ok());
    next.custom_words[0].spoken_form = Some("alternate".into());
    assert!(validate_dictionary_languages(&next, &previous).is_ok());
    next.custom_words.push(next.custom_words[0].clone());
    assert!(validate_dictionary_languages(&next, &previous).is_err());
    next.custom_words.pop();
    next.custom_words[0].language = Some("D".into());
    assert!(validate_dictionary_languages(&next, &previous).is_err());
    next.custom_words[0].language = Some("d".into());
    next.custom_words[0].phrase = "New identity".into();
    assert!(validate_dictionary_languages(&next, &previous).is_err());
}

#[test]
fn dictionary_packs_default_empty_for_settings_saved_before_packs() {
    let old: WritingSettings = serde_json::from_value(serde_json::json!({
        "custom_words": [{"phrase": "Voicetypr", "enabled": true}]
    }))
    .unwrap();
    assert_eq!(old.enabled_dictionary_packs, Vec::<String>::new());
    assert_eq!(old.custom_words.len(), 1);
}

#[test]
fn sanitize_dictionary_packs_drops_unknown_duplicates_and_normalizes_ids() {
    let settings = sanitize_writing_settings(WritingSettings {
        enabled_dictionary_packs: vec![
            " legal-de ".into(),
            "LEGAL-DE".into(),
            "unknown-pack".into(),
            "".into(),
            "finance".into(),
        ],
        ..WritingSettings::default()
    });
    assert_eq!(
        settings.enabled_dictionary_packs,
        vec!["legal-de".to_string(), "finance".to_string()]
    );
}

#[test]
fn dictionary_packs_round_trip_as_plain_ids() {
    let settings = sanitize_writing_settings(WritingSettings {
        enabled_dictionary_packs: vec!["software-dev".into(), "medical-en-de".into()],
        ..WritingSettings::default()
    });
    let json = serde_json::to_value(&settings).unwrap();
    assert_eq!(
        json["enabled_dictionary_packs"],
        serde_json::json!(["software-dev", "medical-en-de"])
    );
    let loaded: WritingSettings = serde_json::from_value(json).unwrap();
    assert_eq!(
        loaded.enabled_dictionary_packs,
        settings.enabled_dictionary_packs
    );
}

#[test]
fn test_sanitize_writing_settings_trims_and_drops_empty_entries() {
    let settings = sanitize_writing_settings(WritingSettings {
        replacements: vec![
            TextReplacementRule {
                from: " voice typer ".to_string(),
                to: " Voicetypr ".to_string(),
                language: Some(" en ".to_string()),
                enabled: true,
            },
            TextReplacementRule::default(),
        ],
        custom_words: vec![
            CustomWord {
                scope: Default::default(),
                source: Default::default(),
                phrase: " OpenAI ".to_string(),
                spoken_form: Some(" open ai ".to_string()),
                language: Some("en".to_string()),
                enabled: true,
            },
            CustomWord::default(),
        ],
        snippets: vec![
            Snippet {
                trigger: " insert note ".to_string(),
                body: "Hello\n".to_string(),
                language: Some("en".to_string()),
                enabled: true,
                preserve_literal: true,
            },
            Snippet::default(),
        ],
        ..WritingSettings::default()
    });

    assert_eq!(settings.replacements.len(), 1);
    assert_eq!(settings.replacements[0].from, "voice typer");
    assert_eq!(settings.replacements[0].to, "Voicetypr");
    assert_eq!(settings.custom_words.len(), 1);
    assert_eq!(settings.custom_words[0].phrase, "OpenAI");
    assert_eq!(
        settings.custom_words[0].spoken_form.as_deref(),
        Some("open ai")
    );
    assert_eq!(settings.snippets.len(), 1);
    assert_eq!(settings.snippets[0].trigger, "insert note");
    assert_eq!(settings.snippets[0].body, "Hello");
}

#[test]
fn test_sanitize_writing_settings_trims_app_formatting_rules() {
    let settings = sanitize_writing_settings(WritingSettings {
        app_formatting_rules: vec![
            AppFormattingRule {
                delivery_mode: crate::writing::AppDeliveryMode::Text,
                app_name: "  Slack  ".to_string(),
                preset: EnhancementPreset::Message,
                style_mode: None,
                enabled: true,
                press_enter: false,
            },
            AppFormattingRule {
                delivery_mode: crate::writing::AppDeliveryMode::Text,
                app_name: "   ".to_string(),
                preset: EnhancementPreset::Writing,
                style_mode: None,
                enabled: true,
                press_enter: false,
            },
        ],
        ..WritingSettings::default()
    });

    assert_eq!(settings.app_formatting_rules.len(), 1);
    assert_eq!(settings.app_formatting_rules[0].app_name, "Slack");
    assert_eq!(
        settings.app_formatting_rules[0].preset,
        EnhancementPreset::Message
    );
}

#[test]
fn style_mode_round_trips_and_stays_readable_by_older_versions() {
    let legacy = serde_json::json!({
        "app_name": "Slack",
        "preset": "CleanDictation",
        "enabled": true,
        "press_enter": true,
        "delivery_mode": "text"
    });
    let rule: AppFormattingRule = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(rule.style_mode, None);
    assert_eq!(serde_json::to_value(&rule).unwrap(), legacy);

    // What a version without the field reads: every other key, preset included.
    #[derive(serde::Deserialize)]
    struct OlderRule {
        preset: EnhancementPreset,
        press_enter: bool,
    }

    for (mode, name) in [
        (AppRuleStyleMode::Automatic, "automatic"),
        (AppRuleStyleMode::Custom, "custom"),
    ] {
        let sanitized = sanitize_writing_settings(WritingSettings {
            app_formatting_rules: vec![AppFormattingRule {
                style_mode: Some(mode),
                ..rule.clone()
            }],
            ..WritingSettings::default()
        });
        let json = serde_json::to_value(&sanitized).unwrap();
        let saved = &json["app_formatting_rules"][0];
        assert_eq!(saved["style_mode"], name);
        let older: OlderRule = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(older.preset, EnhancementPreset::CleanDictation);
        assert!(older.press_enter);
        let back: WritingSettings = serde_json::from_value(json).unwrap();
        assert_eq!(back.app_formatting_rules[0].style_mode, Some(mode));
    }
}

#[tokio::test]
async fn writing_settings_arc_cache_hits_and_invalidates_on_save_and_config_invalidation() {
    let root = tempfile::tempdir().unwrap();
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = root.path().to_str().unwrap().into();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .manage(crate::AppState::new())
        .build(context)
        .unwrap();

    let first = load_writing_settings_arc(app.handle()).unwrap();
    let second = load_writing_settings_arc(app.handle()).unwrap();
    assert!(
        std::sync::Arc::ptr_eq(&first, &second),
        "repeated loads must hit the Arc cache without re-deserializing"
    );

    let mut updated = (*first).clone();
    updated.editing_commands = !updated.editing_commands;
    save_writing_settings(app.handle(), &updated).unwrap();

    let after_save = load_writing_settings_arc(app.handle()).unwrap();
    assert_eq!(after_save.editing_commands, updated.editing_commands);
    assert!(!std::sync::Arc::ptr_eq(&first, &after_save));

    // Direct store mutation followed by config invalidation must drop the cache.
    let store = app.store("settings").unwrap();
    let mut from_disk = updated.clone();
    from_disk.spoken_punctuation = !from_disk.spoken_punctuation;
    store.set(
        WRITING_SETTINGS_KEY,
        serde_json::to_value(&from_disk).unwrap(),
    );
    crate::commands::audio::invalidate_recording_config_cache(app.handle()).await;

    let reloaded = load_writing_settings_arc(app.handle()).unwrap();
    assert_eq!(reloaded.spoken_punctuation, from_disk.spoken_punctuation);
    assert!(!std::sync::Arc::ptr_eq(&after_save, &reloaded));
}

#[test]
fn mcp_reload_settings_store_invalidates_writing_settings_cache_after_external_edit() {
    use tauri::Manager;

    let root = tempfile::tempdir().unwrap();
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = root.path().to_str().unwrap().into();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .manage(crate::AppState::new())
        .build(context)
        .unwrap();

    // First read populates the WritingSettings Arc cache.
    let initial = WritingSettings {
        editing_commands: false,
        ..WritingSettings::default()
    };
    save_writing_settings(app.handle(), &initial).unwrap();
    let first = load_writing_settings_arc(app.handle()).unwrap();
    assert!(!first.editing_commands);

    // Simulate an external desktop process writing updated writing_settings to disk.
    let settings_path = app.path().app_data_dir().unwrap().join("settings");
    let external = WritingSettings {
        editing_commands: true,
        ..WritingSettings::default()
    };
    std::fs::write(
        &settings_path,
        serde_json::to_vec(&serde_json::json!({
            WRITING_SETTINGS_KEY: external,
        }))
        .unwrap(),
    )
    .unwrap();

    // Before MCP reload, cache still serves the prior snapshot.
    assert!(
        !load_writing_settings_arc(app.handle())
            .unwrap()
            .editing_commands
    );

    // MCP store reload invalidates the cached Arc<WritingSettings>.
    assert!(crate::mcp::tools::reload_settings_store(app.handle()));
    let after_reload = load_writing_settings_arc(app.handle()).unwrap();
    assert!(after_reload.editing_commands);
    assert!(!std::sync::Arc::ptr_eq(&first, &after_reload));
}
