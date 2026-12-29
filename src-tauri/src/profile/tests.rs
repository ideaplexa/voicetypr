use super::*;
use serde_json::json;
use tauri_plugin_store::StoreExt;

fn mock_app() -> (tauri::App<tauri::test::MockRuntime>, tempfile::TempDir) {
    let root = tempfile::tempdir().unwrap();
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = root.path().to_string_lossy().into_owned();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .build(context)
        .unwrap();
    (app, root)
}

fn writing_fixture() -> WritingSettings {
    WritingSettings {
        custom_words: vec![writing::CustomWord {
            phrase: "Voicetypr".into(),
            spoken_form: Some("voice typer".into()),
            enabled: true,
            ..writing::CustomWord::default()
        }],
        replacements: vec![writing::TextReplacementRule {
            from: "gonna".into(),
            to: "going to".into(),
            enabled: true,
            ..writing::TextReplacementRule::default()
        }],
        snippets: vec![writing::Snippet {
            trigger: "sig".into(),
            body: "Best regards".into(),
            enabled: true,
            preserve_literal: true,
            ..writing::Snippet::default()
        }],
        app_formatting_rules: vec![writing::AppFormattingRule {
            app_name: "Slack".into(),
            preset: crate::ai::prompts::EnhancementPreset::Message,
            style_mode: None,
            enabled: true,
            press_enter: false,
            delivery_mode: writing::AppDeliveryMode::Text,
        }],
        enabled_dictionary_packs: vec!["legal-de".into()],
        ..WritingSettings::default()
    }
}

fn bundle_fixture() -> ProfileBundle {
    let settings = PortableSettings {
        hotkey: "Control+Shift+Space".into(),
        theme: "dark".into(),
        current_model_engine: "parakeet".into(),
        current_model: "parakeet-v3".into(),
        ..PortableSettings::default()
    };
    ProfileBundle {
        schema_version: PROFILE_SCHEMA_VERSION,
        exported_by_version: "2.1.0".into(),
        exported_at_utc: "2026-01-01T00:00:00Z".into(),
        settings,
        writing: writing_fixture(),
        enhancement_preset: Some("Message".into()),
    }
}

fn bundle_json(bundle: &ProfileBundle) -> String {
    serde_json::to_string_pretty(bundle).unwrap()
}

#[test]
fn export_round_trip_excludes_secrets_and_machine_security_fields() {
    let (app, _root) = mock_app();
    let store = app.store("settings").unwrap();
    store.set("hotkey", json!("Control+Shift+Space"));
    store.set("theme", json!("dark"));
    store.set("sharing_password", json!("lan-secret"));
    store.set("allow_cli_dictation", json!(true));
    store.set("allow_agent_audio_access", json!(true));
    store.set("selected_microphone", json!("USB microphone"));
    store.set("onboarding_completed", json!(true));
    store.set("labs_own_parakeet_v3", json!(true));
    store.set("labs_own_nano_metal", json!(true));
    store.set("labs_parakeet_vocabulary_bias", json!(true));
    store.set("labs_local_polish_enabled", json!(true));
    store.set("gemini_live_streaming", json!(true));
    store.set("enhancement_options", json!({ "preset": "Message" }));
    writing::save_writing_settings(app.handle(), &writing_fixture()).unwrap();

    let raw = export_profile_json(app.handle()).unwrap();
    assert!(!raw.contains("lan-secret"));
    assert!(!raw.contains("USB microphone"));
    for forbidden in [
        "sharing_password",
        "sharing_port",
        "allow_cli_dictation",
        "allow_agent_audio_access",
        "selected_microphone",
        "pill_position",
        "onboarding_completed",
        "first_week",
        "telemetry_enabled",
        "builtin_polish_enabled",
        "labs_own_parakeet_v3",
        "labs_own_nano_metal",
        "labs_parakeet_vocabulary_bias",
        "labs_local_polish_enabled",
        "settings_mode",
        "gemini_live_streaming",
    ] {
        assert!(
            !raw.contains(forbidden),
            "exported profile contains {forbidden}"
        );
    }

    let preview = inspect_profile(app.handle(), &raw).unwrap();
    assert_eq!(preview.schema_version, PROFILE_SCHEMA_VERSION);
    assert_eq!(preview.custom_word_count, 1);
    assert_eq!(preview.replacement_count, 1);
    assert_eq!(preview.snippet_count, 1);
    assert_eq!(preview.app_rule_count, 1);
    assert_eq!(preview.dictionary_pack_count, 1);
    assert!(!preview.hotkey_changed);
    assert_eq!(preview.engine, "whisper");

    let parsed = parse_profile(&raw).unwrap();
    assert_eq!(parsed.bundle.settings.hotkey, "Control+Shift+Space");
    assert_eq!(parsed.bundle.settings.theme, "dark");
    assert_eq!(parsed.bundle.enhancement_preset.as_deref(), Some("Message"));
    assert_eq!(parsed.bundle.writing.custom_words.len(), 1);

    let replace = tauri::async_runtime::block_on(import_profile_headless(
        app.handle(),
        &raw,
        ImportMode::Replace,
    ))
    .unwrap();
    assert_eq!(replace.mode, ImportMode::Replace);
    assert_eq!(replace.custom_word_count, 1);
    let merge = tauri::async_runtime::block_on(import_profile_headless(
        app.handle(),
        &raw,
        ImportMode::Merge,
    ))
    .unwrap();
    assert_eq!(merge.mode, ImportMode::Merge);
    assert_eq!(merge.custom_word_count, 1);
    assert_eq!(merge.replacement_count, 1);
}

#[test]
fn replace_headless_applies_portable_settings_and_preserves_local_security_state() {
    let (app, _root) = mock_app();
    let store = app.store("settings").unwrap();
    store.set("onboarding_completed", json!(true));
    store.set("selected_microphone", json!("USB microphone"));
    store.set("pill_position", json!([120.0, 80.0]));
    store.set("sharing_port", json!(49123));
    store.set("sharing_password", json!("lan-secret"));
    store.set("allow_cli_dictation", json!(true));
    store.set("allow_agent_audio_access", json!(true));
    store.set("ptt_hotkey", json!("Control+Shift+P"));
    store.set("telemetry_enabled", json!(false));
    store.set(
        "first_week",
        json!({ "day": 3, "last_seen": "2026-01-01", "dismissed": [] }),
    );
    store.set("settings_mode", json!("recommended"));
    store.set("labs_own_parakeet_v3", json!(true));
    store.set("labs_own_nano_metal", json!(true));
    store.set("labs_parakeet_vocabulary_bias", json!(true));
    store.set("labs_local_polish_enabled", json!(true));
    store.set("openai_realtime_streaming", json!(true));
    store.set("gemini_live_streaming", json!(true));

    let mut bundle = bundle_fixture();
    bundle.settings.recording_mode = "hybrid".into();
    // A billing opt-in stays on this machine: never exported, never overwritten.
    assert!(!bundle_json(&bundle).contains("openai_realtime_streaming"));
    assert!(!bundle_json(&bundle).contains("gemini_live_streaming"));
    tauri::async_runtime::block_on(import_profile_headless(
        app.handle(),
        &bundle_json(&bundle),
        ImportMode::Replace,
    ))
    .unwrap();

    assert_eq!(store.get("hotkey"), Some(json!("Control+Shift+Space")));
    assert_eq!(store.get("recording_mode"), Some(json!("hybrid")));
    assert_eq!(store.get("theme"), Some(json!("dark")));
    assert_eq!(store.get("current_model_engine"), Some(json!("parakeet")));
    assert_eq!(store.get("current_model"), Some(json!("parakeet-v3")));
    assert_eq!(store.get("onboarding_completed"), Some(json!(true)));
    assert_eq!(
        store.get("selected_microphone"),
        Some(json!("USB microphone"))
    );
    assert_eq!(store.get("pill_position"), Some(json!([120.0, 80.0])));
    assert_eq!(store.get("sharing_port"), Some(json!(49123)));
    assert_eq!(store.get("sharing_password"), Some(json!("lan-secret")));
    assert_eq!(store.get("allow_cli_dictation"), Some(json!(true)));
    assert_eq!(store.get("allow_agent_audio_access"), Some(json!(true)));
    assert!(store.get("ptt_hotkey").is_none());
    assert_eq!(store.get("telemetry_enabled"), Some(json!(false)));
    assert_eq!(
        store.get("first_week"),
        Some(json!({ "day": 3, "last_seen": "2026-01-01", "dismissed": [] }))
    );
    assert_eq!(store.get("labs_own_parakeet_v3"), Some(json!(true)));
    assert_eq!(store.get("labs_own_nano_metal"), Some(json!(true)));
    assert_eq!(
        store.get("labs_parakeet_vocabulary_bias"),
        Some(json!(true))
    );
    assert_eq!(store.get("labs_local_polish_enabled"), Some(json!(true)));
    assert_eq!(store.get("openai_realtime_streaming"), Some(json!(true)));
    assert_eq!(store.get("gemini_live_streaming"), Some(json!(true)));
    assert_eq!(
        store.get("enhancement_options"),
        Some(json!({ "preset": "Message" }))
    );

    let writing = writing::load_writing_settings(app.handle()).unwrap();
    assert_eq!(writing.custom_words.len(), 1);
    assert_eq!(writing.replacements.len(), 1);
}

#[test]
fn merge_is_additive_and_deduplicates_writing_rows() {
    let mut existing = WritingSettings {
        custom_words: vec![writing::CustomWord {
            phrase: "Voicetypr".into(),
            spoken_form: None,
            enabled: true,
            ..writing::CustomWord::default()
        }],
        replacements: vec![writing::TextReplacementRule {
            from: "gonna".into(),
            to: "going to".into(),
            enabled: true,
            ..writing::TextReplacementRule::default()
        }],
        snippets: vec![writing::Snippet {
            trigger: "sig".into(),
            body: "Local signature".into(),
            enabled: true,
            preserve_literal: true,
            ..writing::Snippet::default()
        }],
        app_formatting_rules: vec![writing::AppFormattingRule {
            app_name: "Slack".into(),
            preset: crate::ai::prompts::EnhancementPreset::Writing,
            style_mode: None,
            enabled: true,
            press_enter: true,
            delivery_mode: writing::AppDeliveryMode::Text,
        }],
        enabled_dictionary_packs: vec!["legal-de".into()],
        ..WritingSettings::default()
    };
    existing.spoken_punctuation = true;

    let imported = WritingSettings {
        custom_words: vec![
            writing::CustomWord {
                phrase: "voicetypr".into(),
                spoken_form: Some("voice typer".into()),
                enabled: true,
                ..writing::CustomWord::default()
            },
            writing::CustomWord {
                phrase: "Parakeet".into(),
                spoken_form: Some("pair a kit".into()),
                enabled: true,
                ..writing::CustomWord::default()
            },
        ],
        replacements: vec![
            writing::TextReplacementRule {
                from: "gonna".into(),
                to: "GONNA DUPLICATE".into(),
                enabled: true,
                ..writing::TextReplacementRule::default()
            },
            writing::TextReplacementRule {
                from: "u".into(),
                to: "you".into(),
                enabled: true,
                ..writing::TextReplacementRule::default()
            },
        ],
        snippets: vec![
            writing::Snippet {
                trigger: "sig".into(),
                body: "Imported duplicate".into(),
                enabled: true,
                preserve_literal: true,
                ..writing::Snippet::default()
            },
            writing::Snippet {
                trigger: "addr".into(),
                body: "1 Example Way".into(),
                enabled: true,
                preserve_literal: true,
                ..writing::Snippet::default()
            },
        ],
        app_formatting_rules: vec![
            writing::AppFormattingRule {
                app_name: "slack".into(),
                preset: crate::ai::prompts::EnhancementPreset::Code,
                style_mode: None,
                enabled: true,
                press_enter: false,
                delivery_mode: writing::AppDeliveryMode::Text,
            },
            writing::AppFormattingRule {
                app_name: "Notes".into(),
                preset: crate::ai::prompts::EnhancementPreset::Notes,
                style_mode: None,
                enabled: true,
                press_enter: false,
                delivery_mode: writing::AppDeliveryMode::Text,
            },
        ],
        enabled_dictionary_packs: vec!["legal-de".into(), "software-dev".into()],
        ..WritingSettings::default()
    };

    let merged = merge_writing_settings(&existing, &imported);
    assert_eq!(merged.custom_words.len(), 2);
    assert_eq!(
        merged.custom_words[0].spoken_form.as_deref(),
        Some("voice typer")
    );
    assert_eq!(merged.replacements.len(), 2);
    assert_eq!(merged.replacements[0].to, "going to");
    assert_eq!(merged.snippets.len(), 2);
    assert_eq!(merged.snippets[0].body, "Local signature");
    assert_eq!(merged.app_formatting_rules.len(), 2);
    assert_eq!(
        merged.app_formatting_rules[0].preset,
        crate::ai::prompts::EnhancementPreset::Writing
    );
    assert!(merged.app_formatting_rules[0].press_enter);
    assert_eq!(
        merged.enabled_dictionary_packs,
        vec!["legal-de", "software-dev"]
    );
    assert!(merged.spoken_punctuation);
}

#[test]
fn app_rule_style_modes_survive_export_parse_replace_and_merge() {
    use writing::AppRuleStyleMode::{Automatic, Custom};
    let mut bundle = bundle_fixture();
    let template = bundle.writing.app_formatting_rules[0].clone();
    bundle.writing.app_formatting_rules = [("Slack", Automatic), ("Notes", Custom)]
        .map(|(app_name, style_mode)| writing::AppFormattingRule {
            app_name: app_name.into(),
            style_mode: Some(style_mode),
            ..template.clone()
        })
        .to_vec();
    let rules = &bundle.writing.app_formatting_rules;

    let parsed = parse_profile(&bundle_json(&bundle)).unwrap();
    assert_eq!(&parsed.bundle.writing.app_formatting_rules, rules);

    let merged = merge_writing_settings(&WritingSettings::default(), &parsed.bundle.writing);
    assert_eq!(&merged.app_formatting_rules, rules);

    let (app, _root) = mock_app();
    tauri::async_runtime::block_on(import_profile_headless(
        app.handle(),
        &bundle_json(&bundle),
        ImportMode::Replace,
    ))
    .unwrap();
    let replaced = writing::load_writing_settings(app.handle()).unwrap();
    assert_eq!(&replaced.app_formatting_rules, rules);

    let exported = export_profile_json(app.handle()).unwrap();
    let exported = parse_profile(&exported).unwrap();
    assert_eq!(&exported.bundle.writing.app_formatting_rules, rules);
}

#[test]
fn merge_import_headless_leaves_settings_untouched() {
    let (app, _root) = mock_app();
    let store = app.store("settings").unwrap();
    store.set("hotkey", json!("Control+Space"));
    store.set("theme", json!("light"));
    writing::save_writing_settings(app.handle(), &WritingSettings::default()).unwrap();

    let bundle = bundle_fixture();
    let result = tauri::async_runtime::block_on(import_profile_headless(
        app.handle(),
        &bundle_json(&bundle),
        ImportMode::Merge,
    ))
    .unwrap();

    assert_eq!(store.get("hotkey"), Some(json!("Control+Space")));
    assert_eq!(store.get("theme"), Some(json!("light")));
    assert!(store.get("enhancement_options").is_none());
    assert_eq!(result.custom_word_count, 1);
}

#[test]
fn invalid_schema_malformed_json_and_oversize_are_rejected() {
    let mut wrong_version = bundle_fixture();
    wrong_version.schema_version = 2;
    let error = parse_profile(&bundle_json(&wrong_version)).unwrap_err();
    assert!(error.contains("Unsupported profile schema version 2"));
    assert!(parse_profile("not json")
        .unwrap_err()
        .contains("not a valid Voicetypr profile"));
    let oversized = " ".repeat(MAX_PROFILE_BYTES + 1);
    assert!(parse_profile(&oversized).unwrap_err().contains("too large"));
}

#[test]
fn unknown_engine_falls_back_to_whisper_with_warning() {
    let mut bundle = bundle_fixture();
    bundle.settings.current_model_engine = "unknown-engine".into();
    bundle.settings.current_model = "foreign-model".into();
    let parsed = parse_profile(&bundle_json(&bundle)).unwrap();
    assert_eq!(parsed.bundle.settings.current_model_engine, "whisper");
    assert!(parsed.bundle.settings.current_model.is_empty());
    assert_eq!(parsed.warnings.len(), 1);
}

#[test]
fn invalid_hotkey_rolls_back_the_atomic_headless_replace() {
    let (app, _root) = mock_app();
    let store = app.store("settings").unwrap();
    store.set("hotkey", json!("Control+Space"));
    store.set("theme", json!("light"));

    let mut bundle = bundle_fixture();
    bundle.settings.hotkey = "Escape".into();
    let error = tauri::async_runtime::block_on(import_profile_headless(
        app.handle(),
        &bundle_json(&bundle),
        ImportMode::Replace,
    ))
    .unwrap_err();
    assert!(error.contains("Escape"));
    assert_eq!(store.get("hotkey"), Some(json!("Control+Space")));
    assert_eq!(store.get("theme"), Some(json!("light")));
}

#[test]
fn profile_file_writes_unix_owner_only_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("voicetypr-profile.v1.json");
    write_profile_file(&path, "{}").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert_eq!(read_profile_file(&path).unwrap(), "{}");
}

#[test]
fn cli_parses_profile_export_inspect_and_import() {
    use crate::profile::cli::{CliImportMode, ProfileSubcommand};

    let export = crate::cli::parse_profile_args_for_test(&[
        "voicetypr",
        "profile",
        "export",
        "--out",
        "backup.json",
        "--json",
    ])
    .unwrap();
    match export.command {
        ProfileSubcommand::Export(args) => {
            assert_eq!(args.out, Some(std::path::PathBuf::from("backup.json")));
            assert!(args.json);
        }
        other => panic!("unexpected profile subcommand: {:?}", other),
    }

    let inspect = crate::cli::parse_profile_args_for_test(&[
        "voicetypr",
        "profile",
        "inspect",
        "backup.json",
    ])
    .unwrap();
    match inspect.command {
        ProfileSubcommand::Inspect(args) => {
            assert_eq!(args.path, std::path::PathBuf::from("backup.json"));
            assert!(!args.json);
        }
        other => panic!("unexpected profile subcommand: {:?}", other),
    }

    let import = crate::cli::parse_profile_args_for_test(&[
        "voicetypr",
        "profile",
        "import",
        "backup.json",
        "--mode",
        "merge",
        "--json",
    ])
    .unwrap();
    match import.command {
        ProfileSubcommand::Import(args) => {
            assert_eq!(args.path, std::path::PathBuf::from("backup.json"));
            assert_eq!(args.mode, CliImportMode::Merge);
            assert!(args.json);
        }
        other => panic!("unexpected profile subcommand: {:?}", other),
    }

    let default_mode =
        crate::cli::parse_profile_args_for_test(&["voicetypr", "profile", "import", "backup.json"])
            .unwrap();
    match default_mode.command {
        ProfileSubcommand::Import(args) => assert_eq!(args.mode, CliImportMode::Replace),
        other => panic!("unexpected profile subcommand: {:?}", other),
    }
}
