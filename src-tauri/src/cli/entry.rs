use std::env;
use std::error::Error;

use clap::Parser;
use serde_json::json;
use tauri::async_runtime::Mutex as AsyncMutex;
use tauri::Manager;

use crate::commands::license::check_license_status;
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
use crate::parakeet::ParakeetManager;
use crate::whisper::cache::TranscriberCache;

#[cfg(windows)]
use super::attach_parent_console;
use super::record::{run_record, run_stream_bench};
use super::status::{run_models, run_router_plan, run_status};
use super::transcribe::{
    cli_transcription_gate, measure_build_allows_cli, run_transcribe, run_transcribe_muse,
};
use super::{
    build_cli_app_with_remote, emit_cli_error, format_cli_error, gemini_probe, is_cli_entry_arg,
    return_probe, stop_bench, stop_probe, vocabulary, warm_ai_key_cache, Cli, CliCommand,
};

pub fn maybe_run_from_env_with_context(
    context: tauri::Context<tauri::Wry>,
) -> Result<bool, Box<dyn Error>> {
    crate::initialize_tls();
    crate::audio::silero_vad::initialize_logging();
    let first_arg = env::args_os().nth(1).and_then(|arg| arg.into_string().ok());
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
            if matches!(first_arg, "providers" | "settings") {
                eprintln!(
                    "{}",
                    format_cli_error(
                        "Expected only the optional --json flag.",
                        env::args_os().skip(1).any(|a| a == "--json")
                    )
                );
                std::process::exit(2);
            }
            if first_arg == "action" {
                eprintln!(
                    "{}",
                    format_cli_error(
                        "Invalid action arguments. See voicetypr action --help.",
                        env::args_os().skip(1).any(|a| a == "--json")
                    )
                );
                std::process::exit(2);
            }
            if first_arg == "speak" {
                eprintln!(
                    "{}",
                    format_cli_error(
                        "Invalid speech CLI arguments. Run voicetypr speak --help for usage.",
                        env::args_os().skip(1).any(|a| a == "--json")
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
                    | "gemini-probe"
                    | "transcribe-muse"
                    | "tone"
            ) {
                eprintln!(
                    "{}",
                    format_cli_error(
                        "Invalid measurement CLI arguments; use --help",
                        env::args_os().skip(1).any(|a| a == "--json")
                    )
                );
                std::process::exit(2);
            }
            if env::args_os().skip(1).any(|a| a == "--json") {
                eprintln!("{}", format_cli_error(&e.to_string(), true));
                std::process::exit(2);
            }
            e.exit();
        }
    };
    let Some(command) = cli.command else {
        return Ok(false);
    };
    crate::enterprise_policy::init(&context.config().identifier);
    // The two provider probes call their clients directly.
    if matches!(
        command,
        CliCommand::TranscribeMuse(_) | CliCommand::TranscribeGemini(_)
    ) && crate::enterprise_policy::current().blocks_cloud_stt()
    {
        let refusal = crate::enterprise_policy::CLOUD_STT_BLOCKED;
        eprintln!("{}", format_cli_error(refusal, command.wants_json()));
        std::process::exit(1);
    }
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
        if args.offline() {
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
    let inspecting = matches!(command, CliCommand::Providers(_) | CliCommand::Settings(_));
    if inspecting {
        log::set_max_level(log::LevelFilter::Off);
    }
    let read_only = inspecting
        || matches!(
            command,
            CliCommand::LastTake(_)
                | CliCommand::Diagnose(_)
                | CliCommand::Profile(_)
                | CliCommand::RouterPlan(_)
        );
    // The stop probe transcribes only its pinned public clips (see stop_probe).
    let skip_license_check = read_only
        || matches!(
            command,
            CliCommand::Command(_)
                | CliCommand::Polish(_)
                | CliCommand::PolishEval(_)
                | CliCommand::StopProbe(_)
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
        let local_agent = read_only
            || matches!(
                command,
                CliCommand::Vocabulary(vocabulary::Vocabulary::Add(_))
            );
        let app = if inspecting {
            super::inspection::build(context, matches!(command, CliCommand::Providers(_)))?
        } else {
            build_cli_app_with_remote(context, local_agent).await?
        };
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
        if !read_only {
            crate::recording::file_jobs::startup(app_handle.path().app_data_dir()?).await;
            warm_ai_key_cache(&app_handle).await?;
        }
        let measure_cli_allowed =
            measure_build_allows_cli(&command, app.config().identifier.as_str());
        let license_check = if skip_license_check || measure_cli_allowed {
            None
        } else {
            crate::license::trial_clock::observe(&app_handle);
            Some(check_license_status(app_handle.clone()).await)
        };

        let outcome: Result<(), Box<dyn Error>> = async {
            if !measure_cli_allowed {
                if let Some(check) = &license_check {
                    cli_transcription_gate(&command, check)?;
                }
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
                CliCommand::Providers(args) => super::providers::run(&app_handle, args).await?,
                CliCommand::Settings(args) => super::settings::run(&app_handle, args).await?,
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
        if inspecting {
            eprintln!("{}", super::inspection::runtime_error(wants_json));
        } else {
            emit_cli_error(&*e, wants_json);
        }
        std::process::exit(1);
    }

    Ok(true)
}
