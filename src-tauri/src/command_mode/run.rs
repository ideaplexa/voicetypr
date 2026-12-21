use super::*;
use crate::{recording::take::TakeId, AppState, RecordingState};
use std::io::Read;
use tauri::Manager;

/// Run Command Mode from stdin so private instructions and selections never
/// appear in process arguments (`argv`) or shell history.
///
/// Stdin accepts either a JSON object `{"instruction": "...", "selection": "..."}`
/// (with `selection` optional) or plain-text instruction text (generate mode).
#[derive(clap::Args)]
pub(crate) struct Args {
    #[arg(long)]
    pub(crate) json: bool,
}
impl std::fmt::Debug for Args {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Command { redacted }")
    }
}

#[derive(serde::Deserialize)]
struct StdinPayload {
    instruction: String,
    #[serde(default)]
    selection: Option<String>,
}

fn parse_stdin_input(raw: &str) -> Result<(String, Option<String>), &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Provide an instruction via stdin (plain text or JSON)");
    }
    if trimmed.starts_with('{') {
        let payload: StdinPayload =
            serde_json::from_str(trimmed).map_err(|_| "Invalid JSON command input on stdin")?;
        let instruction = payload.instruction.trim().to_string();
        if instruction.is_empty() {
            return Err("Command instruction cannot be empty");
        }
        return Ok((instruction, payload.selection));
    }
    Ok((trimmed.to_string(), None))
}

pub(crate) async fn cli(app: &AppHandle, args: Args) -> Result<(), Box<dyn std::error::Error>> {
    let runtime = provider(app)
        .await
        .map_err(|_| "Configure your own AI provider first")?;
    let mut raw = String::new();
    std::io::stdin()
        .take(64 * 1024)
        .read_to_string(&mut raw)
        .map_err(|_| "Cannot read command input from stdin")?;
    let (instruction, selection) = parse_stdin_input(&raw)?;
    let output = runtime
        .executor
        .command(
            &runtime,
            &instruction,
            selection.as_deref(),
            Default::default(),
        )
        .await
        .map_err(|_| "Command failed")?;
    if args.json {
        println!("{}", serde_json::json!({"output":output}));
    } else {
        println!("{output}");
    }
    Ok(())
}

pub(crate) async fn finish(app: &AppHandle, generation: u64, instruction: Option<&str>) -> bool {
    let result = execute(app, generation, instruction).await;
    if !app.state::<AppState>().is_take_cancelled(generation) {
        if let Err(reason) = result {
            note(app, reason);
        }
        crate::state::app_state::update_recording_state_for(
            app,
            Some(TakeId::new(generation)),
            RecordingState::Idle,
            None,
        );
        if result.is_ok()
            && crate::commands::audio::should_hide_pill(app).await
            && queue::owns_pill(generation)
        {
            let _ = crate::commands::window::hide_pill_widget(app.clone()).await;
        }
    }
    result.is_ok()
}

async fn execute(
    app: &AppHandle,
    generation: u64,
    instruction: Option<&str>,
) -> Result<(), Reason> {
    let command = queue::with_record(generation, |r| r.command.clone())
        .flatten()
        .ok_or(Reason::Failed)?;
    let instruction = instruction
        .filter(|s| !crate::commands::audio::is_non_speech_transcript(s))
        .ok_or(Reason::Failed)?;
    let active = || {
        !app.state::<AppState>().is_take_cancelled(generation)
            && !crate::commands::audio::recording_generation_is_stale(generation)
    };
    if !active() || command.cancel.is_cancelled() || !command.selection.safe(app) {
        return Err(Reason::SecureOrUnsupported);
    }
    queue::set_phase(app, generation, queue::Phase::Polishing);
    let output = command
        .runtime
        .executor
        .command(
            &command.runtime,
            instruction,
            command.selection.content.text(),
            command.cancel.clone(),
        )
        .await
        .map_err(|_| Reason::Failed)?;
    if !active() {
        return Err(Reason::Failed);
    }
    let app = app.clone();
    tokio::task::spawn_blocking(move || {
        let failure = std::cell::Cell::new(Reason::Failed);
        let check = || {
            if command.cancel.is_cancelled()
                || app.state::<AppState>().is_take_cancelled(generation)
                || crate::commands::audio::recording_generation_is_stale(generation)
            {
                return false;
            }
            match command.selection.check(&app) {
                Ok(()) => true,
                Err(reason) => {
                    failure.set(reason);
                    false
                }
            }
        };
        if crate::commands::text::replace_selection(
            &app,
            generation,
            output,
            command.selection.content.text(),
            &check,
        ) {
            Ok(())
        } else {
            Err(failure.get())
        }
    })
    .await
    .map_err(|_| Reason::Failed)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_args_never_accept_private_instruction_or_path_in_argv() {
        #[derive(clap::Parser)]
        struct Wrapper {
            #[command(flatten)]
            args: Args,
        }
        let cmd = Wrapper::command();
        let long_names: Vec<_> = cmd
            .get_arguments()
            .filter_map(|arg| arg.get_long())
            .collect();
        assert!(!long_names.contains(&"instruction"));
        assert!(!long_names.contains(&"selection-file"));
    }

    #[test]
    fn stdin_parser_accepts_json_and_plain_text_and_rejects_empty() {
        assert_eq!(
            parse_stdin_input(r#"{"instruction":"rewrite politely","selection":"nope"}"#).unwrap(),
            ("rewrite politely".to_string(), Some("nope".to_string()))
        );
        assert_eq!(
            parse_stdin_input(r#"{"instruction":"draft a thank you"}"#).unwrap(),
            ("draft a thank you".to_string(), None)
        );
        assert_eq!(
            parse_stdin_input("  summarize this  ").unwrap(),
            ("summarize this".to_string(), None)
        );
        assert!(parse_stdin_input("   ").is_err());
        assert!(parse_stdin_input(r#"{"instruction":"  "}"#).is_err());
        assert!(parse_stdin_input("{not json").is_err());
    }
}
