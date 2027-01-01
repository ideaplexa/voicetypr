use std::path::PathBuf;

use clap::Parser;
use tauri::async_runtime::{Mutex as AsyncMutex, RwLock as AsyncRwLock};

use crate::commands::ai::ai_provider_key_names;
use crate::parakeet::messages::ParakeetStreamEngine;
use crate::parakeet::ParakeetManager;
use crate::transcription::{TranscriptionJob, TranscriptionSource as ContractSource};
use crate::whisper::manager::WhisperManager;

use super::record::{resolve_cli_model_selection, resolve_stream_bench_engine, TempRecording};
use super::status::{
    fail_closed_remote_plan, filter_plan_for_bound, format_availability, router_plan_cloud_scope,
};
use super::transcribe::parse_server;
use super::{format_cli_error, is_cli_entry_arg, Cli, CliCommand};

#[test]
fn uninstaller_path_cleanup_is_a_hidden_cli_route() {
    let cli = Cli::try_parse_from(["voicetypr", "remove-cli-path"]).unwrap();
    assert!(matches!(cli.command, Some(CliCommand::RemoveCliPath)));
    let cli = Cli::try_parse_from(["voicetypr", "restore-cli-path"]).unwrap();
    assert!(matches!(cli.command, Some(CliCommand::RestoreCliPath)));
}

async fn assert_cli_model_resolution(command: &str) {
    use crate::transcription::engines::{resolve_engine_for_model, ActiveEngineSelection};

    // A memory-only runtime and absolute temporary store identifier keep
    // this on the real resolver without GUI, audio, network or user data.
    let dir = tempfile::tempdir().unwrap();
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = dir.path().to_str().unwrap().to_string();
    let models_dir = dir.path().join("models");
    std::fs::create_dir(&models_dir).unwrap();
    let mut whisper = WhisperManager::new(models_dir.clone());
    let size = whisper.get_models_status()["base.en"].size;
    std::fs::File::create(models_dir.join("base.en.bin"))
        .unwrap()
        .set_len(size)
        .unwrap(); // Sparse catalog-size fixture; never loaded or decoded.
    whisper.refresh_downloaded_status();
    crate::initialize_tls();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .manage(AsyncMutex::new(
            crate::remote::settings::RemoteSettings::default(),
        ))
        .manage(AsyncRwLock::new(whisper))
        .manage(ParakeetManager::new(dir.path().join("parakeet")))
        .build(context)
        .unwrap();
    assert_eq!(
        tauri_plugin_store::resolve_store_path(app.handle(), "secure.dat").unwrap(),
        dir.path().join("secure.dat")
    );
    crate::secure_store::initialize_encryption_key().unwrap();
    crate::secure_store::secure_set(
        app.handle(),
        crate::cloud_stt::CloudProvider::Soniox.key_name(),
        "unit-test-placeholder-not-a-credential",
    )
    .unwrap();

    let settings = crate::commands::settings::Settings {
        current_model: "stt-async-v5".to_string(),
        current_model_engine: String::new(),
        ..Default::default()
    };
    for (flags, expected_engine, expected_model) in [
        (vec!["--model", "soniox"], "soniox", "stt-async-v6"),
        (
            vec!["--model", "stt-async-v5", "--engine", "soniox"],
            "soniox",
            "stt-async-v6",
        ),
        (vec!["--engine", "soniox"], "soniox", "stt-async-v6"),
        (vec!["--model", "base.en"], "whisper", "base.en"),
    ] {
        let mut argv = vec!["voicetypr", command];
        if command == "record" {
            argv.push("--until-silence");
        } else {
            argv.extend(["--file", "sample.wav"]);
        }
        argv.extend(flags);
        let cli = Cli::try_parse_from(argv).unwrap();
        let (model, engine) = match cli.command.unwrap() {
            CliCommand::Transcribe(args) => resolve_cli_model_selection(
                args.model.as_deref(),
                args.engine.as_deref(),
                &settings,
            )
            .unwrap(),
            CliCommand::Record(args) => resolve_cli_model_selection(
                args.model.as_deref(),
                args.engine.as_deref(),
                &settings,
            )
            .unwrap(),
            _ => unreachable!(),
        };
        let active = resolve_engine_for_model(app.handle(), &model, engine.as_deref())
            .await
            .unwrap();
        assert_eq!(active.engine_name(), expected_engine);
        assert_eq!(active.model_name(), expected_model);
        assert_eq!(
            model, expected_model,
            "CLI JSON must report the executed model"
        );
        match active {
            ActiveEngineSelection::Cloud { provider, .. } => {
                assert_eq!(provider, crate::cloud_stt::CloudProvider::Soniox);
                assert_eq!(engine.as_deref(), Some("soniox"));
            }
            ActiveEngineSelection::Whisper { ref model_path, .. } => {
                assert_eq!(model_path, &models_dir.join("base.en.bin"));
                assert!(engine.is_none());
            }
            _ => panic!("Unexpected engine selection"),
        }
        let job = TranscriptionJob::from_legacy_settings(
            ContractSource::AudioFile,
            active.engine_name(),
            active.model_name(),
            None,
            false,
        );
        assert_eq!(serde_json::to_value(job).unwrap()["model"], expected_model);
    }
}

#[tokio::test]
async fn transcribe_model_selection_reaches_real_engine_resolver() {
    assert_cli_model_resolution("transcribe").await;
}

#[tokio::test]
async fn record_model_selection_reaches_real_engine_resolver() {
    assert_cli_model_resolution("record").await;
}
#[test]
fn reset_removed_capture_fails_cleanly_without_advertising_a_missing_retry() {
    let data = tempfile::tempdir().unwrap();
    let path = data.path().join("removed.wav");
    std::fs::write(&path, b"capture").unwrap();
    let mut recording = TempRecording {
        path: path.clone(),
        delete_on_drop: true,
    };
    std::fs::remove_file(path).unwrap();
    assert_eq!(
        recording.capture_finished(),
        Err("Recording was removed before transcription")
    );
    assert!(recording.delete_on_drop);
    drop(recording);
}

#[test]
fn every_clap_subcommand_is_dispatched_by_cli_entry_gate() {
    use clap::CommandFactory;
    let cmd = Cli::command();
    for sub in cmd.get_subcommands() {
        let name = sub.get_name();
        assert!(
            is_cli_entry_arg(name),
            "subcommand `{name}` is missing from is_cli_entry_arg and would launch the GUI"
        );
        for alias in sub.get_all_aliases() {
            assert!(
                is_cli_entry_arg(alias),
                "alias `{alias}` for `{name}` is missing from is_cli_entry_arg"
            );
        }
    }
    assert!(!is_cli_entry_arg("-psn_0_12345"));
}

#[test]
fn retry_refresh_precedes_cli_app_setup_and_startup_sweep() {
    let source = include_str!("entry.rs");
    let entry = source
        .split("let wants_json = command.wants_json();")
        .nth(1)
        .unwrap();
    assert!(
        entry.find("file_jobs::refresh_retry(&args.file)").unwrap()
            < entry.find("build_cli_app_with_remote(context,").unwrap()
    );
}

#[test]
fn finalized_retry_recording_survives_error_but_success_and_capture_error_delete() {
    let data = tempfile::tempdir().unwrap();
    let dir = crate::recording::file_jobs::cli_directory(data.path()).unwrap();
    let path = dir.join("cli-recording-20261031123000123_abcdef12.wav");
    std::fs::write(&path, b"finalized capture").unwrap();
    drop(TempRecording {
        path: path.clone(),
        delete_on_drop: false,
    });
    assert!(
        path.exists(),
        "transcription errors must retain the advertised retry"
    );
    drop(TempRecording {
        path: path.clone(),
        delete_on_drop: true,
    });
    assert!(!path.exists());
    std::fs::write(&path, b"unfinished capture").unwrap();
    drop(TempRecording {
        path: path.clone(),
        delete_on_drop: true,
    });
    assert!(
        !path.exists(),
        "capture errors must not retain unusable files"
    );
}

#[test]
fn measurement_commands_parse_without_exposing_text_in_debug() {
    let cli = Cli::try_parse_from([
        "voicetypr",
        "polish",
        "--text",
        "private dictation",
        "--keep-words",
        "--style",
        "message",
        "--app-category",
        "chat",
        "--language",
        "en",
        "--json",
    ])
    .unwrap();
    assert!(!format!("{cli:?}").contains("private dictation"));
    assert!(cli.command.as_ref().unwrap().wants_json());
    assert!(matches!(cli.command, Some(CliCommand::Polish(args)) if args.keep_words));
    let cli = Cli::try_parse_from([
        "voicetypr",
        "polish-eval",
        "--fixture",
        "sample.jsonl",
        "--concurrency",
        "2",
        "--out",
        ".tmp/eval",
    ])
    .unwrap();
    assert!(matches!(cli.command, Some(CliCommand::PolishEval(_))));
}
#[test]
fn stream_bench_auto_selects_native_model_engines() {
    assert_eq!(
        resolve_stream_bench_engine("parakeet-unified-640ms", "auto").unwrap(),
        ParakeetStreamEngine::UnifiedEnglish
    );
    assert_eq!(
        resolve_stream_bench_engine("nemotron-multilingual-1120ms", "auto").unwrap(),
        ParakeetStreamEngine::NemotronMultilingual
    );
    assert_eq!(
        resolve_stream_bench_engine("parakeet-tdt-0.6b-v3", "auto").unwrap(),
        ParakeetStreamEngine::DecodeAhead
    );
    assert_eq!(
        resolve_stream_bench_engine("cohere-transcribe-2-nano-8bit", "auto").unwrap(),
        ParakeetStreamEngine::CoherePreview
    );
    for model in ["cohere-transcribe-2-8bit", "cohere-transcribe-2-full"] {
        for engine in ["auto", "decode_ahead", "cohere_preview"] {
            assert!(resolve_stream_bench_engine(model, engine).is_err());
        }
    }
    assert_eq!(
        resolve_stream_bench_engine("cohere-transcribe-2-nano-full", "cohere_preview").unwrap(),
        ParakeetStreamEngine::CoherePreview
    );
}

#[test]
fn parse_server_requires_port() {
    assert!(parse_server("localhost").is_err());
    let parsed = parse_server("localhost:47842").unwrap();
    assert_eq!(parsed.0, "localhost");
    assert_eq!(parsed.1, 47842);
}

#[test]
fn transcribe_audio_context_defaults_to_none_and_accepts_override() {
    for (extra, expected) in [(vec![], None), (vec!["--audio-ctx", "512"], Some(512))] {
        let mut argv = vec!["voicetypr", "transcribe", "--file", "sample.wav"];
        argv.extend(extra);
        let cli = Cli::try_parse_from(argv).unwrap();
        assert!(
            matches!(cli.command, Some(CliCommand::Transcribe(args)) if args.audio_ctx == expected)
        );
    }
}

#[test]
fn remote_tls_and_legacy_consent_are_mutually_exclusive() {
    let fingerprint = "ab".repeat(32);
    for command in ["record", "transcribe"] {
        let mut args = vec!["voicetypr", command, "--server", "localhost:47842"];
        if command == "transcribe" {
            args.extend(["--file", "sample.wav"]);
        } else {
            args.push("--until-silence");
        }
        args.extend(["--server-fingerprint", &fingerprint]);
        assert!(Cli::try_parse_from(&args).is_ok());
        args.push("--server-allow-plaintext");
        assert!(Cli::try_parse_from(&args).is_err());
    }
}

#[test]
fn cli_parses_muse_probe_and_redacts_debug_arguments() {
    let command = Cli::try_parse_from([
        "voicetypr",
        "transcribe-muse",
        "private.wav",
        "--json",
        "--language",
        "bn",
        "--vocab-file",
        "private.txt",
        "--endpoint",
        "https://127.0.0.1:12345/private",
    ])
    .unwrap()
    .command
    .unwrap();
    assert!(command.wants_json());
    assert!(!format!("{command:?}").contains("private"));
    let CliCommand::TranscribeMuse(args) = command else {
        panic!("expected Muse probe");
    };
    assert_eq!(args.file, PathBuf::from("private.wav"));
    assert_eq!(args.language.as_deref(), Some("bn"));
    assert_eq!(args.vocab_file, Some(PathBuf::from("private.txt")));
    assert_eq!(
        args.endpoint.as_deref(),
        Some("https://127.0.0.1:12345/private")
    );
}

#[test]
fn cli_parses_transcribe_command() {
    let cli = Cli::try_parse_from([
        "voicetypr",
        "transcribe",
        "--file",
        "sample.wav",
        "--server",
        "localhost:47842",
        "--password",
        "secret",
        "--json",
    ])
    .unwrap();

    match cli.command {
        Some(CliCommand::Transcribe(args)) => {
            assert_eq!(args.file, PathBuf::from("sample.wav"));
            assert_eq!(args.server.as_deref(), Some("localhost:47842"));
            assert_eq!(args.password.as_deref(), Some("secret"));
            assert!(args.json);
        }
        other => panic!("unexpected command: {:?}", other),
    }
}

#[test]
fn cli_parses_record_command() {
    let cli = Cli::try_parse_from(["voicetypr", "record", "--until-silence", "--json"]).unwrap();

    match cli.command {
        Some(CliCommand::Record(args)) => {
            assert!(args.until_silence);
            assert!(args.json);
        }
        other => panic!("unexpected command: {:?}", other),
    }
}

#[test]
fn cli_parses_status_json_flag() {
    let cli = Cli::try_parse_from(["voicetypr", "status", "--json"]).unwrap();
    match cli.command {
        Some(CliCommand::Status(args)) => assert!(args.json),
        other => panic!("unexpected command: {:?}", other),
    }

    let cli = Cli::try_parse_from(["voicetypr", "status"]).unwrap();
    match cli.command {
        Some(CliCommand::Status(args)) => assert!(!args.json),
        other => panic!("unexpected command: {:?}", other),
    }
}

#[test]
fn cli_parses_models_json_flag() {
    let cli = Cli::try_parse_from(["voicetypr", "models", "--json"]).unwrap();
    match cli.command {
        Some(CliCommand::Models(args)) => assert!(args.json),
        other => panic!("unexpected command: {:?}", other),
    }

    let cli = Cli::try_parse_from(["voicetypr", "models"]).unwrap();
    match cli.command {
        Some(CliCommand::Models(args)) => assert!(!args.json),
        other => panic!("unexpected command: {:?}", other),
    }
}

#[test]
fn format_availability_none_when_all_false() {
    let snap = crate::RecognitionAvailabilitySnapshot {
        tinyasr_available: false,
        whisper_available: false,
        parakeet_available: false,
        cloud_selected: false,
        cloud_ready: false,
        remote_selected: false,
        remote_status: crate::remote::settings::ConnectionStatus::default(),
        remote_last_checked: 0,
        remote_available: false,
    };
    assert_eq!(format_availability(&snap), "none");
}

#[test]
fn format_availability_lists_available_engines() {
    let snap = crate::RecognitionAvailabilitySnapshot {
        tinyasr_available: false,
        whisper_available: true,
        parakeet_available: false,
        cloud_selected: true,
        cloud_ready: true,
        remote_selected: false,
        remote_status: crate::remote::settings::ConnectionStatus::default(),
        remote_last_checked: 0,
        remote_available: true,
    };
    assert_eq!(format_availability(&snap), "whisper, cloud, remote");
}

#[test]
fn format_availability_cloud_requires_ready() {
    let snap = crate::RecognitionAvailabilitySnapshot {
        tinyasr_available: false,
        whisper_available: false,
        parakeet_available: false,
        cloud_selected: true,
        cloud_ready: false, // selected but not ready
        remote_selected: false,
        remote_status: crate::remote::settings::ConnectionStatus::default(),
        remote_last_checked: 0,
        remote_available: false,
    };
    assert_eq!(format_availability(&snap), "none");
}

#[test]
fn format_cli_error_json_is_parseable() {
    let s = format_cli_error("boom \"quoted\"", true);
    let v: serde_json::Value = serde_json::from_str(&s).unwrap();
    assert_eq!(v["error"], "boom \"quoted\"");
}

#[test]
fn format_cli_error_plain_is_prefixed() {
    assert_eq!(format_cli_error("boom", false), "Error: boom");
}

#[test]
fn parse_server_rejects_nonnumeric_port() {
    let err = parse_server("host:abc").unwrap_err().to_string();
    assert!(err.contains("not a valid port"), "got: {err}");
}

#[test]
fn parse_server_rejects_missing_host() {
    let err = parse_server(":47842").unwrap_err().to_string();
    assert!(err.contains("missing host"), "got: {err}");
}

#[test]
fn parse_server_rejects_port_zero() {
    let err = parse_server("host:0").unwrap_err().to_string();
    assert!(err.contains("not a valid port"), "got: {err}");
}

#[test]
fn wants_json_reflects_flag() {
    let cli = Cli::try_parse_from(["voicetypr", "status", "--json"]).unwrap();
    assert!(cli.command.unwrap().wants_json());
    let cli = Cli::try_parse_from(["voicetypr", "status"]).unwrap();
    assert!(!cli.command.unwrap().wants_json());
}

#[test]
fn warm_ai_key_cache_uses_catalog_provider_list() {
    // warm_ai_key_cache now iterates ai_provider_key_names() instead of a
    // hardcoded array. The dynamic list must still cover every provider the
    // hardcoded list did, and yield exact ai_api_key_<provider> keys.
    let names = ai_provider_key_names();
    for legacy in ["openai", "anthropic", "gemini", "custom"] {
        let key = format!("ai_api_key_{}", legacy);
        assert!(names.contains(&key), "dynamic key list missing {}", key);
    }
    // Every key is a proper ai_api_key_<provider>; stripping recovers a
    // valid provider id (what CacheApiKeyArgs re-prefixes).
    for key_name in &names {
        assert!(
            key_name.starts_with("ai_api_key_"),
            "unexpected key shape: {}",
            key_name
        );
    }
}

#[test]
fn router_plan_cloud_scope_follows_only_the_active_cloud_engine() {
    let keys = vec!["soniox".to_string(), "deepgram".to_string()];
    assert_eq!(router_plan_cloud_scope("deepgram", &keys), vec!["deepgram"]);
    assert!(router_plan_cloud_scope("whisper", &keys).is_empty());
    assert!(router_plan_cloud_scope("remote", &keys).is_empty());
    assert!(router_plan_cloud_scope("openai", &keys).is_empty());
}

#[test]
fn router_plan_alternates_obey_the_active_compute_bound() {
    use crate::recognition::router_v2::{ComputeTarget, MultiLanguagePlan, PlannedEngine};
    let local = PlannedEngine::runtime("whisper", "large-v3-turbo");
    let cloud = PlannedEngine::runtime("soniox", "stt-async-v6");
    let plan = || MultiLanguagePlan::PrimaryWithAlternates {
        primary: PlannedEngine::runtime("whisper", "large-v3-turbo"),
        alternates: vec![local.clone(), cloud.clone()],
        spoken: vec!["en".into(), "de".into()],
    };

    let MultiLanguagePlan::PrimaryWithAlternates { alternates, .. } =
        filter_plan_for_bound(plan(), ComputeTarget::Local, false)
    else {
        panic!("plan shape changed")
    };
    assert_eq!(alternates, vec![local.clone()]);

    let MultiLanguagePlan::PrimaryWithAlternates { alternates, .. } =
        filter_plan_for_bound(plan(), ComputeTarget::Cloud, true)
    else {
        panic!("plan shape changed")
    };
    assert_eq!(alternates, vec![cloud.clone()]);

    let MultiLanguagePlan::PrimaryWithAlternates { alternates, .. } =
        filter_plan_for_bound(plan(), ComputeTarget::Cloud, false)
    else {
        panic!("plan shape changed")
    };
    assert!(alternates.is_empty());
}

#[test]
fn router_plan_remote_is_fail_closed_with_no_reroute() {
    let plan = fail_closed_remote_plan(vec!["en".into(), "de".into()], "remote".into());
    let crate::recognition::router_v2::MultiLanguagePlan::PrimaryWithAlternates {
        primary,
        alternates,
        ..
    } = plan
    else {
        panic!("remote multilingual plan must remain explicit: {plan:?}")
    };
    assert_eq!(
        primary.compute,
        crate::recognition::router_v2::ComputeTarget::Remote
    );
    assert!(alternates.is_empty());
}
