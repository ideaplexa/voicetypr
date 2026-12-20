mod gemini_probe;
mod return_probe;
mod stop_bench;
mod stop_probe;
mod vocabulary;

use std::env;
use std::error::Error;
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use clap::{Args, Parser, Subcommand};
use serde_json::json;
use tauri::async_runtime::{Mutex as AsyncMutex, RwLock as AsyncRwLock};
use tauri::Manager;

use crate::audio::recorder::{
    wait_for_readiness, AudioRecorder, CaptureInterrupt, RecordingReadiness,
};
use crate::audio::silence_detector::{EndOfSpeech, SilenceDetectorEvent};
use crate::commands::ai::{ai_provider_key_names, cache_ai_api_key, CacheApiKeyArgs};
use crate::commands::audio::{
    recording_license_state, transcribe_audio_file_for_cli, CliTranscriptionOptions,
    RecordingLicenseState,
};
use crate::commands::keyring::keyring_get;
use crate::commands::license::{check_license_status, RuntimeLicenseCache};
use crate::commands::model::get_model_status;
use crate::commands::remote::load_remote_settings;
use crate::commands::settings::get_settings;
use crate::parakeet::messages::{ParakeetStreamConfig, ParakeetStreamEngine};
use crate::parakeet::ParakeetManager;
use crate::remote::client::{
    self, RemoteServerConnection, TranscriptionRequest, TranscriptionSource,
};
use crate::remote::lifecycle::RemoteServerManager;
use crate::state::AppState;
use crate::transcription::{
    TranscriptionJob, TranscriptionResult, TranscriptionSource as ContractSource,
};
use crate::whisper::cache::TranscriberCache;
use crate::whisper::gpu_sidecar::GpuSidecarClient;
use crate::whisper::manager::WhisperManager;

#[derive(Parser, Debug)]
#[command(name = "voicetypr", version, about = "Voicetypr CLI")]
struct Cli {
    #[command(subcommand)]
    command: Option<CliCommand>,
}

#[derive(Subcommand, Debug)]
enum CliCommand {
    /// Install or inspect the Voicetypr agent skill.
    #[command(subcommand)]
    Agent(crate::agent_loop::install::AgentCommand),
    /// Recover the last saved dictation with desktop consent.
    #[command(subcommand)]
    LastTake(crate::agent_loop::last_take::LastTakeCommand),
    /// Generate a privacy-scrubbed diagnostic bundle.
    Diagnose(crate::agent_loop::diagnose::DiagnoseArgs),
    #[command(subcommand)]
    Vocabulary(vocabulary::Vocabulary),
    /// Export, inspect or import a privacy-safe settings profile.
    Profile(crate::profile::cli::ProfileArgs),
    /// List or explicitly run a macOS Shortcut.
    Action(crate::shortcuts_actions::ActionArgs),
    /// Read an agent reply aloud using the local system voice.
    Speak(crate::speech_out::SpeakArgs),
    /// Verify clipboard delivery without opening the desktop app.
    Clipboard(crate::writing::clipboard_transaction::cli::ClipboardArgs),
    /// Diagnose shortcuts without opening a GUI or capturing input.
    Hotkey(crate::trigger::cli::HotkeyArgs),
    /// Measure advisory Silero VAD without initializing the desktop app.
    Vad(crate::audio::vad_cli::VadArgs),
    /// Inspect nearby text without insertion; output is metadata-only by default.
    Context(crate::context_capture::cli::ContextArgs),
    /// Execute a writing instruction read from stdin (plain text or JSON) with your configured AI provider.
    Command(crate::command_mode::Args),
    /// List or reset locally learned per-app tone.
    Tone(crate::writing::tone::ToneArgs),
    /// Polish stdin or --text using the desktop Polish pipeline.
    Polish(crate::ai::polish_cli::PolishArgs),
    #[command(hide = true, name = "polish-eval")]
    PolishEval(crate::ai::polish_eval::EvalArgs),
    /// Start, stop or toggle dictation in the running Voicetypr app, as the shortcut does.
    /// Prints one line; exits 0 when something changed, 3 when the app is not running,
    /// 4 when it did not answer, and 1 when nothing happened.
    Dictate(crate::dictate_cli::DictateArgs),
    /// Run a Model Context Protocol server on stdio for local agent integrations.
    Mcp,
    /// Show version, the selected model/engine, language, and which engines are available.
    Status(StatusArgs),
    /// List speech models and whether each one is downloaded.
    Models(OutputArgs),
    /// Inspect the multilingual Auto-Router v2 plan without transcribing.
    RouterPlan(OutputArgs),
    /// Transcribe an audio file locally, or via a remote Voicetypr server with --server.
    Transcribe(TranscribeArgs),
    /// Evaluate Gemini file transcription using GEMINI_API_KEY.
    #[command(hide = true)]
    TranscribeGemini(gemini_probe::GeminiArgs),
    /// Evaluate Meta Muse using a local WAV and the MUSE_API_KEY environment variable.
    TranscribeMuse(TranscribeMuseArgs),
    /// Record from the microphone until silence, then transcribe the result.
    /// On transcription failure, prints a retry WAV path on stderr. Retry files
    /// expire after 24 hours (cleaned at CLI/desktop startup) or on app reset.
    Record(RecordArgs),
    /// Replay a WAV through the hidden Parakeet streaming prototype and print timing spans.
    #[command(hide = true, name = "stream-bench")]
    StreamBench(StreamBenchArgs),
    /// Replay WAVs at real-time pace and time the text after the audio ends.
    #[command(hide = true, name = "stop-bench")]
    StopBench(stop_bench::StopBenchArgs),
    /// Capture the focused field as a take's start does, wait, then land a
    /// marker through the older-take return and append one JSON line to --out.
    #[command(hide = true, name = "return-probe")]
    ReturnProbe(return_probe::ReturnProbeArgs),
    /// Time pinned public clips' takes stage by stage, from a hold key's
    /// release to the paste, and append one JSON line per take to --out.
    #[command(hide = true, name = "stop-probe")]
    StopProbe(stop_probe::StopProbeArgs),
    /// Remove this installation's folder from the user PATH (run by the Windows
    /// uninstaller). Exits 0 when an entry was removed and 3 when there was none.
    #[command(hide = true, name = "remove-cli-path")]
    RemoveCliPath,
    /// Put this installation back on the user PATH (run by the Windows installer
    /// after a replacing install removed it).
    #[command(hide = true, name = "restore-cli-path")]
    RestoreCliPath,
}

impl CliCommand {
    /// Whether the invoked subcommand requested JSON output, so failures can be emitted
    /// as a parseable error object too.
    fn wants_json(&self) -> bool {
        match self {
            CliCommand::Agent(args) => args.wants_json(),
            CliCommand::LastTake(args) => args.wants_json(),
            CliCommand::Diagnose(args) => args.json,
            CliCommand::Vocabulary(vocabulary::Vocabulary::Rank { json, .. }) => *json,
            CliCommand::Vocabulary(vocabulary::Vocabulary::Add(_)) => false,
            CliCommand::Profile(args) => args.wants_json(),
            CliCommand::Action(a) => a.wants_json(),
            CliCommand::Speak(a) => a.json,
            CliCommand::Clipboard(a) => a.wants_json(),
            CliCommand::Hotkey(a) => a.wants_json(),
            CliCommand::Vad(a) => a.wants_json(),
            CliCommand::Context(a) => a.wants_json(),
            CliCommand::Command(a) => a.json,
            CliCommand::Polish(a) => a.json,
            CliCommand::Tone(a) => a.json,
            CliCommand::PolishEval(_) => false,
            CliCommand::Dictate(a) => a.json,
            CliCommand::Mcp => false,
            CliCommand::Status(a) => a.json,
            CliCommand::Models(a) => a.json,
            CliCommand::RouterPlan(a) => a.json,
            CliCommand::Transcribe(a) => a.json,
            CliCommand::TranscribeGemini(a) => a.json,
            CliCommand::TranscribeMuse(a) => a.json,
            CliCommand::Record(a) => a.json,
            CliCommand::StreamBench(_)
            | CliCommand::StopBench(_)
            | CliCommand::ReturnProbe(_)
            | CliCommand::StopProbe(_) => true,
            CliCommand::RemoveCliPath | CliCommand::RestoreCliPath => false,
        }
    }
}

#[derive(Args, Debug, Clone)]
struct OutputArgs {
    /// Emit JSON instead of human-readable text.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct TranscribeMuseArgs {
    /// A 16 kHz mono 16-bit PCM WAV.
    file: PathBuf,
    /// Emit the transcript, timings and formatting flags as JSON.
    #[arg(long)]
    json: bool,
    /// Optional language code such as bn, hi, or en. Defaults to auto.
    #[arg(long)]
    language: Option<String>,
    /// UTF-8 vocabulary with one keyword or phrase per line.
    #[arg(long)]
    vocab_file: Option<PathBuf>,
    /// WebSocket override. Use only a trusted wss URL or a loopback mock.
    #[arg(long)]
    endpoint: Option<String>,
}

impl std::fmt::Debug for TranscribeMuseArgs {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TranscribeMuseArgs")
            .finish_non_exhaustive()
    }
}

async fn run_transcribe_muse(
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

#[derive(Args, Debug, Clone)]
struct StatusArgs {
    /// Emit JSON instead of human-readable text.
    #[arg(long)]
    json: bool,
}

fn valid_dictionary_pack_id_list() -> String {
    transcript_text::packs::dictionary_pack_metadata()
        .into_iter()
        .map(|pack| pack.id)
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) fn parse_cli_dictionary_pack_id(value: &str) -> Result<String, String> {
    let normalized = value.trim().to_ascii_lowercase();
    if let Some(id) = transcript_text::packs::sanitize_dictionary_pack_ids(&[normalized]).first() {
        return Ok(id.clone());
    }
    Err(format!(
        "unknown dictionary pack '{value}'. Valid pack IDs: {}",
        valid_dictionary_pack_id_list()
    ))
}

fn merge_cli_writing_settings(
    base: &crate::writing::WritingSettings,
    cli_packs: &[String],
) -> crate::writing::WritingSettings {
    let mut merged = base.clone();
    let mut pack_ids = base.enabled_dictionary_packs.clone();
    pack_ids.extend(cli_packs.iter().cloned());
    merged.enabled_dictionary_packs =
        transcript_text::packs::sanitize_dictionary_pack_ids(&pack_ids);
    merged
}

#[derive(Debug, Clone)]
struct CliWritingContext {
    settings: crate::writing::WritingSettings,
    apply_writing: bool,
    force_ai_off: bool,
}

impl CliWritingContext {
    fn transcription_options(&self) -> CliTranscriptionOptions {
        CliTranscriptionOptions {
            writing_settings: Some(self.settings.clone()),
            apply_writing: self.apply_writing,
            force_ai_off: self.force_ai_off,
            engine_vocabulary: true,
        }
    }

    fn pipeline_overrides(&self) -> crate::writing::WritingPipelineOverrides {
        crate::writing::WritingPipelineOverrides {
            settings: Some(self.settings.clone()),
            force_ai_off: self.force_ai_off,
        }
    }
}

fn cli_writing_flags_active(apply_writing: bool, packs: &[String]) -> bool {
    apply_writing || !packs.is_empty()
}

async fn load_cli_writing_context(
    app: &tauri::AppHandle,
    apply_writing: bool,
    no_polish: bool,
    packs: &[String],
    app_name: Option<String>,
) -> Result<Option<CliWritingContext>, Box<dyn Error>> {
    if !cli_writing_flags_active(apply_writing, packs) && app_name.is_none() {
        return Ok(None);
    }
    let mut base =
        crate::writing::vocabulary_scope::load(app, None).map_err(std::io::Error::other)?;
    base.vocabulary.context.app_name = app_name;
    Ok(Some(CliWritingContext {
        settings: merge_cli_writing_settings(&base, packs),
        apply_writing,
        force_ai_off: no_polish,
    }))
}

fn add_cli_writing_payload_fields(
    payload: &mut serde_json::Value,
    context: Option<&CliWritingContext>,
    writing_applied: bool,
) {
    let Some(context) = context else {
        return;
    };
    payload["writing_applied"] = json!(writing_applied);
    payload["dictionary_packs"] = json!(context.settings.enabled_dictionary_packs.as_slice());
}

#[derive(Args, Debug, Clone)]
struct TranscribeArgs {
    /// Path to the audio file to transcribe (wav, mp3, m4a, flac, ...).
    #[arg(long)]
    file: PathBuf,
    /// More files to transcribe after --file in the same run, so the model loads once.
    /// Repeat it per file. With --json, each result prints as one line with its "file"
    /// and "elapsed_ms", the time from handing over the file to having its text.
    #[arg(long = "also-file", value_name = "FILE")]
    also_file: Vec<PathBuf>,
    /// Model to use (e.g. "base", "large-v3-turbo"); defaults to the app's selected model. Run `voicetypr models` to list installed models.
    #[arg(long)]
    model: Option<String>,
    /// Engine override ("whisper" or "parakeet"); defaults to the selected model's engine,
    /// or is inferred from --model when a model is given.
    #[arg(long)]
    engine: Option<String>,
    /// Override the app's speech_language setting for this transcription run.
    #[arg(long)]
    language: Option<String>,
    /// Measurement only: intra-op threads for the Windows Parakeet ONNX session in this
    /// run. Each JSON result records the count used as "onnx_intra_threads".
    #[arg(long, value_parser = clap::value_parser!(u16).range(1..=64))]
    onnx_threads: Option<u16>,
    /// Override Whisper audio context for this transcription run. Only applies when present.
    #[arg(long)]
    audio_ctx: Option<i32>,
    /// Override whisper speed mode (Metal flash-attention) for this run.
    /// Absent => fall back to the app setting; `--speed-mode true|false` forces it.
    #[arg(long)]
    speed_mode: Option<bool>,
    /// Transcribe via a remote Voicetypr server given as host:port (e.g. 192.168.1.10:47842) instead of locally.
    #[arg(long)]
    server: Option<String>,
    /// SHA-256 fingerprint shown in the host's Sharing panel.
    #[arg(long, requires = "server", conflicts_with = "server_allow_plaintext")]
    server_fingerprint: Option<String>,
    /// Allow unencrypted audio and password transport to a legacy host.
    #[arg(long, requires = "server")]
    server_allow_plaintext: bool,
    /// Remote server password. Prefer --password-stdin or VOICETYPR_REMOTE_PASSWORD for automation.
    #[arg(long)]
    password: Option<String>,
    /// Read the remote server password from stdin (safer than --password for automation).
    #[arg(long)]
    password_stdin: bool,
    /// Apply the desktop writing pipeline to local results: vocabulary, replacements, snippets, spoken punctuation, deterministic formatting, and Polish when configured. Default keeps raw recognizer output.
    #[arg(long)]
    apply_writing: bool,
    /// With --apply-writing, force AI Polish off and run only deterministic writing stages.
    #[arg(long, requires = "apply_writing")]
    no_polish: bool,
    /// Enable an industry dictionary pack for this run, for example legal-de or software-dev. Repeat --pack for multiple packs; unknown IDs fail with the valid list.
    #[arg(long = "pack", value_name = "ID", value_parser = parse_cli_dictionary_pack_id)]
    pack: Vec<String>,
    /// Use vocabulary for this app locally. Writing still requires --apply-writing.
    #[arg(long, conflicts_with = "server")]
    app: Option<String>,
    /// Emit a JSON result (text, words, metadata); default prints just the transcript text.
    #[arg(long)]
    json: bool,
}

#[derive(Args, Debug, Clone)]
struct RecordArgs {
    /// Stop recording automatically about 2 seconds after you stop speaking (currently required).
    /// Gives up if no speech is heard within 30 seconds.
    #[arg(long)]
    until_silence: bool,
    /// Model to use (e.g. "base", "large-v3-turbo"); defaults to the app's selected model. Run `voicetypr models` to list installed models.
    #[arg(long)]
    model: Option<String>,
    /// Engine override ("whisper" or "parakeet"); defaults to the selected model's engine,
    /// or is inferred from --model when a model is given.
    #[arg(long)]
    engine: Option<String>,
    /// Transcribe via a remote Voicetypr server given as host:port (e.g. 192.168.1.10:47842) instead of locally.
    #[arg(long)]
    server: Option<String>,
    /// SHA-256 fingerprint shown in the host's Sharing panel.
    #[arg(long, requires = "server", conflicts_with = "server_allow_plaintext")]
    server_fingerprint: Option<String>,
    /// Allow unencrypted audio and password transport to a legacy host.
    #[arg(long, requires = "server")]
    server_allow_plaintext: bool,
    /// Remote server password. Prefer --password-stdin or VOICETYPR_REMOTE_PASSWORD for automation.
    #[arg(long)]
    password: Option<String>,
    /// Read the remote server password from stdin (safer than --password for automation).
    #[arg(long)]
    password_stdin: bool,
    /// Apply the desktop writing pipeline to local results: vocabulary, replacements, snippets, spoken punctuation, deterministic formatting, and Polish when configured. Default keeps raw recognizer output.
    #[arg(long)]
    apply_writing: bool,
    /// With --apply-writing, force AI Polish off and run only deterministic writing stages.
    #[arg(long, requires = "apply_writing")]
    no_polish: bool,
    /// Enable an industry dictionary pack for this run, for example legal-de or software-dev. Repeat --pack for multiple packs; unknown IDs fail with the valid list.
    #[arg(long = "pack", value_name = "ID", value_parser = parse_cli_dictionary_pack_id)]
    pack: Vec<String>,
    /// Use vocabulary for this app locally. Writing still requires --apply-writing.
    #[arg(long, conflicts_with = "server")]
    app: Option<String>,
    /// Emit a JSON result (text, words, metadata, stop_reason); default prints just the transcript text.
    #[arg(long)]
    json: bool,
}

#[derive(Args, Debug, Clone)]
struct StreamBenchArgs {
    /// Path to an i16 WAV file to replay at real-time pace.
    #[arg(long)]
    file: PathBuf,
    /// Parakeet model to use; defaults to the app's selected model.
    #[arg(long)]
    model: Option<String>,
    /// Streaming engine to benchmark; auto selects the production engine for the model.
    #[arg(long, default_value = "auto")]
    engine: String,
    /// EOU chunk size in milliseconds: 160, 320, or 1280.
    #[arg(long, default_value_t = 320)]
    chunk_ms: u16,
    /// Use .streaming with hypothesisChunkSeconds tuned to 0.5.
    #[arg(long)]
    tuned_hypothesis_500ms: bool,
    /// Use the live-preview window geometry (1s chunk / 0.5s right context).
    #[arg(long)]
    preview_geometry: bool,
}

fn is_cli_entry_arg(first_arg: &str) -> bool {
    matches!(
        first_arg,
        "-h" | "--help"
            | "help"
            | "-V"
            | "--version"
            | "agent"
            | "last-take"
            | "diagnose"
            | "status"
            | "vocabulary"
            | "profile"
            | "mcp"
            | "dictate"
            | "hotkey"
            | "models"
            | "router-plan"
            | "transcribe"
            | "transcribe-gemini"
            | "transcribe-muse"
            | "record"
            | "stream-bench"
            | "stop-bench"
            | "return-probe"
            | "stop-probe"
            | "remove-cli-path"
            | "restore-cli-path"
            | "command"
            | "polish"
            | "polish-eval"
            | "vad"
            | "clipboard"
            | "context"
            | "action"
            | "speak"
            | "tone"
    )
}

pub fn maybe_run_from_env_with_context(
    context: tauri::Context<tauri::Wry>,
) -> Result<bool, Box<dyn Error>> {
    crate::initialize_tls();
    crate::audio::silero_vad::initialize_logging();
    let first_arg = env::args().nth(1);
    let Some(first_arg) = first_arg.as_deref() else {
        return Ok(false);
    };
    if !is_cli_entry_arg(first_arg) {
        return Ok(false);
    }

    // Windows release builds are GUI-subsystem (see main.rs `windows_subsystem = "windows"`),
    // so the process starts with no console and CLI output would vanish into a null handle.
    // We've confirmed this is a CLI route, so attach the parent terminal's console before
    // any println!/eprintln! or clap --help/--version output is produced.
    #[cfg(windows)]
    attach_parent_console();

    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(e) => {
            use clap::error::ErrorKind;
            // Help/version aren't failures: let clap print them to stdout and exit 0.
            if matches!(
                e.kind(),
                ErrorKind::DisplayHelp
                    | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
                    | ErrorKind::DisplayVersion
            ) {
                e.exit();
            }
            // A real usage error: in --json mode emit a parseable object so agents can read
            // why parsing failed; otherwise use clap's human-readable usage output.
            if first_arg == "action" {
                eprintln!(
                    "{}",
                    format_cli_error(
                        "Invalid action arguments. See voicetypr action --help.",
                        env::args().skip(1).any(|a| a == "--json")
                    )
                );
                std::process::exit(2);
            }
            if first_arg == "speak" {
                eprintln!(
                    "{}",
                    format_cli_error(
                        "Invalid speech CLI arguments. Run voicetypr speak --help for usage.",
                        env::args().skip(1).any(|a| a == "--json")
                    )
                );
                std::process::exit(2);
            }
            if matches!(
                first_arg,
                "command"
                    | "polish"
                    | "polish-eval"
                    | "vad"
                    | "clipboard"
                    | "context"
                    | "transcribe-gemini"
                    | "transcribe-muse"
                    | "tone"
            ) {
                eprintln!(
                    "{}",
                    format_cli_error(
                        "Invalid measurement CLI arguments; use --help",
                        env::args().skip(1).any(|a| a == "--json")
                    )
                );
                std::process::exit(2);
            }
            if env::args().skip(1).any(|a| a == "--json") {
                eprintln!("{}", format_cli_error(&e.to_string(), true));
                std::process::exit(2);
            }
            e.exit();
        }
    };
    let Some(command) = cli.command else {
        return Ok(false);
    };
    if matches!(
        command,
        CliCommand::RemoveCliPath | CliCommand::RestoreCliPath
    ) {
        let result = if matches!(command, CliCommand::RemoveCliPath) {
            crate::commands::cli_tool::remove_install_dir_from_path()
        } else {
            crate::commands::cli_tool::restore_install_dir_on_path().map(|()| true)
        };
        match result {
            Ok(true) => std::process::exit(0),
            Ok(false) => std::process::exit(3),
            Err(error) => {
                eprintln!("{}", format_cli_error(&error, false));
                std::process::exit(1);
            }
        }
    }
    if let CliCommand::Action(args) = &command {
        std::process::exit(crate::shortcuts_actions::run(args));
    }
    if let CliCommand::Speak(args) = &command {
        match crate::speech_out::run(args) {
            Ok(()) => std::process::exit(0),
            Err(error) => {
                eprintln!("{}", format_cli_error(&error.to_string(), args.json));
                std::process::exit(1);
            }
        }
    }
    // Talks to the running app only; it never sets one up here.
    if let CliCommand::Dictate(args) = &command {
        std::process::exit(crate::dictate_cli::client::run(
            &context.config().identifier,
            args,
        ));
    }
    if let CliCommand::Clipboard(args) = &command {
        if let Err(error) = crate::writing::clipboard_transaction::cli::run(args) {
            eprintln!("{}", format_cli_error(error, args.wants_json()));
            std::process::exit(1);
        }
        return Ok(true);
    }
    if let CliCommand::Context(args) = &command {
        if let Err(error) = tauri::async_runtime::block_on(crate::context_capture::cli::run(args)) {
            eprintln!("{}", format_cli_error(error, args.wants_json()));
            std::process::exit(1);
        }
        return Ok(true);
    }
    // No app, licence, microphone or queue: the return itself, on this machine.
    if let CliCommand::ReturnProbe(args) = &command {
        if let Err(error) = return_probe::run(args) {
            eprintln!("{}", format_cli_error(&error, true));
            std::process::exit(1);
        }
        return Ok(true);
    }
    if let CliCommand::TranscribeGemini(args) = &command {
        if let Err(error) = tauri::async_runtime::block_on(gemini_probe::run(args)) {
            emit_cli_error(&*error, args.json);
            std::process::exit(1);
        }
        return Ok(true);
    }
    if let CliCommand::Vad(args) = &command {
        if let Err(error) = crate::audio::vad_cli::run(args) {
            eprintln!("{}", format_cli_error(error, args.wants_json()));
            std::process::exit(1);
        }
        return Ok(true);
    }
    // Fixtures run before Tauri setup, secure-store reads, license checks or HTTP.
    if let CliCommand::Hotkey(args) = &command {
        if let Err(error) = crate::trigger::cli::run(args) {
            emit_cli_error(&*error, args.wants_json());
            std::process::exit(1);
        }
        return Ok(true);
    }
    if let CliCommand::TranscribeMuse(args) = &command {
        // Tungstenite can trace raw upgrade requests and audio frames. This
        // standalone invocation exits before desktop setup and needs no logging.
        log::set_max_level(log::LevelFilter::Off);
        if let Err(error) = tauri::async_runtime::block_on(run_transcribe_muse(args)) {
            if args.json {
                eprintln!(
                    "{}",
                    json!({"error": error.to_string(), "code": error.code()})
                );
            } else {
                emit_cli_error(&error, false);
            }
            std::process::exit(1);
        }
        return Ok(true);
    }
    if let CliCommand::PolishEval(args) = &command {
        if args.fixture.is_some() {
            if let Err(error) = crate::ai::polish_eval::run_fixture(args) {
                emit_cli_error(&*error, false);
                std::process::exit(1);
            }
            return Ok(true);
        }
    }
    if matches!(command, CliCommand::Mcp) {
        if let Err(error) = tauri::async_runtime::block_on(crate::mcp::run(context)) {
            eprintln!("MCP server failed: {error}");
            std::process::exit(1);
        }
        return Ok(true);
    }
    if let CliCommand::Tone(args) = &command {
        if let Err(error) = crate::writing::tone::run_cli(&context.config().identifier, args) {
            eprintln!("{}", format_cli_error(error, args.json));
            std::process::exit(1);
        }
        return Ok(true);
    }
    if let CliCommand::Agent(args) = command {
        let json = args.wants_json();
        if let Err(error) = args.run() {
            emit_cli_error(&*error, json);
            std::process::exit(1);
        }
        return Ok(true);
    }
    // The stop probe transcribes only its pinned public clips (see stop_probe).
    let skip_license_check = matches!(
        command,
        CliCommand::Command(_)
            | CliCommand::Polish(_)
            | CliCommand::PolishEval(_)
            | CliCommand::StopProbe(_)
            | CliCommand::LastTake(_)
            | CliCommand::Diagnose(_)
            | CliCommand::Profile(_)
            | CliCommand::RouterPlan(_)
    );
    let wants_json = command.wants_json();
    if let CliCommand::Transcribe(args) = &command {
        // Before app setup, license checks and our own startup expiry sweep.
        crate::recording::file_jobs::refresh_retry(&args.file);
        for file in &args.also_file {
            crate::recording::file_jobs::refresh_retry(file);
        }
    }
    let identifier = context.config().identifier.clone();
    let result = tauri::async_runtime::block_on(async move {
        let local_agent = matches!(
            command,
            CliCommand::LastTake(_)
                | CliCommand::Diagnose(_)
                | CliCommand::Profile(_)
                | CliCommand::RouterPlan(_)
                | CliCommand::Vocabulary(vocabulary::Vocabulary::Add(_))
        );
        let app = build_cli_app_with_remote(context, local_agent).await?;
        let app_handle = app.handle().clone();
        if let CliCommand::Vocabulary(vocabulary::Vocabulary::Add(args)) = &command {
            if let Some(added) = args.forward(&app_handle, &identifier)? {
                crate::agent_loop::vocabulary::AddArgs::print_result(added);
                return Ok(());
            }
        }
        if let CliCommand::Vocabulary(args) = command {
            return args.run(&app_handle);
        }
        // Agent commands bypass startup audio cleanup and provider warmup.
        // Last-take checks consent before licensing or audio I/O.
        if !matches!(
            command,
            CliCommand::LastTake(_)
                | CliCommand::Diagnose(_)
                | CliCommand::Profile(_)
                | CliCommand::RouterPlan(_)
        ) {
            crate::recording::file_jobs::startup(app_handle.path().app_data_dir()?).await;
            warm_ai_key_cache(&app_handle).await?;
        }
        let license_check = if skip_license_check {
            None
        } else {
            crate::license::trial_clock::observe(&app_handle);
            Some(check_license_status(app_handle.clone()).await)
        };

        let outcome: Result<(), Box<dyn Error>> = async {
            if let Some(check) = &license_check {
                cli_transcription_gate(&command, check)?;
            }
            match command {
                CliCommand::Vocabulary(_) | CliCommand::Agent(_) => unreachable!(),
                CliCommand::Profile(args) => crate::profile::cli::run(&app_handle, args).await?,
                CliCommand::LastTake(args) => args.run(&app_handle).await?,
                CliCommand::Diagnose(args) => args.run(&app_handle).await?,
                CliCommand::Action(_) => unreachable!("actions run before desktop initialization"),
                CliCommand::Speak(_) => unreachable!("speech runs before desktop initialization"),
                CliCommand::Hotkey(_) => {
                    unreachable!("headless hotkey route returned before setup")
                }
                CliCommand::Vad(_) => unreachable!("VAD runs before desktop initialization"),
                CliCommand::Dictate(_) => unreachable!("dictate forwards before setup"),
                CliCommand::Mcp => unreachable!("MCP runs before desktop initialization"),
                CliCommand::Clipboard(_) => {
                    unreachable!("clipboard verification runs before setup")
                }
                CliCommand::Context(_) => {
                    unreachable!("context runs before desktop initialization")
                }
                CliCommand::Command(args) => crate::command_mode::cli(&app_handle, args).await?,
                CliCommand::Tone(_) => unreachable!("tone runs before desktop initialization"),
                CliCommand::Polish(args) => crate::ai::polish_cli::run(&app_handle, args).await?,
                CliCommand::PolishEval(args) => {
                    crate::ai::polish_eval::run_live(&app_handle, args).await?
                }
                CliCommand::Status(args) => run_status(&app_handle, args).await?,
                CliCommand::Models(args) => run_models(&app_handle, args).await?,
                CliCommand::RouterPlan(args) => run_router_plan(&app_handle, args).await?,
                CliCommand::Transcribe(args) => run_transcribe(&app_handle, args).await?,
                CliCommand::TranscribeGemini(_) => {
                    unreachable!("Gemini probe runs before desktop initialization")
                }
                CliCommand::TranscribeMuse(_) => {
                    unreachable!("Muse runs before desktop initialization")
                }
                CliCommand::Record(args) => run_record(&app_handle, args).await?,
                CliCommand::StreamBench(args) => run_stream_bench(&app_handle, args).await?,
                CliCommand::StopBench(args) => stop_bench::run(&app_handle, args).await?,
                CliCommand::StopProbe(args) => stop_probe::run(&app_handle, args).await?,
                CliCommand::RemoveCliPath | CliCommand::RestoreCliPath => {
                    unreachable!("PATH maintenance runs before desktop initialization")
                }
                CliCommand::ReturnProbe(_) => {
                    unreachable!("return-probe runs before desktop initialization")
                }
            }
            Ok(())
        }
        .await;

        // #28: unload cached Whisper models (and their Metal buffers) before this process
        // exits — on success OR failure — so the ggml-metal device destructor does not
        // assert on a live residency set and SIGABRT after the output was already produced.
        if let Some(cache) = app_handle.try_state::<AsyncMutex<TranscriberCache>>() {
            cache.lock().await.clear();
        }
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        if let Some(manager) = app_handle.try_state::<ParakeetManager>() {
            manager.shutdown().await;
        }

        outcome
    });

    // Format failures for the human or the agent: --json gets a parseable {"error": ...}
    // object on stderr, everyone else gets a plain "Error: ..." line. Either way exit 1 so
    // scripts and agents can branch on the status code.
    if let Err(e) = result {
        emit_cli_error(&*e, wants_json);
        std::process::exit(1);
    }

    Ok(true)
}

/// Print a CLI error to stderr, honoring the subcommand's --json flag.
fn emit_cli_error(err: &dyn Error, json: bool) {
    eprintln!("{}", format_cli_error(&err.to_string(), json));
}

/// Format a CLI error message: a parseable `{"error": "..."}` object in --json mode (so
/// agents can read the failure), or a plain `Error: ...` line otherwise.
fn format_cli_error(message: &str, json: bool) -> String {
    if json {
        serde_json::to_string(&json!({ "error": message }))
            .unwrap_or_else(|_| format!("{{\"error\":\"{}\"}}", message.replace('"', "'")))
    } else {
        format!("Error: {message}")
    }
}

/// Attach this (GUI-subsystem) process to the parent terminal's console so CLI output is
/// visible on Windows. No-op when there is no parent console (e.g. a double-click launch).
///
/// Only streams the caller left unset are pointed at the console, so any redirection is
/// preserved: `voicetypr ... > out.json`, `... 2> err.txt`, `cmd /c voicetypr ... | findstr`
/// and `echo pw | voicetypr --password-stdin` keep their file/pipe handles. AttachConsole
/// replaces every std handle with the console's, so the inherited ones are read first and
/// restored afterwards. The attach still happens when every stream is redirected, so console
/// Ctrl+C keeps ending the process. MUST run before the first println!/eprintln!.
#[cfg(windows)]
fn attach_parent_console() {
    use std::fs::OpenOptions;
    use std::mem;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{GetFileType, FILE_TYPE_UNKNOWN};
    use windows::Win32::System::Console::{
        AttachConsole, GetStdHandle, SetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE,
        STD_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };

    // An inherited stream is usable when it names a real file, pipe or console; a GUI-subsystem
    // process gets NULL for streams nobody set, and GetFileType rejects NULL and stale handles.
    let inherited = |which: STD_HANDLE| -> Option<HANDLE> {
        // SAFETY: kernel32 FFI on this process's own std handle table.
        let handle = unsafe { GetStdHandle(which) }.ok()?;
        (!handle.is_invalid() && unsafe { GetFileType(handle) } != FILE_TYPE_UNKNOWN)
            .then_some(handle)
    };
    let streams = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE]
        .map(|which| (which, inherited(which)));

    // SAFETY: kernel32 FFI; ATTACH_PARENT_PROCESS is the documented sentinel process id.
    unsafe {
        if AttachConsole(ATTACH_PARENT_PROCESS).is_err() {
            return;
        }
    }

    // Restore what the caller wired up; point only unset write streams at the console screen
    // buffer. AttachConsole already gave an unset stdin the console input. We leak the File
    // (mem::forget) because SetStdHandle does not duplicate the handle and we need it for the
    // process lifetime.
    let needs_console = streams
        .iter()
        .any(|(which, handle)| *which != STD_INPUT_HANDLE && handle.is_none());
    let console = if needs_console {
        OpenOptions::new().write(true).open("CONOUT$").ok()
    } else {
        None
    };
    for (which, handle) in streams {
        let target = match handle {
            Some(handle) => handle,
            None if which == STD_INPUT_HANDLE => continue,
            None => match console.as_ref() {
                Some(file) => HANDLE(file.as_raw_handle()),
                None => continue,
            },
        };
        // SAFETY: an inherited handle or a console handle held for the process lifetime.
        unsafe {
            let _ = SetStdHandle(which, target);
        }
    }
    if let Some(file) = console {
        mem::forget(file);
    }
}

pub(crate) async fn build_cli_app(
    context: tauri::Context<tauri::Wry>,
) -> Result<tauri::App<tauri::Wry>, Box<dyn Error>> {
    build_cli_app_with_remote(context, false).await
}

async fn build_cli_app_with_remote(
    context: tauri::Context<tauri::Wry>,
    read_only_remote: bool,
) -> Result<tauri::App<tauri::Wry>, Box<dyn Error>> {
    #[cfg(not(target_os = "windows"))]
    crate::secure_store::initialize_encryption_key()?;

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_store::Builder::new().build())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_shell::init())
        .build(context)?;

    crate::ai::agent_cli::initialize_private_input(app.path().app_local_data_dir()?);
    crate::recording::file_jobs::initialize_temp_dir(&app.config().identifier);

    #[cfg(target_os = "windows")]
    crate::secure_store::windows_identity::initialize(&app.path().app_data_dir()?)?;

    let models_dir = app.path().app_data_dir()?.join("models");
    std::fs::create_dir_all(&models_dir)?;
    let parakeet_dir = models_dir.join("parakeet");
    std::fs::create_dir_all(&parakeet_dir)?;

    app.manage(AsyncRwLock::new(WhisperManager::new(models_dir.clone())));
    app.manage(ParakeetManager::new(parakeet_dir));
    app.manage(AsyncMutex::new(TranscriberCache::new()));
    app.manage(GpuSidecarClient::new());
    app.manage(AppState::new());
    app.manage(AsyncMutex::new(RemoteServerManager::new()));
    let remote = if read_only_remote {
        crate::commands::remote::remote_store::read(app.handle()).0
    } else {
        load_remote_settings(app.handle())
    };
    app.manage(AsyncMutex::new(remote));

    Ok(app)
}

pub(crate) async fn warm_ai_key_cache(app: &tauri::AppHandle) -> Result<(), Box<dyn Error>> {
    for key_name in ai_provider_key_names() {
        let stored = keyring_get(app.clone(), key_name.clone())?;
        // Debug builds only, like VOICETYPR_API_URL: lets the accuracy harness
        // clean transcripts under its own test identifier without writing a
        // key into that identifier's store. Release builds never read it.
        #[cfg(debug_assertions)]
        let stored = stored.or_else(|| {
            env::var(format!("VOICETYPR_{}", key_name.to_ascii_uppercase()))
                .ok()
                .filter(|key| !key.trim().is_empty())
        });
        if let Some(api_key) = stored {
            // key_name is "ai_api_key_{provider}"; recover the provider id.
            let provider = key_name
                .strip_prefix("ai_api_key_")
                .map(str::to_string)
                .unwrap_or(key_name.clone());
            cache_ai_api_key(app.clone(), CacheApiKeyArgs { provider, api_key }).await?;
        }
    }
    Ok(())
}

fn router_plan_cloud_scope(active_engine: &str, cloud_ids: &[String]) -> Vec<String> {
    crate::cloud_stt::CloudProvider::from_id(active_engine)
        .map(|provider| provider.id().to_owned())
        .filter(|active| cloud_ids.iter().any(|provider| provider == active))
        .into_iter()
        .collect()
}

fn fail_closed_remote_plan(
    spoken: Vec<String>,
    model: String,
) -> crate::recognition::router_v2::MultiLanguagePlan {
    use crate::recognition::router_v2::{MultiLanguagePlan, PlannedEngine};
    if spoken.len() <= 1 {
        return MultiLanguagePlan::SingleEngine { spoken };
    }
    MultiLanguagePlan::PrimaryWithAlternates {
        primary: PlannedEngine::runtime("remote", model),
        alternates: Vec::new(),
        spoken,
    }
}

fn filter_plan_for_bound(
    plan: crate::recognition::router_v2::MultiLanguagePlan,
    bound: crate::recognition::router_v2::ComputeTarget,
    cloud_allowed: bool,
) -> crate::recognition::router_v2::MultiLanguagePlan {
    use crate::recognition::router_v2::{automatic_target_allowed, MultiLanguagePlan};
    match plan {
        MultiLanguagePlan::PrimaryWithAlternates {
            primary,
            alternates,
            spoken,
        } => MultiLanguagePlan::PrimaryWithAlternates {
            primary,
            alternates: alternates
                .into_iter()
                .filter(|target| automatic_target_allowed(bound, target, cloud_allowed))
                .collect(),
            spoken,
        },
        other => other,
    }
}

async fn run_router_plan(app: &tauri::AppHandle, args: OutputArgs) -> Result<(), Box<dyn Error>> {
    use crate::recognition::router::Facts;
    use crate::recognition::router_v2::{
        compute_target, plan_multilingual, plan_multilingual_for_primary, MultiLanguagePlan,
        PlannedEngine,
    };

    let settings = get_settings(app.clone()).await?;
    let downloaded = crate::recognition::downloaded_local_models(app, true, true).await;
    let machine = crate::recognition::current_machine(app).await;
    let cloud_ids = crate::cloud_stt::CloudProvider::ALL
        .iter()
        .filter(|provider| {
            crate::secure_store::secure_has(app, provider.key_name()).unwrap_or(false)
        })
        .map(|provider| provider.id().to_owned())
        .collect::<Vec<_>>();
    let scoped_cloud_ids = router_plan_cloud_scope(&settings.current_model_engine, &cloud_ids);
    let cloud_keys = scoped_cloud_ids
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let cloud_model_entries = scoped_cloud_ids
        .iter()
        .filter_map(|provider_id| {
            crate::cloud_stt::CloudProvider::from_id(provider_id).map(|provider| {
                (
                    provider.id().to_owned(),
                    provider.selected_model(app).id.to_owned(),
                )
            })
        })
        .collect::<Vec<_>>();
    let cloud_model_refs = cloud_model_entries
        .iter()
        .map(|(provider, model)| (provider.as_str(), model.as_str()))
        .collect::<Vec<_>>();
    let spoken = crate::commands::settings::normalize_spoken_languages(
        settings.spoken_languages.clone(),
        &settings.speech_language,
    );
    let spoken_refs = spoken.iter().map(String::as_str).collect::<Vec<_>>();
    let cloud_allowed = !cloud_keys.is_empty();
    let facts = Facts {
        machine,
        language: &settings.speech_language,
        spoken: &spoken_refs,
        downloaded: &downloaded,
        cloud_keys: &cloud_keys,
        cloud_models: &cloud_model_refs,
        cloud_allowed,
    };
    let plan = if settings.current_model_engine == "remote" {
        fail_closed_remote_plan(
            spoken.clone(),
            if settings.current_model.is_empty() {
                "remote".to_owned()
            } else {
                settings.current_model.clone()
            },
        )
    } else if !settings.current_model_engine.is_empty()
        && (!settings.current_model.is_empty()
            || crate::cloud_stt::CloudProvider::from_id(&settings.current_model_engine).is_some())
    {
        let model = if settings.current_model.is_empty() {
            settings.current_model_engine.clone()
        } else {
            settings.current_model.clone()
        };
        let primary = PlannedEngine::runtime(settings.current_model_engine.clone(), model);
        let bound = compute_target(&settings.current_model_engine);
        filter_plan_for_bound(
            plan_multilingual_for_primary(&facts, primary),
            bound,
            cloud_allowed,
        )
    } else {
        plan_multilingual(&facts)
    };

    if args.json {
        let payload = json!({
            "version": env!("CARGO_PKG_VERSION"),
            "read_only": true,
            "facts": {
                "language": settings.speech_language,
                "spoken_languages": spoken,
                "downloaded_models": downloaded,
                "cloud_providers_with_keys": cloud_ids,
                "cloud_allowed": cloud_allowed,
                "auto_router_v2_reroute_enabled": settings.auto_router_v2_reroute_enabled,
            },
            "plan": plan,
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else {
        match &plan {
            MultiLanguagePlan::SingleEngine { .. } => println!("strategy: single_engine"),
            MultiLanguagePlan::SingleMultilingualEngine { choice, .. } => println!(
                "strategy: single_multilingual_engine\nprimary: {} ({}, {:?})",
                choice.model, choice.engine, choice.compute
            ),
            MultiLanguagePlan::PrimaryWithAlternates {
                primary,
                alternates,
                ..
            } => {
                println!("strategy: primary_with_alternates");
                println!(
                    "primary: {} ({}, {:?})",
                    primary.model, primary.engine, primary.compute
                );
                if alternates.is_empty() {
                    println!("alternates: none ready");
                } else {
                    for alternate in alternates {
                        println!(
                            "alternate: {} ({}, {:?})",
                            alternate.model, alternate.engine, alternate.compute
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

async fn run_status(app: &tauri::AppHandle, args: StatusArgs) -> Result<(), Box<dyn Error>> {
    let settings = get_settings(app.clone()).await?;
    let availability = crate::recognition_availability_snapshot(app).await;

    if args.json {
        let payload = json!({
            "version": env!("CARGO_PKG_VERSION"),
            "settings": {
                "current_model": settings.current_model,
                "current_model_engine": settings.current_model_engine,
                "speech_language": settings.speech_language,
                "transcription_task": settings.transcription_task,
                "final_text_language": settings.final_text_language,
            },
            "availability": availability,
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else {
        println!("version:  {}", env!("CARGO_PKG_VERSION"));
        println!(
            "model:    {} ({})",
            settings.current_model, settings.current_model_engine
        );
        println!("language: {}", settings.speech_language);
        println!("engines:  {}", format_availability(&availability));
    }
    Ok(())
}

async fn run_models(app: &tauri::AppHandle, args: OutputArgs) -> Result<(), Box<dyn Error>> {
    let response = get_model_status(app.clone()).await?;

    if args.json {
        println!("{}", serde_json::to_string_pretty(&response)?);
    } else {
        for m in &response.models {
            let state = if m.downloaded {
                "ready"
            } else {
                "not downloaded"
            };
            println!("{:40} {:10} {}", m.display_name, m.engine, state);
        }
    }
    Ok(())
}

async fn run_transcribe(
    app: &tauri::AppHandle,
    args: TranscribeArgs,
) -> Result<(), Box<dyn Error>> {
    let files: Vec<&PathBuf> = std::iter::once(&args.file).chain(&args.also_file).collect();
    if let Some(missing) = files.iter().find(|file| !file.exists()) {
        return Err(format!("Audio file not found: {}", missing.display()).into());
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
                password.clone(),
                args.server_fingerprint.clone(),
                args.server_allow_plaintext,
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

/// Every command that turns audio into text needs this device's license or
/// trial, whether it transcribes here or on another computer (`--server`).
fn cli_transcription_gate(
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

const RECORDING_CANCELLED: &str = "Recording cancelled. Nothing was saved.";
const RECORD_END_OF_SPEECH: EndOfSpeech = EndOfSpeech {
    silence_after: Duration::from_secs(2),
    no_speech_after: Duration::from_secs(30),
};

#[derive(Debug, PartialEq, Eq)]
enum CaptureEnd {
    Silence,
    NoSpeech,
    /// The capture ended on its own: Ctrl+C, a device error or shutdown.
    Ended,
}

/// Wait for the first terminal silence event, or for the capture to end on its
/// own. The channel alone is not enough: a native audio thread can keep its
/// sender alive after the recorder thread has returned.
fn wait_for_capture_end(
    events: &std::sync::mpsc::Receiver<SilenceDetectorEvent>,
    capture_ended: impl Fn() -> bool,
) -> CaptureEnd {
    use std::sync::mpsc::RecvTimeoutError;
    loop {
        match events.recv_timeout(Duration::from_millis(100)) {
            Ok(SilenceDetectorEvent::TimeoutWithSpeech) => return CaptureEnd::Silence,
            Ok(SilenceDetectorEvent::TimeoutNoSpeech) => return CaptureEnd::NoSpeech,
            Ok(_) => {}
            Err(RecvTimeoutError::Timeout) if capture_ended() => return CaptureEnd::Ended,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return CaptureEnd::Ended,
        }
    }
}

pub(crate) fn resolve_cli_model_selection(
    model: Option<&str>,
    engine: Option<&str>,
    settings: &crate::commands::settings::Settings,
) -> Result<(String, Option<String>), String> {
    let selected_model =
        (!settings.current_model.is_empty()).then_some(settings.current_model.as_str());
    let model = model
        .or(selected_model)
        .ok_or_else(|| "No model specified and no model is selected in the app. Pass --model <name> (run `voicetypr models` to list installed models) or choose a default model in Voicetypr settings.".to_string())?;
    // The selected engine belongs to the selected model only; another --model
    // lets the resolver infer its engine from the model name.
    let engine = engine
        .or_else(|| {
            (Some(model) == selected_model && !settings.current_model_engine.is_empty())
                .then_some(settings.current_model_engine.as_str())
        })
        .map(str::to_owned)
        // Pin the inferred provider before replacing its shorthand with an API
        // model id: the engine resolver cannot infer Soniox from stt-async-v6.
        .or_else(|| {
            crate::cloud_stt::CloudProvider::from_id(model)
                .or_else(|| {
                    crate::cloud_stt::CloudProvider::ALL
                        .iter()
                        .copied()
                        .find(|provider| provider.model_by_id(model).is_some())
                })
                .map(|p| p.id().to_string())
        });
    let provider = engine
        .as_deref()
        .map(str::to_ascii_lowercase)
        .as_deref()
        .and_then(crate::cloud_stt::CloudProvider::from_id);
    let model = provider
        .map(|provider| provider.canonical_model_id(model))
        .unwrap_or(model)
        .to_string();
    Ok((model, engine))
}

async fn run_record(app: &tauri::AppHandle, args: RecordArgs) -> Result<(), Box<dyn Error>> {
    if !args.until_silence {
        return Err(
            "`record` currently supports only stop-on-silence. Re-run with --until-silence.".into(),
        );
    }
    let writing = load_cli_writing_context(
        app,
        args.apply_writing,
        args.no_polish,
        &args.pack,
        args.app.clone(),
    )
    .await?;

    let settings = get_settings(app.clone()).await?;
    let recordings_dir = crate::recording::file_jobs::cli_directory(&app.path().app_data_dir()?)?;
    let timestamp = chrono::Utc::now().format("%Y%m%d%H%M%S%3f");
    let uuid_part = uuid::Uuid::new_v4().to_string()[..8].to_string();
    let output_path = recordings_dir.join(format!("cli-recording-{}_{}.wav", timestamp, uuid_part));
    let mut recording_guard = TempRecording {
        path: output_path.clone(),
        delete_on_drop: true,
    };

    // Ctrl+C is a cancel: stop the capture now (no post-roll), keep nothing.
    // Transcription is not interrupted (native engines own their threads); a
    // cancel there is honoured when it returns. The listener lives for the rest
    // of the process because Tokio never restores the default SIGINT handler.
    let capture_interrupt = CaptureInterrupt::default();
    let cancel_requested = Arc::new(std::sync::atomic::AtomicBool::new(false));
    tauri::async_runtime::spawn({
        let (interrupt, requested) = (capture_interrupt.clone(), cancel_requested.clone());
        async move {
            if tokio::signal::ctrl_c().await.is_err() {
                return;
            }
            requested.store(true, Ordering::SeqCst);
            interrupt.interrupt();
            eprintln!("Cancelling… press Ctrl+C again to quit now.");
            // A second Ctrl+C is the escape hatch if the cancel stalls.
            if tokio::signal::ctrl_c().await.is_ok() {
                std::process::exit(130);
            }
        }
    });

    let mut recorder = AudioRecorder::new();
    recorder.set_end_of_speech(Some(RECORD_END_OF_SPEECH));
    let readiness_interrupt = capture_interrupt.clone();
    let readiness = recorder.start_recording(
        output_path
            .to_str()
            .ok_or_else(|| "Invalid recording path".to_string())?,
        settings.selected_microphone.clone(),
        false,
        0,
        capture_interrupt,
        std::sync::Arc::new(|| false),
        None,
        std::time::Instant::now(),
    )?;
    if let Some(RecordingReadiness::Failed(error)) =
        wait_for_readiness(readiness, &readiness_interrupt).await
    {
        let _ = recorder.stop_recording();
        if cancel_requested.load(Ordering::SeqCst) {
            return Err(RECORDING_CANCELLED.into());
        }
        return Err(error.into());
    }
    eprintln!("Recording… stops when you stop speaking, or press Ctrl+C to cancel.");
    let end = recorder
        .take_silence_event_receiver()
        .map_or(CaptureEnd::Ended, |events| {
            wait_for_capture_end(&events, || {
                cancel_requested.load(Ordering::SeqCst) || recorder.capture_thread_finished()
            })
        });
    // Silence is not a user stop, so the capture ends now without post-roll.
    let capture = match end {
        CaptureEnd::Silence | CaptureEnd::NoSpeech => recorder.stop_recording(),
        CaptureEnd::Ended => recorder.wait_for_recording_end(),
    };
    if cancel_requested.load(Ordering::SeqCst) {
        return Err(RECORDING_CANCELLED.into());
    }
    let stop_message = match end {
        CaptureEnd::Silence => capture.map(|_| "Stopped after silence".to_string())?,
        // A quiet speaker may still be on the recording, so it is transcribed, not dropped.
        CaptureEnd::NoSpeech => capture.map(|_| "No speech heard in 30 seconds".to_string())?,
        CaptureEnd::Ended => capture?,
    };
    // Only finalized, usable captures are offered for retry.
    recording_guard.capture_finished()?;

    let transcription = async {
        if let Some(server) = args.server.as_deref() {
            let password = resolve_password(args.password.clone(), args.password_stdin)?;
            let mut payload = transcribe_via_remote(
                app,
                &output_path,
                server,
                password,
                args.server_fingerprint.clone(),
                args.server_allow_plaintext,
                writing.as_ref(),
            )
            .await?;
            payload["stop_reason"] = json!(stop_message);
            Ok::<_, Box<dyn Error>>(payload)
        } else {
            let (model, engine) = resolve_cli_model_selection(
                args.model.as_deref(),
                args.engine.as_deref(),
                &settings,
            )?;
            let cli_options = writing
                .as_ref()
                .map(CliWritingContext::transcription_options)
                .unwrap_or_default();
            let t = transcribe_audio_file_for_cli(
                app.clone(),
                output_path.to_string_lossy().to_string(),
                model.clone(),
                engine.clone(),
                None,
                None,
                None,
                cli_options,
            )
            .await?;
            let mut payload = json!({ "text": t.text, "words": t.words, "metadata": t.metadata, "model": model, "engine": engine, "stop_reason": stop_message });
            add_cli_writing_payload_fields(
                &mut payload,
                writing.as_ref(),
                writing
                    .as_ref()
                    .is_some_and(|context| context.apply_writing),
            );
            Ok(payload)
        }
    };
    let transcribed = transcription.await;
    if cancel_requested.load(Ordering::SeqCst) {
        recording_guard.delete_on_drop = true;
        return Err(RECORDING_CANCELLED.into());
    }
    let payload = transcribed?;

    if args.json {
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else {
        print_transcript(&payload);
    }
    recording_guard.delete_on_drop = true;
    Ok(())
}

#[derive(Default)]
struct StreamBenchState {
    first_partial_ms: Option<u128>,
    first_confirmed_ms: Option<u128>,
    partials: u64,
    confirmed_partials: u64,
}

fn resolve_stream_bench_engine(
    model: &str,
    requested_engine: &str,
) -> Result<ParakeetStreamEngine, String> {
    match requested_engine {
        "auto" => match model {
            "parakeet-unified-640ms" => Ok(ParakeetStreamEngine::UnifiedEnglish),
            "nemotron-multilingual-1120ms" => Ok(ParakeetStreamEngine::NemotronMultilingual),
            _ => Ok(ParakeetStreamEngine::DecodeAhead),
        },
        "sliding_window" => Ok(ParakeetStreamEngine::SlidingWindow),
        "eou" => Ok(ParakeetStreamEngine::Eou),
        "decode_ahead" => Ok(ParakeetStreamEngine::DecodeAhead),
        "unified_english" => Ok(ParakeetStreamEngine::UnifiedEnglish),
        "nemotron_multilingual" => Ok(ParakeetStreamEngine::NemotronMultilingual),
        other => Err(format!("Unsupported stream engine: {other}")),
    }
}

async fn run_stream_bench(
    app: &tauri::AppHandle,
    args: StreamBenchArgs,
) -> Result<(), Box<dyn Error>> {
    if !args.file.exists() {
        return Err(format!("Audio file not found: {}", args.file.display()).into());
    }

    let settings = get_settings(app.clone()).await?;
    let model = args
        .model
        .clone()
        .or_else(|| (!settings.current_model.is_empty()).then_some(settings.current_model.clone()))
        .ok_or_else(|| "No model specified and no model is selected in the app.".to_string())?;

    let mut reader = hound::WavReader::open(&args.file)?;
    let spec = reader.spec();
    if spec.sample_format != hound::SampleFormat::Int || spec.bits_per_sample != 16 {
        return Err("stream-bench currently accepts only 16-bit PCM WAV input".into());
    }
    if spec.sample_rate == 0 || spec.channels == 0 {
        return Err("Invalid WAV sample rate or channel count".into());
    }
    let samples = reader.samples::<i16>().collect::<Result<Vec<_>, _>>()?;
    let total_frames = samples.len() / usize::from(spec.channels);
    let duration_ms = ((total_frames as f64 / f64::from(spec.sample_rate)) * 1000.0).round() as u64;

    let engine = resolve_stream_bench_engine(&model, &args.engine)?;
    if matches!(engine, ParakeetStreamEngine::Eou) && !matches!(args.chunk_ms, 160 | 320 | 1280) {
        return Err("--chunk-ms must be 160, 320, or 1280 for --engine eou".into());
    }

    let config = if args.preview_geometry {
        ParakeetStreamConfig::preview_geometry()
    } else if args.tuned_hypothesis_500ms {
        ParakeetStreamConfig::tuned_hypothesis_500ms()
    } else {
        ParakeetStreamConfig::streaming()
    };

    if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        return Err("Parakeet CLI streaming is unavailable on Windows.".into());
    }

    let parakeet_manager = app.state::<ParakeetManager>();
    parakeet_manager
        .load_model(app, &model)
        .await
        .map_err(|error| format!("Failed to load Parakeet model: {}", error))?;
    if matches!(engine, ParakeetStreamEngine::Eou) {
        let status = parakeet_manager
            .eou_model_status(app, args.chunk_ms)
            .await
            .map_err(|error| format!("Failed to check EOU model status: {}", error))?;
        if !status.downloaded {
            parakeet_manager
                .download_eou_model(app, args.chunk_ms, |_downloaded, _total, _phase| {})
                .await
                .map_err(|error| format!("Failed to download EOU model: {}", error))?;
        }
    }

    let started = Instant::now();
    let state = Arc::new(Mutex::new(StreamBenchState::default()));
    let callback_state = state.clone();
    let callback_started = started;
    let handle = parakeet_manager
        .open_stream(
            crate::parakeet::manager::ParakeetStreamRequest {
                app: app.clone(),
                model_name: &model,
                language: None,
                sample_rate: spec.sample_rate,
                channels: spec.channels,
                engine,
                chunk_ms: matches!(engine, ParakeetStreamEngine::Eou).then_some(args.chunk_ms),
                config: (!matches!(engine, ParakeetStreamEngine::Eou)).then_some(config.clone()),
            },
            move |partial| {
                if let Ok(mut state) = callback_state.lock() {
                    state.partials += 1;
                    let elapsed = callback_started.elapsed().as_millis();
                    if state.first_partial_ms.is_none() {
                        state.first_partial_ms = Some(elapsed);
                    }
                    if partial.is_confirmed {
                        state.confirmed_partials += 1;
                        if state.first_confirmed_ms.is_none() {
                            state.first_confirmed_ms = Some(elapsed);
                        }
                    }
                }
            },
        )
        .await
        .map_err(|error| format!("Failed to open Parakeet stream: {}", error))?;

    let chunk_frames = (spec.sample_rate / 10).max(1) as usize;
    let chunk_samples = chunk_frames * usize::from(spec.channels);
    let sent_samples = AtomicU64::new(0);
    for chunk in samples.chunks(chunk_samples) {
        handle
            .send_chunk(chunk)
            .map_err(|error| format!("Failed to send stream audio chunk: {}", error))?;
        let frames = chunk.len() / usize::from(spec.channels);
        sent_samples.fetch_add(chunk.len() as u64, Ordering::Relaxed);
        tokio::time::sleep(Duration::from_secs_f64(
            frames as f64 / f64::from(spec.sample_rate),
        ))
        .await;
    }

    let final_text = handle
        .finalize()
        .await
        .map_err(|error| format!("Failed to finalize Parakeet stream: {}", error))?;
    let final_ms = started.elapsed().as_millis();
    let state = state.lock().map_err(|_| "stream bench state poisoned")?;
    if state.partials == 0 && final_text.trim().is_empty() {
        return Err("stream-bench produced no partials and an empty final transcript".into());
    }

    let payload = json!({
        "model": model,
        "file": args.file,
        "engine": args.engine,
        "chunk_ms": if matches!(engine, ParakeetStreamEngine::Eou) { Some(args.chunk_ms) } else { None },
        "config": if args.preview_geometry { "preview_geometry" } else if args.tuned_hypothesis_500ms { "tuned_hypothesis_500ms" } else { "streaming" },
        "sample_rate": spec.sample_rate,
        "channels": spec.channels,
        "duration_ms": duration_ms,
        "sent_samples": sent_samples.load(Ordering::Relaxed),
        "partials": state.partials,
        "confirmed_partials": state.confirmed_partials,
        "first_partial_ms": state.first_partial_ms,
        "first_confirmed_ms": state.first_confirmed_ms,
        "final_ms": final_ms,
        "final": final_text,
    });
    println!("{}", serde_json::to_string_pretty(&payload)?);
    Ok(())
}

struct TempRecording {
    path: PathBuf,
    /// Delete unfinished captures and successful transcriptions. A finalized
    /// recording survives transcription errors for an advertised, bounded retry.
    delete_on_drop: bool,
}

impl TempRecording {
    fn capture_finished(&mut self) -> Result<(), &'static str> {
        // Another process's explicit reset may unlink an open capture on Unix.
        if !self.path.is_file() {
            return Err("Recording was removed before transcription");
        }
        self.delete_on_drop = false;
        Ok(())
    }
}

impl Drop for TempRecording {
    fn drop(&mut self) {
        if self.delete_on_drop {
            if let Err(error) = std::fs::remove_file(&self.path) {
                if error.kind() != std::io::ErrorKind::NotFound {
                    log::warn!("Failed to remove CLI temporary recording");
                }
            }
        } else if std::fs::metadata(&self.path).is_ok() {
            // Error path: keep the capture so the user can retry transcription
            // instead of losing a long recording to a transient failure.
            eprintln!(
                "Recording preserved for retry for up to 24 hours (or until app reset): {}",
                self.path.display()
            );
        }
    }
}

fn print_transcript(payload: &serde_json::Value) {
    if let Some(warnings) = payload
        .get("warnings")
        .or_else(|| payload.pointer("/metadata/warnings"))
        .and_then(|v| v.as_array())
    {
        for warning in warnings {
            if let Some(code) = warning["code"].as_str() {
                eprintln!(
                    "Warning [{code}] {}",
                    warning["message"].as_str().unwrap_or_default()
                );
            }
        }
    }
    println!("{}", payload["text"].as_str().unwrap_or_default());
}

async fn transcribe_via_remote(
    app: &tauri::AppHandle,
    file: &Path,
    server: &str,
    password: Option<String>,
    fingerprint: Option<String>,
    plaintext_allowed: bool,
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
    let request = TranscriptionRequest::new(audio_data, TranscriptionSource::Upload)
        .with_language_and_task(
            Some(settings.speech_language.clone()),
            Some(transcription_task.clone()),
        );
    let timeout_ms = client::timeout_ms_for_wav_file(
        normalized_file.path().to_string_lossy().as_ref(),
        TranscriptionSource::Upload,
    );
    let connection = RemoteServerConnection::new(host, port, password)
        .with_trust(fingerprint, plaintext_allowed);
    let response = client::transcribe_audio(&connection, request, timeout_ms).await?;

    let job = TranscriptionJob::from_legacy_settings(
        ContractSource::RemoteServer,
        "remote",
        response.model.clone(),
        Some(settings.speech_language.clone()),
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

    let mut payload = json!({
        "text": writing.final_text,
        "output_language": writing.output_language,
        "mode": writing.mode,
        "applied_operations": writing.applied_operations,
        "warnings": writing.warnings,
        "model": response.model,
        "duration_ms": response.duration_ms,
    });
    add_cli_writing_payload_fields(&mut payload, cli_writing, true);
    Ok(payload)
}

fn resolve_password(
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

fn parse_server(value: &str) -> Result<(String, u16), Box<dyn Error>> {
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

fn format_availability(snap: &crate::RecognitionAvailabilitySnapshot) -> String {
    let parts: Vec<&str> = [
        snap.whisper_available.then_some("whisper"),
        snap.parakeet_available.then_some("parakeet"),
        (snap.cloud_selected && snap.cloud_ready).then_some("cloud"),
        snap.remote_available.then_some("remote"),
    ]
    .into_iter()
    .flatten()
    .collect();
    if parts.is_empty() {
        "none".to_string()
    } else {
        parts.join(", ")
    }
}

#[cfg(test)]
pub(crate) fn parse_speak_for_test(argv: &[&str]) -> Option<crate::speech_out::SpeakArgs> {
    match Cli::try_parse_from(argv).ok()?.command? {
        CliCommand::Speak(args) => Some(args),
        _ => None,
    }
}

#[cfg(test)]
pub(crate) fn parse_profile_args_for_test(
    argv: &[&str],
) -> Result<crate::profile::cli::ProfileArgs, clap::Error> {
    use clap::Parser;

    let cli = Cli::try_parse_from(argv)?;
    match cli.command {
        Some(CliCommand::Profile(args)) => Ok(args),
        other => panic!("expected profile command, got {:?}", other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
                editing_commands: settings.editing_commands,
                spoken_punctuation: settings.spoken_punctuation,
            },
            &crate::writing::protected_terms(
                settings,
                transcription.transcript_language.as_deref(),
            ),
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
            ("nova-2", Some("deepgram")),
            ("openai", None),
        ] {
            assert_eq!(
                resolve_cli_model_selection(Some(model), engine, &settings)
                    .unwrap()
                    .0,
                model
            );
        }
    }

    #[test]
    fn a_cloud_model_id_selects_its_provider_without_an_engine_flag() {
        let settings = crate::commands::settings::Settings {
            current_model: "deepgram".to_string(),
            current_model_engine: "deepgram".to_string(),
            ..Default::default()
        };
        for (model, engine) in [
            ("nova-2", "deepgram"),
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
        let source = include_str!("cli.rs");
        let entry = source.split("let measurement =").nth(1).unwrap();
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
            "ws://127.0.0.1:12345/private",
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
            Some("ws://127.0.0.1:12345/private")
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
        let cli =
            Cli::try_parse_from(["voicetypr", "record", "--until-silence", "--json"]).unwrap();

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
}
