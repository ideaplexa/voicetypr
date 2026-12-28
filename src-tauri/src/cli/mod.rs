mod entry;
mod gemini_probe;
mod inspection;
#[cfg(test)]
mod inspection_tests;
mod providers;
mod record;
mod return_probe;
mod settings;
mod status;
mod stop_bench;
mod stop_probe;
mod transcribe;
#[cfg(test)]
mod transcribe_tests;
mod vocabulary;
mod writing;

#[cfg(test)]
mod tests;

#[cfg(debug_assertions)]
use std::env;
use std::error::Error;
use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};
use serde_json::json;
use tauri::async_runtime::{Mutex as AsyncMutex, RwLock as AsyncRwLock};
use tauri::Manager;

use crate::commands::ai::{ai_provider_key_names, cache_ai_api_key, CacheApiKeyArgs};
use crate::commands::keyring::keyring_get;
use crate::commands::remote::load_remote_settings;
use crate::parakeet::ParakeetManager;
use crate::remote::lifecycle::RemoteServerManager;
use crate::state::AppState;
use crate::whisper::cache::TranscriberCache;
use crate::whisper::gpu_sidecar::GpuSidecarClient;
use crate::whisper::manager::WhisperManager;

pub use entry::maybe_run_from_env_with_context;
pub(crate) use record::resolve_cli_model_selection;
pub(crate) use transcribe::cli_license_decision;
pub(crate) use writing::parse_cli_dictionary_pack_id;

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
    /// Show speech and Polish providers and local readiness without network probes.
    Providers(OutputArgs),
    /// Show privacy-safe settings. Custom model names are omitted.
    Settings(OutputArgs),
    /// Inspect the multilingual Auto-Router v2 plan without transcribing.
    RouterPlan(OutputArgs),
    /// Transcribe an audio file locally, or via a remote Voicetypr server with --server.
    Transcribe(TranscribeArgs),
    /// Evaluate Gemini file transcription using GEMINI_API_KEY.
    #[command(hide = true, alias = "gemini-probe")]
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
            CliCommand::Providers(a) | CliCommand::Settings(a) | CliCommand::Models(a) => a.json,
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
    /// HTTPS endpoint override. Use only a trusted https URL.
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

#[derive(Args, Debug, Clone)]
struct StatusArgs {
    /// Emit JSON instead of human-readable text.
    #[arg(long)]
    json: bool,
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
    /// Remote delivery: return-text (default) or paste-at-cursor on the host.
    #[arg(long, value_enum, default_value = "return-text")]
    deliver: transcribe::DeliverArg,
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
            | "providers"
            | "settings"
            | "models"
            | "router-plan"
            | "transcribe"
            | "transcribe-gemini"
            | "gemini-probe"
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

fn print_transcript(payload: &serde_json::Value) {
    if payload["delivered"] == false {
        eprintln!("The other computer did not paste the text. It is printed here instead.");
    }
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
