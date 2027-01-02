use clap::Parser;
use serde_json::json;
use voicetypr_core::remote_protocol::RemoteDeliveryMode;

use crate::audio::silence_detector::SilenceDetectorEvent;
use crate::transcription::{
    TranscriptionJob, TranscriptionResult, TranscriptionSource as ContractSource,
};

use super::record::{resolve_cli_model_selection, wait_for_capture_end, CaptureEnd};
use super::transcribe::{
    add_remote_delivery_payload_field, cli_license_decision, cli_transcription_gate,
    measure_build_allows_cli, validate_delivery, DeliverArg,
};
use super::writing::{
    add_cli_writing_payload_fields, merge_cli_writing_settings, CliWritingContext,
};
use super::{Cli, CliCommand, TranscribeArgs};

fn transcribe_args(argv: &[&str]) -> TranscribeArgs {
    match Cli::try_parse_from(argv).unwrap().command.unwrap() {
        CliCommand::Transcribe(args) => args,
        _ => unreachable!(),
    }
}

#[test]
fn agent_loop_commands_parse_at_public_entry_points() {
    for args in [
        vec![
            "agent",
            "install",
            "opencode",
            "--with-mcp",
            "--target-dir",
            ".",
            "--dry-run",
            "--json",
        ],
        vec!["agent", "skill", "--print"],
        vec!["last-take", "status", "--json"],
        vec!["last-take", "retranscribe", "--project-root", ".", "--json"],
        vec![
            "vocabulary",
            "add",
            "--spoken-form",
            "pair a kit",
            "--",
            "Parakeet",
        ],
        vec!["diagnose", "--bundle", "--repeat-term", "--json"],
        vec![
            "diagnose",
            "--bundle",
            "--repeat-term",
            "opaque-marker",
            "--json",
        ],
    ] {
        assert!(Cli::try_parse_from(std::iter::once("voicetypr").chain(args)).is_ok());
    }
}

#[test]
fn vocabulary_rank_and_explicit_app_are_local_only() {
    let rank = Cli::try_parse_from([
        "voicetypr",
        "vocabulary",
        "rank",
        "--app",
        "Slack",
        "--language",
        "en",
        "--json",
    ])
    .unwrap();
    assert!(rank.command.unwrap().wants_json());
    let args = transcribe_args(&[
        "voicetypr",
        "transcribe",
        "--file",
        "test.wav",
        "--app",
        "Slack",
    ]);
    assert_eq!(args.app.as_deref(), Some("Slack"));
    assert!(!args.apply_writing);
    assert!(Cli::try_parse_from([
        "voicetypr",
        "transcribe",
        "--file",
        "test.wav",
        "--app",
        "Slack",
        "--server",
        "localhost:8080"
    ])
    .is_err());
}

#[test]
fn cli_parses_writing_flags_and_repeatable_packs() {
    let args = transcribe_args(&[
        "voicetypr",
        "transcribe",
        "--file",
        "a.wav",
        "--apply-writing",
        "--no-polish",
        "--pack",
        "legal-de",
        "--pack",
        "software-dev",
    ]);
    assert!(args.apply_writing);
    assert!(args.no_polish);
    assert_eq!(args.pack, vec!["legal-de", "software-dev"]);

    let cli = Cli::try_parse_from([
        "voicetypr",
        "record",
        "--until-silence",
        "--apply-writing",
        "--no-polish",
        "--pack",
        "LEGAL-DE",
    ])
    .unwrap();
    assert!(
        matches!(cli.command, Some(CliCommand::Record(args)) if args.apply_writing && args.no_polish && args.pack == vec!["legal-de"])
    );
}

#[test]
fn cli_no_polish_requires_apply_writing() {
    for argv in [
        vec!["voicetypr", "transcribe", "--file", "a.wav", "--no-polish"],
        vec!["voicetypr", "record", "--until-silence", "--no-polish"],
    ] {
        let error = Cli::try_parse_from(argv).unwrap_err().to_string();
        assert!(error.contains("--apply-writing"), "{error}");
    }
}

#[test]
fn cli_unknown_pack_fails_fast_and_lists_every_valid_pack() {
    let error = Cli::try_parse_from([
        "voicetypr",
        "transcribe",
        "--file",
        "a.wav",
        "--pack",
        "legal-dee",
    ])
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("unknown dictionary pack 'legal-dee'"),
        "{error}"
    );
    for pack in transcript_text::packs::dictionary_pack_metadata() {
        assert!(error.contains(pack.id), "{} missing from {error}", pack.id);
    }
}

#[test]
fn cli_pack_merge_deduplicates_and_personal_vocabulary_stays_first() {
    use crate::writing::{CustomWord, WritingSettings};
    let base = WritingSettings {
        custom_words: vec![
            CustomWord {
                scope: Default::default(),
                source: Default::default(),
                phrase: "kubernetes".to_string(),
                spoken_form: None,
                language: None,
                enabled: true,
            },
            CustomWord {
                scope: Default::default(),
                source: Default::default(),
                phrase: "Voicetypr".to_string(),
                spoken_form: None,
                language: None,
                enabled: true,
            },
        ],
        enabled_dictionary_packs: vec!["legal-de".to_string()],
        ..WritingSettings::default()
    };
    let merged = merge_cli_writing_settings(
        &base,
        &[
            "software-dev".to_string(),
            "legal-de".to_string(),
            "software-dev".to_string(),
        ],
    );
    assert_eq!(
        merged.enabled_dictionary_packs,
        vec!["legal-de".to_string(), "software-dev".to_string()]
    );
    assert_eq!(merged.custom_words[0].phrase, "kubernetes");

    let terms = crate::writing::effective_vocabulary_terms(&merged, Some("en"));
    assert_eq!(terms[0], "Voicetypr");
    assert_eq!(terms[1], "kubernetes");
    assert_eq!(
        terms
            .iter()
            .filter(|term| term.eq_ignore_ascii_case("kubernetes"))
            .count(),
        1
    );
}

fn deterministic_writing_output(
    settings: &crate::writing::WritingSettings,
    raw_text: &str,
) -> String {
    let job = TranscriptionJob {
        source: ContractSource::AudioFile,
        engine: "whisper".to_string(),
        model: "base".to_string(),
        spoken_language: Some("en".to_string()),
        task: crate::transcription::TranscriptionTask::Transcribe,
    };
    let transcription = TranscriptionResult::new(&job, raw_text.to_string())
        .with_transcript_language(Some("en".to_string()));
    let cleaned = crate::writing::sanitize_transcript(
        &transcription.raw_text,
        transcription.whisper_style_hint_sent,
    );
    let library = crate::writing::apply_library_rules(
        &cleaned,
        settings,
        transcription.transcript_language.as_deref(),
        &mut Vec::new(),
    );
    let formatted = crate::writing::format_for_transcription(
        &library.text,
        &transcription,
        transcription.transcript_language.as_deref(),
        crate::writing::FormatStageSettings {
            paragraphs: true,
            remove_fillers: true,
        },
        &crate::writing::protected_terms(settings, transcription.transcript_language.as_deref()),
    );
    let text = formatted.unwrap_or_else(|| library.text.clone());
    crate::writing::apply_final_restoration_guard(
        &text,
        &library.provenance,
        library.literal_locked,
        false,
    )
    .0
}

#[test]
fn cli_deterministic_no_polish_writing_applies_replacements_and_pack_case() {
    use crate::writing::{TextReplacementRule, WritingSettings};
    let args = transcribe_args(&[
        "voicetypr",
        "transcribe",
        "--file",
        "a.wav",
        "--apply-writing",
        "--no-polish",
        "--pack",
        "legal-de",
        "--pack",
        "software-dev",
    ]);
    assert!(args.apply_writing && args.no_polish);
    let base = WritingSettings {
        replacements: vec![TextReplacementRule {
            from: "say kubernetes".to_string(),
            to: "Use Kubernetes".to_string(),
            language: None,
            enabled: true,
        }],
        ..WritingSettings::default()
    };
    let settings = merge_cli_writing_settings(&base, &args.pack);
    assert!(settings
        .enabled_dictionary_packs
        .iter()
        .any(|id| id == "legal-de"));
    assert!(crate::writing::protected_terms(&settings, Some("de"))
        .iter()
        .any(|term| term == "ABGB"));
    assert_eq!(
        deterministic_writing_output(&settings, "kubectl apply works. say kubernetes now."),
        "kubectl apply works. Use Kubernetes now."
    );
}

#[test]
fn remote_language_override_wins_over_the_saved_speech_language() {
    assert_eq!(
        super::transcribe::remote_speech_language(Some("de"), "en"),
        "de"
    );
    assert_eq!(super::transcribe::remote_speech_language(None, "en"), "en");
}

#[test]
fn cli_no_polish_preserves_saved_language_output_for_local_and_remote_jobs() {
    let saved: crate::writing::WritingSettings = serde_json::from_value(
        json!({"indic_output":{"bn":{"numerals":"native","script":"romanized"}}}),
    )
    .unwrap();
    let context = CliWritingContext {
        settings: merge_cli_writing_settings(&saved, &[]),
        apply_writing: true,
        force_ai_off: true,
    };
    let local = context.transcription_options();
    let remote = context.pipeline_overrides();
    assert!(local.apply_writing && remote.force_ai_off);
    assert_eq!(
        local.writing_settings.unwrap().indic_output,
        saved.indic_output
    );
    assert_eq!(remote.settings.unwrap().indic_output, saved.indic_output);
}

#[test]
fn cli_writing_payload_fields_are_conditional() {
    let mut payload = json!({ "text": "raw" });
    add_cli_writing_payload_fields(&mut payload, None, false);
    assert!(payload.get("writing_applied").is_none());
    assert!(payload.get("dictionary_packs").is_none());

    let context = CliWritingContext {
        settings: crate::writing::WritingSettings {
            enabled_dictionary_packs: vec!["legal-de".to_string()],
            ..crate::writing::WritingSettings::default()
        },
        apply_writing: false,
        force_ai_off: false,
    };
    add_cli_writing_payload_fields(&mut payload, Some(&context), false);
    assert_eq!(payload["writing_applied"], json!(false));
    assert_eq!(payload["dictionary_packs"], json!(["legal-de"]));
}

#[test]
fn record_stops_on_the_first_terminal_silence_event() {
    let (tx, rx) = std::sync::mpsc::sync_channel(8);
    for event in [
        SilenceDetectorEvent::Clear,
        SilenceDetectorEvent::LongSilenceWarn,
        SilenceDetectorEvent::TimeoutWithSpeech,
    ] {
        tx.send(event).unwrap();
    }
    assert_eq!(wait_for_capture_end(&rx, || false), CaptureEnd::Silence);

    tx.send(SilenceDetectorEvent::TimeoutNoSpeech).unwrap();
    assert_eq!(wait_for_capture_end(&rx, || false), CaptureEnd::NoSpeech);

    // The capture ended (Ctrl+C, device error) while a sender is still alive.
    tx.send(SilenceDetectorEvent::DeadMicWarn).unwrap();
    assert_eq!(wait_for_capture_end(&rx, || true), CaptureEnd::Ended);

    drop(tx);
    assert_eq!(wait_for_capture_end(&rx, || false), CaptureEnd::Ended);
}

#[test]
fn cli_reports_executed_soniox_model_not_the_legacy_argument() {
    let settings = crate::commands::settings::Settings {
        current_model_engine: String::new(),
        ..Default::default()
    };
    for engine in ["soniox", "SoNiOx"] {
        for requested in ["stt-async-v5", "stt-async-v6", "soniox", " stt-async-v5 "] {
            let (model, selected_engine) =
                resolve_cli_model_selection(Some(requested), Some(engine), &settings).unwrap();
            assert_eq!(model, "stt-async-v6");
            assert_eq!(selected_engine.as_deref(), Some(engine));
        }
    }
    assert_eq!(
        resolve_cli_model_selection(Some("soniox"), None, &settings).unwrap(),
        ("stt-async-v6".to_string(), Some("soniox".to_string()))
    );
    for (model, engine) in [
        ("base.en", Some("whisper")),
        ("nova-3", Some("deepgram")),
        ("openai", None),
    ] {
        assert_eq!(
            resolve_cli_model_selection(Some(model), engine, &settings)
                .unwrap()
                .0,
            model
        );
    }
    assert_eq!(
        resolve_cli_model_selection(Some("nova-2"), Some("deepgram"), &settings)
            .unwrap()
            .0,
        "nova-3",
        "a retired cloud model id resolves to its successor"
    );
}

#[test]
fn a_cloud_model_id_selects_its_provider_without_an_engine_flag() {
    let settings = crate::commands::settings::Settings {
        current_model: "deepgram".to_string(),
        current_model_engine: "deepgram".to_string(),
        ..Default::default()
    };
    for (model, engine) in [
        ("nova-3", "deepgram"),
        ("stt-async-v6", "soniox"),
        ("whisper-large-v3", "groq"),
    ] {
        assert_eq!(
            resolve_cli_model_selection(Some(model), None, &settings).unwrap(),
            (model.to_string(), Some(engine.to_string()))
        );
    }
    assert_eq!(
        resolve_cli_model_selection(Some("large-v3"), None, &settings).unwrap(),
        ("large-v3".to_string(), None)
    );
}

#[test]
fn a_model_flag_does_not_inherit_the_selected_models_engine() {
    let settings = crate::commands::settings::Settings {
        current_model: "parakeet-tdt-0.6b-v3".to_string(),
        current_model_engine: "parakeet".to_string(),
        ..Default::default()
    };
    assert_eq!(
        resolve_cli_model_selection(Some("base.en"), None, &settings).unwrap(),
        ("base.en".to_string(), None)
    );
    assert_eq!(
        resolve_cli_model_selection(None, None, &settings).unwrap(),
        (
            "parakeet-tdt-0.6b-v3".to_string(),
            Some("parakeet".to_string())
        )
    );
    assert_eq!(
        resolve_cli_model_selection(Some("base.en"), Some("whisper"), &settings).unwrap(),
        ("base.en".to_string(), Some("whisper".to_string()))
    );
}

fn command_from(argv: &[&str]) -> CliCommand {
    Cli::try_parse_from(argv).unwrap().command.unwrap()
}

fn measure_transcription_commands() -> Vec<CliCommand> {
    [
        &["voicetypr", "transcribe", "--file", "a.wav"][..],
        &["voicetypr", "stream-bench", "--file", "a.wav"],
        &[
            "voicetypr",
            "stop-bench",
            "--list",
            "clips.txt",
            "--engine",
            "whisper",
            "--model",
            "base",
            "--out",
            "rows.jsonl",
            "--scratch",
            "scratch",
        ],
    ]
    .into_iter()
    .map(command_from)
    .collect()
}

#[cfg(not(feature = "measure-build"))]
#[test]
fn measure_cli_bypass_is_compiled_out_of_shipping_builds() {
    for command in measure_transcription_commands() {
        assert!(!measure_build_allows_cli(
            &command,
            "com.ideaplexa.voicetypr.measure"
        ));
    }
}

#[cfg(feature = "measure-build")]
#[test]
fn measure_cli_bypass_requires_the_measure_identifier_and_a_file_or_bench_command() {
    for command in measure_transcription_commands() {
        assert!(measure_build_allows_cli(
            &command,
            "com.ideaplexa.voicetypr.measure"
        ));
        assert!(!measure_build_allows_cli(
            &command,
            "com.ideaplexa.voicetypr"
        ));
    }

    let record = command_from(&["voicetypr", "record", "--until-silence"]);
    assert!(!measure_build_allows_cli(
        &record,
        "com.ideaplexa.voicetypr.measure"
    ));

    let remote = command_from(&[
        "voicetypr",
        "transcribe",
        "--file",
        "a.wav",
        "--server",
        "127.0.0.1:47842",
    ]);
    assert!(!measure_build_allows_cli(
        &remote,
        "com.ideaplexa.voicetypr.measure"
    ));
}

fn license(status: crate::license::LicenseState) -> crate::license::LicenseStatus {
    crate::license::LicenseStatus {
        status,
        trial_days_left: None,
        license_type: None,
        expires_at: Some((chrono::Utc::now() + chrono::Duration::days(3)).to_rfc3339()),
        verification_state: None,
        verification_expires_at: None,
    }
}

#[test]
fn cli_refuses_without_an_active_license_or_trial() {
    use crate::license::LicenseState;
    for status in [LicenseState::Expired, LicenseState::None] {
        let refusal = cli_license_decision(&Ok(license(status))).unwrap_err();
        assert!(refusal.starts_with("No active license or trial."));
        assert!(refusal.contains("Settings → License"));
    }
    for status in [LicenseState::Trial, LicenseState::Licensed] {
        assert_eq!(cli_license_decision(&Ok(license(status))), Ok(()));
    }
}

#[test]
fn cli_reports_a_failed_license_check_as_a_failure_not_an_ended_trial() {
    let refusal = cli_license_decision(&Err("request timed out".to_string())).unwrap_err();
    assert!(refusal.starts_with("Could not check your Voicetypr license"));
    assert!(!refusal.to_lowercase().contains("trial"));
    assert!(!refusal.to_lowercase().contains("expired"));
}

#[test]
fn cli_asks_for_online_verification_when_the_offline_window_has_ended() {
    let mut status = license(crate::license::LicenseState::Licensed);
    status.verification_expires_at = Some(chrono::Utc::now() - chrono::Duration::minutes(1));
    let refusal = cli_license_decision(&Ok(status)).unwrap_err();
    assert!(refusal.starts_with("Voicetypr needs to verify your license online."));
}

#[test]
fn every_transcribing_command_needs_this_devices_license_even_with_a_server() {
    use crate::license::LicenseState;
    for args in [
        &[
            "voicetypr",
            "transcribe",
            "--file",
            "a.wav",
            "--server",
            "studio.local:47842",
        ][..],
        &["voicetypr", "transcribe", "--file", "a.wav"],
        &[
            "voicetypr",
            "record",
            "--until-silence",
            "--server",
            "studio.local:47842",
        ],
        &["voicetypr", "record", "--until-silence"],
        &["voicetypr", "stream-bench", "--file", "a.wav"],
    ] {
        let command = Cli::try_parse_from(args).unwrap().command.unwrap();
        for status in [LicenseState::Expired, LicenseState::None] {
            let refusal = cli_transcription_gate(&command, &Ok(license(status))).unwrap_err();
            assert!(
                refusal.starts_with("No active license or trial."),
                "{args:?}"
            );
        }
        let failed = cli_transcription_gate(&command, &Err("timed out".into())).unwrap_err();
        assert!(failed.starts_with("Could not check your Voicetypr license"));
        for status in [LicenseState::Trial, LicenseState::Licensed] {
            assert_eq!(
                cli_transcription_gate(&command, &Ok(license(status))),
                Ok(()),
                "{args:?}"
            );
        }
    }
    for args in [&["voicetypr", "status"][..], &["voicetypr", "models"]] {
        let command = Cli::try_parse_from(args).unwrap().command.unwrap();
        assert_eq!(
            cli_transcription_gate(&command, &Ok(license(LicenseState::Expired))),
            Ok(())
        );
    }
}

#[test]
fn deliver_defaults_to_return_text_and_accepts_both_modes() {
    let base = ["voicetypr", "transcribe", "--file", "test.wav"];
    assert_eq!(transcribe_args(&base).deliver, DeliverArg::ReturnText);
    for (value, expected) in [
        ("return-text", DeliverArg::ReturnText),
        ("paste-at-cursor", DeliverArg::PasteAtCursor),
    ] {
        let argv = [&base[..], &["--deliver", value]].concat();
        assert_eq!(transcribe_args(&argv).deliver, expected);
    }
    let argv = [&base[..], &["--deliver", "type-it"]].concat();
    assert!(Cli::try_parse_from(argv).is_err());
}

#[test]
fn paste_at_cursor_is_rejected_without_a_remote_server() {
    let error = validate_delivery(DeliverArg::PasteAtCursor, false).unwrap_err();
    assert!(error.contains("--server"), "{error}");
    assert!(validate_delivery(DeliverArg::PasteAtCursor, true).is_ok());
    assert!(validate_delivery(DeliverArg::ReturnText, false).is_ok());
    assert!(validate_delivery(DeliverArg::ReturnText, true).is_ok());
}

#[test]
fn json_reports_delivered_only_when_paste_was_requested() {
    for (delivered, expected) in [(Some(true), true), (Some(false), false), (None, false)] {
        let mut payload = json!({ "text": "hi" });
        add_remote_delivery_payload_field(
            &mut payload,
            Some(RemoteDeliveryMode::PasteAtCursor),
            delivered,
        );
        assert_eq!(payload["delivered"], expected);
    }
    for delivery in [None, Some(RemoteDeliveryMode::ReturnText)] {
        let mut payload = json!({ "text": "hi" });
        add_remote_delivery_payload_field(&mut payload, delivery, Some(true));
        assert!(payload.get("delivered").is_none());
    }
}
