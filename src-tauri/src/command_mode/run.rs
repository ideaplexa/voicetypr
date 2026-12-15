use super::*;
use crate::{recording::take::TakeId, AppState, RecordingState};
use tauri::Manager;

#[derive(clap::Args)]
pub(crate) struct Args {
    #[arg(long)]
    instruction: String,
    #[arg(long)]
    selection_file: Option<std::path::PathBuf>,
    #[arg(long)]
    pub(crate) json: bool,
}
impl std::fmt::Debug for Args {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Command { redacted }")
    }
}
pub(crate) async fn cli(app: &AppHandle, args: Args) -> Result<(), Box<dyn std::error::Error>> {
    let runtime = provider(app)
        .await
        .map_err(|_| "Configure your own AI provider first")?;
    let selection = args
        .selection_file
        .map(|path| std::fs::read_to_string(path).map_err(|_| "Cannot read selection file"))
        .transpose()?;
    let output = runtime
        .executor
        .command(
            &runtime,
            &args.instruction,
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
        if crate::commands::text::replace_selection(&app, generation, output, &check) {
            Ok(())
        } else {
            Err(failure.get())
        }
    })
    .await
    .map_err(|_| Reason::Failed)?
}
