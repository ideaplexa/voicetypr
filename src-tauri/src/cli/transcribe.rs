use std::env;
use std::error::Error;
use std::io::BufRead;
use std::path::{Path, PathBuf};

use serde_json::json;

use crate::commands::audio::{
    recording_license_state, transcribe_audio_file_for_cli, RecordingLicenseState,
};
use crate::commands::license::RuntimeLicenseCache;
use crate::commands::settings::get_settings;
use crate::remote::client::{
    self, RemoteDeliveryMode, RemoteServerConnection, TranscriptionRequest, TranscriptionSource,
};
use crate::transcription::{
    TranscriptionJob, TranscriptionResult, TranscriptionSource as ContractSource,
};

use super::record::resolve_cli_model_selection;
use super::writing::{add_cli_writing_payload_fields, load_cli_writing_context, CliWritingContext};
use super::{print_transcript, CliCommand, TranscribeArgs, TranscribeMuseArgs};

pub(super) async fn run_transcribe_muse(
    args: &TranscribeMuseArgs,
) -> Result<(), crate::cloud_stt::muse::MuseError> {
    use crate::cloud_stt::muse::{self, MuseConfig, MuseError};

    let api_key = env::var("MUSE_API_KEY").map_err(|_| MuseError::Auth)?;
    let started = std::time::Instant::now();
    let output = muse::transcribe(
        &args.file,
        MuseConfig {
            api_key: &api_key,
            endpoint: args.endpoint.as_deref(),
            language: args.language.as_deref(),
            vocabulary_file: args.vocab_file.as_deref(),
            keywords: None,
        },
    )
    .await?;
    if args.json {
        println!(
            "{}",
            json!({
                "text": output.text,
                "model": muse::MODEL,
                "engine": "muse",
                "audio_duration_ms": output.audio_duration_ms,
                "elapsed_ms": started.elapsed().as_millis() as u64,
                "formatted": output.formatted,
                "needs_polish": output.needs_polish,
            })
        );
    } else {
        println!("{}", output.text);
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(super) enum DeliverArg {
    #[value(name = "return-text")]
    ReturnText,
    #[value(name = "paste-at-cursor")]
    PasteAtCursor,
}

impl DeliverArg {
    fn remote_delivery(self) -> Option<RemoteDeliveryMode> {
        match self {
            Self::ReturnText => None,
            Self::PasteAtCursor => Some(RemoteDeliveryMode::PasteAtCursor),
        }
    }
}

pub(super) fn validate_delivery(
    delivery: DeliverArg,
    has_server: bool,
) -> Result<(), &'static str> {
    if delivery == DeliverArg::PasteAtCursor && !has_server {
        return Err(
            "--deliver paste-at-cursor only works with --server; local and cloud transcriptions return text only.",
        );
    }
    Ok(())
}

pub(super) async fn run_transcribe(
    app: &tauri::AppHandle,
    args: TranscribeArgs,
) -> Result<(), Box<dyn Error>> {
    let files: Vec<&PathBuf> = std::iter::once(&args.file).chain(&args.also_file).collect();
    if let Some(missing) = files.iter().find(|file| !file.exists()) {
        return Err(format!("Audio file not found: {}", missing.display()).into());
    }
    if let Err(message) = validate_delivery(args.deliver, args.server.is_some()) {
        return Err(message.into());
    }
    let target = match args.server.as_deref() {
        Some(server) => CliTarget::Remote {
            server,
            password: resolve_password(args.password.clone(), args.password_stdin)?,
        },
        None => {
            let settings = get_settings(app.clone()).await?;
            let (model, engine) = resolve_cli_model_selection(
                args.model.as_deref(),
                args.engine.as_deref(),
                &settings,
            )?;
            CliTarget::Local { model, engine }
        }
    };

    let writing = load_cli_writing_context(
        app,
        args.apply_writing,
        args.no_polish,
        &args.pack,
        args.app.clone(),
    )
    .await?;

    if let Some(threads) = args.onnx_threads {
        crate::parakeet::onnx::threads::set_cli_override(threads.into());
    }

    if args.also_file.is_empty() {
        let payload = transcribe_one(app, &args, &target, &args.file, writing.as_ref()).await?;
        if args.json {
            println!("{}", serde_json::to_string_pretty(&payload)?);
        } else {
            print_transcript(&payload);
        }
        return Ok(());
    }

    // One process for every file keeps the model loaded between them.
    let mut failed = 0;
    for file in &files {
        let started = std::time::Instant::now();
        match transcribe_one(app, &args, &target, file, writing.as_ref()).await {
            Ok(mut payload) if args.json => {
                payload["file"] = json!(file);
                payload["elapsed_ms"] = json!(started.elapsed().as_millis() as u64);
                println!("{}", serde_json::to_string(&payload)?);
            }
            Ok(payload) => print_transcript(&payload),
            Err(error) if args.json => {
                failed += 1;
                println!("{}", json!({ "file": file, "error": error.to_string() }));
            }
            Err(error) => {
                failed += 1;
                eprintln!("{}: {error}", file.display());
            }
        }
    }
    if failed > 0 {
        return Err(format!("{failed} of {} files failed", files.len()).into());
    }
    Ok(())
}

enum CliTarget<'a> {
    Remote {
        server: &'a str,
        password: Option<String>,
    },
    Local {
        model: String,
        engine: Option<String>,
    },
}

async fn transcribe_one(
    app: &tauri::AppHandle,
    args: &TranscribeArgs,
    target: &CliTarget<'_>,
    file: &Path,
    writing: Option<&CliWritingContext>,
) -> Result<serde_json::Value, Box<dyn Error>> {
    Ok(match target {
        CliTarget::Remote { server, password } => {
            transcribe_via_remote(
                app,
                file,
                server,
                RemoteTranscriptionOptions {
                    password: password.clone(),
                    fingerprint: args.server_fingerprint.clone(),
                    plaintext_allowed: args.server_allow_plaintext,
                    language_override: args.language.clone(),
                    delivery: args.deliver.remote_delivery(),
                },
                writing,
            )
            .await?
        }
        CliTarget::Local { model, engine } => {
            let cli_options = writing
                .map(CliWritingContext::transcription_options)
                .unwrap_or_default();
            let t = transcribe_audio_file_for_cli(
                app.clone(),
                file.to_string_lossy().to_string(),
                model.clone(),
                engine.clone(),
                args.language.clone(),
                args.audio_ctx,
                args.speed_mode,
                cli_options,
            )
            .await?;
            let mut payload = json!({ "text": t.text, "words": t.words, "metadata": t.metadata, "model": model, "engine": engine });
            if let Some(threads) = crate::parakeet::onnx::threads::used() {
                payload["onnx_intra_threads"] = json!(threads);
            }
            add_cli_writing_payload_fields(
                &mut payload,
                writing,
                writing.is_some_and(|context| context.apply_writing),
            );
            payload
        }
    })
}

#[cfg(feature = "measure-build")]
pub(super) const MEASURE_BUNDLE_IDENTIFIER: &str = "com.ideaplexa.voicetypr.measure";

#[cfg(feature = "measure-build")]
pub(super) fn measure_build_allows_cli(command: &CliCommand, identifier: &str) -> bool {
    identifier == MEASURE_BUNDLE_IDENTIFIER
        && match command {
            CliCommand::Transcribe(args) => args.server.is_none(),
            CliCommand::StreamBench(_) | CliCommand::StopBench(_) => true,
            _ => false,
        }
}

#[cfg(not(feature = "measure-build"))]
pub(super) fn measure_build_allows_cli(_command: &CliCommand, _identifier: &str) -> bool {
    false
}

/// Every command that turns audio into text needs this device's license or
/// trial, whether it transcribes here or on another computer (`--server`).
pub(super) fn cli_transcription_gate(
    command: &CliCommand,
    check: &Result<crate::license::LicenseStatus, String>,
) -> Result<(), &'static str> {
    match command {
        CliCommand::Transcribe(_)
        | CliCommand::Record(_)
        | CliCommand::StreamBench(_)
        | CliCommand::StopBench(_) => cli_license_decision(check),
        _ => Ok(()),
    }
}

/// The CLI takes the hotkey's licence decision. A check that failed is
/// reported as a failed check, never as an ended trial.
pub(crate) fn cli_license_decision(
    check: &Result<crate::license::LicenseStatus, String>,
) -> Result<(), &'static str> {
    match recording_license_state(&RuntimeLicenseCache::from_check(check)) {
        RecordingLicenseState::Ready => Ok(()),
        RecordingLicenseState::Blocked => Err(
            "No active license or trial. Buy a license or enter your key in Voicetypr → Settings → License, then try again.",
        ),
        RecordingLicenseState::VerificationRequired => Err(
            "Voicetypr needs to verify your license online. Connect to the internet, open Voicetypr → Settings → License and choose Recheck, then try again.",
        ),
        RecordingLicenseState::CheckFailed | RecordingLicenseState::Loading => Err(
            "Could not check your Voicetypr license (network or server problem). Check your connection and try again.",
        ),
    }
}

pub(super) fn remote_speech_language(language_override: Option<&str>, configured: &str) -> String {
    language_override
        .map(str::to_string)
        .unwrap_or_else(|| configured.to_string())
}

pub(super) struct RemoteTranscriptionOptions {
    pub(super) password: Option<String>,
    pub(super) fingerprint: Option<String>,
    pub(super) plaintext_allowed: bool,
    pub(super) language_override: Option<String>,
    pub(super) delivery: Option<RemoteDeliveryMode>,
}

pub(super) fn add_remote_delivery_payload_field(
    payload: &mut serde_json::Value,
    delivery: Option<RemoteDeliveryMode>,
    delivered: Option<bool>,
) {
    if delivery == Some(RemoteDeliveryMode::PasteAtCursor) {
        payload["delivered"] = json!(delivered.unwrap_or(false));
    }
}

pub(super) async fn transcribe_via_remote(
    app: &tauri::AppHandle,
    file: &Path,
    server: &str,
    remote: RemoteTranscriptionOptions,
    cli_writing: Option<&CliWritingContext>,
) -> Result<serde_json::Value, Box<dyn Error>> {
    let settings = get_settings(app.clone()).await?;
    let (host, port) = parse_server(server)?;
    let normalized_file = crate::recording::file_jobs::normalize(file.to_path_buf())
        .await
        .map_err(std::io::Error::other)?;
    let audio_data = std::fs::read(normalized_file.path())?;
    let personal_dictation = match cli_writing {
        Some(context) => crate::writing::job_pipeline_config_with_overrides(
            app,
            None,
            &context.pipeline_overrides(),
        )?
        .personal_dictation(),
        None => crate::writing::job_pipeline_config(app, None)?.personal_dictation(),
    };
    let transcription_task = if personal_dictation {
        crate::commands::settings::TRANSCRIPTION_TASK_TRANSCRIBE.to_string()
    } else {
        settings.transcription_task.clone()
    };
    let speech_language = remote_speech_language(
        remote.language_override.as_deref(),
        &settings.speech_language,
    );
    let request = TranscriptionRequest::new(audio_data, TranscriptionSource::Upload)
        .with_language_and_task(
            Some(speech_language.clone()),
            Some(transcription_task.clone()),
        )
        .with_delivery(remote.delivery);
    let timeout_ms = client::timeout_ms_for_wav_file(
        normalized_file.path().to_string_lossy().as_ref(),
        TranscriptionSource::Upload,
    );
    let connection = RemoteServerConnection::new(host, port, remote.password)
        .with_trust(remote.fingerprint, remote.plaintext_allowed);
    let response = client::transcribe_audio(&connection, request, timeout_ms).await?;

    let job = TranscriptionJob::from_legacy_settings(
        ContractSource::RemoteServer,
        "remote",
        response.model.clone(),
        Some(speech_language),
        transcription_task == crate::commands::settings::TRANSCRIPTION_TASK_TRANSLATE_TO_ENGLISH,
    );
    let transcription = TranscriptionResult::new(&job, response.text)
        .with_transcript_language(response.transcript_language)
        .with_processing_duration_ms(Some(response.duration_ms));
    let writing = match cli_writing {
        Some(context) => crate::writing::process_transcription_with_overrides(
            app.clone(),
            transcription,
            context.pipeline_overrides(),
        )
        .await
        .map_err(|error| std::io::Error::other(error.user_message()))?,
        None => crate::writing::process_transcription(app.clone(), transcription)
            .await
            .map_err(|error| std::io::Error::other(error.user_message()))?,
    };

    let delivered = response.delivered;
    let mut payload = json!({
        "text": writing.final_text,
        "output_language": writing.output_language,
        "mode": writing.mode,
        "applied_operations": writing.applied_operations,
        "warnings": writing.warnings,
        "model": response.model,
        "duration_ms": response.duration_ms,
    });
    add_remote_delivery_payload_field(&mut payload, remote.delivery, delivered);
    add_cli_writing_payload_fields(&mut payload, cli_writing, true);
    Ok(payload)
}

pub(super) fn resolve_password(
    password: Option<String>,
    password_stdin: bool,
) -> Result<Option<String>, Box<dyn Error>> {
    if password_stdin {
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line)?;
        let trimmed = line.trim().to_owned();
        return Ok(if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        });
    }
    if password.is_some() {
        return Ok(password);
    }
    Ok(env::var("VOICETYPR_REMOTE_PASSWORD")
        .ok()
        .filter(|s| !s.is_empty()))
}

pub(super) fn parse_server(value: &str) -> Result<(String, u16), Box<dyn Error>> {
    let (host, port_str) = value.rsplit_once(':').ok_or_else(|| {
        format!("Invalid --server '{value}': expected host:port, e.g. 192.168.1.10:47842")
    })?;
    if host.is_empty() {
        return Err(format!("Invalid --server '{value}': missing host, expected host:port").into());
    }
    let port = port_str.parse::<u16>().map_err(|_| {
        format!("Invalid --server '{value}': '{port_str}' is not a valid port (1-65535)")
    })?;
    if port == 0 {
        return Err(
            format!("Invalid --server '{value}': '0' is not a valid port (1-65535)").into(),
        );
    }
    Ok((host.to_string(), port))
}
