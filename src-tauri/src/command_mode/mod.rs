//! Only a dedicated hotkey can attach a command to a recording.
mod run;
pub(crate) mod selection;
use crate::{
    ai::{self, polish::PolishRuntime},
    recording::{queue, secure_input::StartPermit},
};
pub(crate) use run::{cli, finish, Args};
use std::sync::Arc;
use tauri::{AppHandle, Runtime};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Busy,
    Provider,
    SecureOrUnsupported,
    Unknown,
    TooLong,
    Timeout,
    SelectionChanged,
    FocusChanged,
    NoAudio,
    Failed,
}

pub(crate) fn note<R: Runtime>(app: &AppHandle<R>, reason: Reason) {
    crate::outcome::present_now(
        app,
        crate::outcome::Outcome::Note(crate::recording::island::Note::CommandMode { reason }),
    );
}

pub(crate) struct Command {
    selection: selection::Selection,
    runtime: PolishRuntime,
    cancel: tokio_util::sync::CancellationToken,
}
pub(crate) fn target(generation: u64) -> Option<&'static str> {
    queue::with_record(generation, |r| {
        r.command.as_ref().map(|c| c.selection.content.label())
    })
    .flatten()
}

async fn provider<R: Runtime>(app: &AppHandle<R>) -> Result<PolishRuntime, Reason> {
    let (provider, model) = ai::settings_selection::selected_ai_provider_and_model(app)
        .map_err(|_| Reason::Provider)?;
    if !ai::catalog::is_native_provider(&provider)
        && !matches!(
            ai::catalog::runtime_kind(&provider),
            Some("openai_compatible" | "agent_cli")
        )
    {
        return Err(Reason::Provider);
    }
    if ai::catalog::runtime_kind(&provider) == Some("agent_cli")
        && !matches!(
            ai::agent_cli::probe(&provider, false).await.state,
            ai::agent_cli::AgentCliProbeState::Ready
        )
    {
        return Err(Reason::Provider);
    }
    let runtime = crate::commands::ai::prepare_polish_runtime(app, &provider, &model)
        .map_err(|_| Reason::Provider)?;
    if runtime.provider != provider {
        return Err(Reason::Provider);
    }
    Ok(runtime)
}

pub(crate) async fn prepare<R: Runtime>(
    app: &AppHandle<R>,
    permit: StartPermit,
) -> Result<Arc<Command>, Reason> {
    if permit.secure() || keytrigger::backend::secure_input_enabled() || !permit.is_current(app) {
        return Err(Reason::SecureOrUnsupported);
    }
    // Pin the target field and selection immediately at hotkey admission before
    // any asynchronous provider preparation (e.g. agent CLI probes).
    let selection = selection::Selection::capture(permit).await?;
    let runtime = provider(app).await?;
    let command = Arc::new(Command {
        selection,
        runtime,
        cancel: Default::default(),
    });
    // Reject if focus, selection, keystrokes, or Secure Input changed while
    // preparing the provider.
    let verify_app = app.clone();
    let verify_cmd = command.clone();
    tokio::task::spawn_blocking(move || verify_cmd.selection.check(&verify_app))
        .await
        .map_err(|_| Reason::Unknown)??;
    Ok(command)
}
pub(crate) fn discard(record: &mut queue::Record) {
    if let Some(command) = record.command.take() {
        command.cancel.cancel();
    }
}

/// Only ordinary dictation may interpret a transcript as offline keystrokes.
pub(crate) fn dictation_only<T>(command: bool, classify: impl FnOnce() -> T) -> Option<T> {
    (!command).then(classify)
}

#[test]
fn command_instructions_never_reach_offline_keys() {
    for instruction in ["send", "delete that"] {
        assert_eq!(
            dictation_only(true, || panic!("offline dispatch for {instruction}")),
            None::<()>
        );
        assert_eq!(dictation_only(false, || instruction), Some(instruction));
    }
}
