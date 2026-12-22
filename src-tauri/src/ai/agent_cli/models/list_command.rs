//! Bounded non-completion model-list subprocess execution.

use super::{MODEL_LIST_MAX_OUTPUT, MODEL_LIST_TIMEOUT};
use crate::ai::agent_cli::output::{extract_json_payload, fx_error_code, output_has_auth_required};
use crate::ai::agent_cli::process::{
    apply_no_window, map_spawn_error, run_isolated_command, ProcessFailure,
};
use crate::ai::agent_cli::resolved_path;
use crate::ai::error::{AiProviderError, MappedAiProviderError};
use serde_json::Value;
use std::path::Path;
use tokio::process::Command;

#[cfg(all(test, unix))]
pub(in crate::ai::agent_cli) async fn run_model_list_command(
    binary_path: &Path,
    argv: &[&str],
    env: &[(&str, &str)],
    error_payload_is_machine_json: bool,
) -> Result<Vec<u8>, MappedAiProviderError> {
    run_model_list_command_with_auth_hint(
        binary_path,
        argv,
        env,
        error_payload_is_machine_json,
        None,
    )
    .await
}

pub(in crate::ai::agent_cli) async fn run_model_list_command_with_auth_hint(
    binary_path: &Path,
    argv: &[&str],
    env: &[(&str, &str)],
    error_payload_is_machine_json: bool,
    auth_hint: Option<&'static str>,
) -> Result<Vec<u8>, MappedAiProviderError> {
    let mut command = Command::new(binary_path);
    command.args(argv);
    command.envs(env.iter().copied());
    command.env("PATH", resolved_path(false).await);
    command.env("ZSH_TMUX_AUTOSTART", "false");
    apply_no_window(&mut command);
    let capture = run_isolated_command(command, None, MODEL_LIST_TIMEOUT, MODEL_LIST_MAX_OUTPUT)
        .await
        .map_err(|failure| {
            MappedAiProviderError::new(match failure {
                ProcessFailure::Spawn(error) => map_spawn_error(&error),
                ProcessFailure::Timeout => AiProviderError::Timeout,
                ProcessFailure::Io(_) => AiProviderError::Internal,
            })
        })?;
    // Truncated model-list output would only yield broken JSON parsers.
    let stdout = capture.complete_stdout()?;
    if !capture.status.success() {
        let machine_error = error_payload_is_machine_json && {
            let text = String::from_utf8_lossy(stdout);
            let payload = extract_json_payload(&text).unwrap_or(text.trim());
            serde_json::from_str::<Value>(payload)
                .ok()
                .is_some_and(|value| {
                    fx_error_code(&value).is_some()
                        || value
                            .get("code")
                            .and_then(Value::as_str)
                            .is_some_and(|code| !code.trim().is_empty())
                })
        };
        if !machine_error {
            if let Some(login_command) = auth_hint {
                let stderr = String::from_utf8_lossy(&capture.stderr);
                let stdout_text = String::from_utf8_lossy(stdout);
                if output_has_auth_required(&stderr) || output_has_auth_required(&stdout_text) {
                    return Err(MappedAiProviderError::new(
                        AiProviderError::CliAuthRequired(login_command),
                    ));
                }
            }
            return Err(MappedAiProviderError::new(AiProviderError::AgentCli(
                "The CLI could not list models.".to_string(),
            )));
        }
    }
    if !stdout.is_empty() {
        Ok(stdout.to_vec())
    } else if !capture.stderr.is_empty() {
        Ok(capture.stderr.clone())
    } else {
        Err(MappedAiProviderError::new(AiProviderError::BadResponse))
    }
}
