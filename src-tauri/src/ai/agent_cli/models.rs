//! Non-completion model discovery, including pi's short-lived RPC exchange.

use super::catalog_refresh::curated_claude_models;
use super::output::{extract_json_payload, map_fx_error_code};
use super::policy::{
    is_opencode_v2, spec_for, AgentCliSpec, CODEX_SPEC, FX_SPEC, OPENCODE_SPEC, OPENCODE_V2_SPEC,
};
use super::process::{
    apply_no_window, drain_bounded, group_kill_is_settled, map_spawn_error, run_isolated_command,
    ProcessFailure, ProcessGroupGuard, MAX_CAPTURE_BYTES,
};
use super::{discover_capabilities_for_polish, model_cache, resolve_binary, resolved_path};
use crate::ai::error::{AiProviderError, MappedAiProviderError};
use crate::ai::providers::{
    PROVIDER_CLAUDE_CODE, PROVIDER_CODEX, PROVIDER_FX, PROVIDER_OMP, PROVIDER_OPENCODE, PROVIDER_PI,
};
use command_group::AsyncCommandGroup;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::Semaphore;

/// A model exposed by an agent CLI.
///
/// Unlike catalog models, agent-CLI entries intentionally carry no token-cost
/// fields: pi and omp use the user's own subscriptions/configuration. The
/// camelCase serde names are part of the Tauri wire contract.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AgentCliModel {
    pub id: String,
    pub name: String,
    pub recommended: bool,
    pub reasoning: bool,
    #[serde(rename = "contextWindow")]
    pub context_window: Option<u64>,
    #[serde(rename = "sourceProvider")]
    pub source_provider: Option<String>,
    #[serde(rename = "cliDefault")]
    pub cli_default: bool,
}

const PI_MODELS_RESPONSE_ID: &str = "voicetypr-models";
pub(super) const PI_STATE_RESPONSE_ID: &str = "voicetypr-state";

fn cli_default_model(label: impl Into<String>, source_provider: Option<String>) -> AgentCliModel {
    AgentCliModel {
        id: String::new(),
        name: label.into(),
        recommended: true,
        reasoning: false,
        context_window: None,
        source_provider,
        cli_default: true,
    }
}

pub(super) fn named_cli_default(
    _provider_name: &str,
    _current_name: Option<&str>,
    source_provider: Option<String>,
) -> AgentCliModel {
    cli_default_model("Default", source_provider)
}

pub(super) fn find_pi_response(stdout: &[u8], response_id: &str) -> Option<Value> {
    let text = String::from_utf8_lossy(stdout);
    for raw_line in text.lines() {
        let Ok(value) = serde_json::from_str::<Value>(raw_line.trim()) else {
            continue;
        };
        if value.get("id").and_then(Value::as_str) == Some(response_id) {
            return Some(value);
        }
    }

    let value = serde_json::from_str::<Value>(text.trim()).ok()?;
    (value.get("id").and_then(Value::as_str) == Some(response_id)).then_some(value)
}

/// Parse the matching pi RPC response.
///
/// pi speaks JSONL. A response with another id is deliberately ignored rather
/// than treated as model data; callers must not accidentally display an
/// unrelated RPC response. Invalid lines are tolerated as stream noise, but a
/// payload with no matching response is a malformed response.
pub(super) fn parse_pi_models(stdout: &[u8]) -> Result<Vec<AgentCliModel>, MappedAiProviderError> {
    let value = find_pi_response(stdout, PI_MODELS_RESPONSE_ID)
        .ok_or_else(|| MappedAiProviderError::new(AiProviderError::BadResponse))?;
    parse_pi_models_response(&value)
}

fn parse_pi_models_response(value: &Value) -> Result<Vec<AgentCliModel>, MappedAiProviderError> {
    let models = value
        .get("data")
        .and_then(|data| data.get("models"))
        .and_then(Value::as_array)
        .ok_or_else(|| MappedAiProviderError::new(AiProviderError::BadResponse))?;
    models
        .iter()
        .map(parse_pi_model)
        .collect::<Result<Vec<_>, _>>()
}

fn parse_pi_model(value: &Value) -> Result<AgentCliModel, MappedAiProviderError> {
    let provider = value
        .get("provider")
        .and_then(Value::as_str)
        .filter(|provider| !provider.is_empty())
        .ok_or_else(|| MappedAiProviderError::new(AiProviderError::BadResponse))?;
    let model_id = value
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| MappedAiProviderError::new(AiProviderError::BadResponse))?;
    let name = value
        .get("name")
        .or_else(|| value.get("label"))
        .and_then(Value::as_str)
        .filter(|name| !name.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| humanize_cli_model_id(model_id));

    Ok(AgentCliModel {
        id: format!("{provider}/{model_id}"),
        name,
        recommended: false,
        reasoning: model_reasoning(value),
        context_window: model_context_window(value),
        source_provider: Some(provider.to_string()),
        cli_default: false,
    })
}

/// Parse `omp models --json` output. Omp's selector is the exact value it
/// accepts for `--model`; it must never be reconstructed from provider/id.
pub(super) fn parse_omp_models(stdout: &[u8]) -> Result<Vec<AgentCliModel>, MappedAiProviderError> {
    let text = String::from_utf8_lossy(stdout);
    let payload = extract_json_payload(&text).unwrap_or(text.trim());
    let value: Value = serde_json::from_str(payload)
        .map_err(|_| MappedAiProviderError::new(AiProviderError::BadResponse))?;
    let models = value
        .get("models")
        .and_then(Value::as_array)
        .ok_or_else(|| MappedAiProviderError::new(AiProviderError::BadResponse))?;
    models
        .iter()
        .map(parse_omp_model)
        .collect::<Result<Vec<_>, _>>()
}

fn parse_omp_model(value: &Value) -> Result<AgentCliModel, MappedAiProviderError> {
    let selector = value
        .get("selector")
        .and_then(Value::as_str)
        .filter(|selector| !selector.is_empty())
        .ok_or_else(|| MappedAiProviderError::new(AiProviderError::BadResponse))?;
    let name = value
        .get("name")
        .or_else(|| value.get("label"))
        .and_then(Value::as_str)
        .filter(|name| !name.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| humanize_cli_model_id(selector));
    let source_provider = value
        .get("provider")
        .and_then(Value::as_str)
        .filter(|provider| !provider.is_empty())
        .map(str::to_string);

    Ok(AgentCliModel {
        id: selector.to_string(),
        name,
        recommended: false,
        reasoning: model_reasoning(value),
        context_window: model_context_window(value),
        source_provider,
        cli_default: false,
    })
}

pub(super) fn strip_reasoning_suffix(selector: &str) -> &str {
    let Some((model, suffix)) = selector.rsplit_once(':') else {
        return selector;
    };
    if matches!(
        suffix,
        "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
    ) {
        model
    } else {
        selector
    }
}

/// Parse `codex debug models`. Only `visibility: "list"` entries are
/// user-selectable; they are ordered by Codex's own `priority`. Unknown or
/// missing per-model fields degrade gracefully; only a payload without a
/// `models` array is malformed.
pub(super) fn parse_codex_models(
    stdout: &[u8],
) -> Result<Vec<AgentCliModel>, MappedAiProviderError> {
    let text = String::from_utf8_lossy(stdout);
    let payload = extract_json_payload(&text).unwrap_or(text.trim());
    let value: Value = serde_json::from_str(payload)
        .map_err(|_| MappedAiProviderError::new(AiProviderError::BadResponse))?;
    let entries = value
        .get("models")
        .and_then(Value::as_array)
        .ok_or_else(|| MappedAiProviderError::new(AiProviderError::BadResponse))?;
    let mut listed: Vec<(i64, AgentCliModel)> = entries
        .iter()
        .filter(|entry| entry.get("visibility").and_then(Value::as_str) == Some("list"))
        .filter_map(|entry| {
            let slug = entry
                .get("slug")
                .and_then(Value::as_str)
                .filter(|slug| !slug.trim().is_empty())?;
            let name = entry
                .get("display_name")
                .and_then(Value::as_str)
                .filter(|name| !name.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| humanize_cli_model_id(slug));
            let reasoning = entry
                .get("supported_reasoning_levels")
                .and_then(Value::as_array)
                .is_some_and(|levels| !levels.is_empty());
            let priority = entry
                .get("priority")
                .and_then(Value::as_i64)
                .unwrap_or(i64::MAX);
            Some((
                priority,
                AgentCliModel {
                    id: slug.to_string(),
                    name,
                    recommended: CODEX_SPEC.default_model == Some(slug),
                    reasoning,
                    context_window: None,
                    source_provider: None,
                    cli_default: false,
                },
            ))
        })
        .collect();
    listed.sort_by_key(|(priority, _)| *priority);
    let mut models = vec![named_cli_default("Codex", None, None)];
    models.extend(listed.into_iter().map(|(_, model)| model));
    Ok(models)
}

fn parse_selector_models(stdout: &[u8]) -> Result<Vec<AgentCliModel>, MappedAiProviderError> {
    let text = String::from_utf8_lossy(stdout);
    let models = text
        .lines()
        .filter_map(|raw_line| {
            let selector = raw_line.trim();
            if selector.is_empty() || selector.chars().any(char::is_whitespace) {
                return None;
            }
            let (provider, model_id) = selector.split_once('/')?;
            if provider.is_empty() || model_id.is_empty() {
                return None;
            }
            Some(AgentCliModel {
                id: selector.to_string(),
                name: humanize_cli_model_id(model_id),
                recommended: false,
                reasoning: false,
                context_window: None,
                source_provider: Some(provider.to_string()),
                cli_default: false,
            })
        })
        .collect::<Vec<_>>();
    if models.is_empty() {
        Err(MappedAiProviderError::new(AiProviderError::BadResponse))
    } else {
        Ok(models)
    }
}

/// Parse `fx models --json`. fx always exposes `ids`; newer versions may add
/// a parallel `models` array with display names and supported efforts. The id
/// is the exact selector `FX_MODEL` accepts for one process.
pub(super) fn parse_fx_models(stdout: &[u8]) -> Result<Vec<AgentCliModel>, MappedAiProviderError> {
    let text = String::from_utf8_lossy(stdout);
    let payload = extract_json_payload(&text).unwrap_or(text.trim());
    let value: Value = serde_json::from_str(payload)
        .map_err(|_| MappedAiProviderError::new(AiProviderError::BadResponse))?;
    if let Some(code) = value
        .get("code")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|code| !code.is_empty())
        .or_else(|| super::output::fx_error_code(&value))
    {
        return Err(map_fx_error_code(code));
    }
    if value.get("kind").and_then(Value::as_str) != Some("models") {
        return Err(MappedAiProviderError::new(AiProviderError::BadResponse));
    }
    let ids = value
        .get("ids")
        .and_then(Value::as_array)
        .ok_or_else(|| MappedAiProviderError::new(AiProviderError::BadResponse))?;
    let details = value.get("models").and_then(Value::as_array);
    let mut result = vec![named_cli_default("fx", None, None)];
    result.extend(ids.iter().filter_map(|id_value| {
        let id = id_value.as_str()?.trim();
        if id.is_empty() {
            return None;
        }
        let detail = details.and_then(|entries| {
            entries
                .iter()
                .find(|entry| entry.get("id").and_then(Value::as_str) == Some(id))
        });
        let short_id = id.rsplit('/').next().unwrap_or(id);
        let name = detail
            .and_then(|entry| entry.get("name"))
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| humanize_cli_model_id(short_id));
        let reasoning = detail
            .and_then(|entry| entry.get("efforts"))
            .and_then(Value::as_array)
            .is_some_and(|efforts| !efforts.is_empty());
        let source_provider = id
            .split_once('/')
            .map(|(provider, _)| provider.to_string())
            .filter(|provider| !provider.is_empty());
        Some(AgentCliModel {
            id: id.to_string(),
            name,
            recommended: false,
            reasoning,
            context_window: None,
            source_provider,
            cli_default: false,
        })
    }));
    if result.len() == 1 && ids.is_empty() {
        return Err(MappedAiProviderError::new(AiProviderError::BadResponse));
    }
    Ok(result)
}

/// OpenCode 1.x prints its merged config object; 2.x lists its config
/// sources in load order, each document under `info`, so the last source
/// that sets `model` wins.
fn parse_configured_model(stdout: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(stdout);
    if let Ok(Value::Array(sources)) = serde_json::from_str::<Value>(text.trim()) {
        return sources
            .iter()
            .rev()
            .find_map(|source| configured_model(source.get("info")?));
    }
    let payload = extract_json_payload(&text).unwrap_or(text.trim());
    configured_model(&serde_json::from_str::<Value>(payload).ok()?)
}

fn configured_model(value: &Value) -> Option<String> {
    value
        .get("model")
        .and_then(Value::as_str)
        .filter(|model| !model.trim().is_empty())
        .map(str::to_string)
}

fn model_reasoning(value: &Value) -> bool {
    value
        .get("reasoning")
        .and_then(Value::as_bool)
        .or_else(|| value.get("thinking").and_then(Value::as_bool))
        .unwrap_or(false)
}

fn model_context_window(value: &Value) -> Option<u64> {
    ["contextWindow", "context_window", "context"]
        .into_iter()
        .find_map(|key| value.get(key).and_then(Value::as_u64))
}

pub(super) fn humanize_cli_model_id(id: &str) -> String {
    let mut result = String::new();
    for (index, word) in id
        .split(['/', '-', '_'])
        .filter(|word| !word.is_empty())
        .enumerate()
    {
        if index > 0 {
            result.push(' ');
        }
        match word.to_ascii_lowercase().as_str() {
            "gpt" => result.push_str("GPT"),
            "glm" => result.push_str("GLM"),
            "ai" => result.push_str("AI"),
            _ => {
                let mut chars = word.chars();
                if let Some(first) = chars.next() {
                    result.extend(first.to_uppercase());
                    result.extend(chars);
                }
            }
        }
    }
    if result.is_empty() {
        id.to_string()
    } else {
        result
    }
}

const MODEL_LIST_TIMEOUT: Duration = Duration::from_secs(5);
// `codex debug models` alone prints ~560 KB (per-model instructions included).
const MODEL_LIST_MAX_OUTPUT: usize = 4 * 1024 * 1024;
pub(super) static MODEL_DISCOVERY_PERMIT: Semaphore = Semaphore::const_new(1);
const PI_MODEL_LIST_ARGV: &[&str] = &[
    "--mode",
    "rpc",
    "--no-tools",
    "--no-session",
    "--no-extensions",
    "--no-skills",
    "--no-prompt-templates",
    "--no-context-files",
];
pub(super) const OMP_MODEL_LIST_ARGV: &[&str] = &["models", "--json", "--no-extensions"];
pub(super) const OMP_DEFAULT_MODEL_ARGV: &[&str] = &["config", "get", "modelRoles", "--json"];
const CODEX_MODEL_LIST_ARGV: &[&str] = &["debug", "models"];
const OPENCODE_MODEL_LIST_ARGV: &[&str] = &["models", "--pure"];
const OPENCODE_CONFIG_ARGV: &[&str] = &["debug", "config", "--pure"];
const OPENCODE_V2_MODEL_LIST_ARGV: &[&str] = &["models", "--standalone"];
const OPENCODE_V2_CONFIG_ARGV: &[&str] = &["debug", "config"];
const FX_MODEL_LIST_ARGV: &[&str] = &["models", "--json"];
const PI_MODEL_LIST_REQUEST: &[u8] = b"{\"id\":\"voicetypr-state\",\"type\":\"get_state\"}\n{\"id\":\"voicetypr-models\",\"type\":\"get_available_models\"}\n";

async fn model_binary(spec: &AgentCliSpec) -> Result<PathBuf, MappedAiProviderError> {
    resolve_binary(spec.binary)
        .await
        .ok_or_else(|| MappedAiProviderError::new(AiProviderError::UnsupportedProvider))
}

/// List models using stable, non-completion CLI commands only. Providers
/// without a stable listing interface expose an honest provider default rather
/// than an invented list.
pub async fn list_models(provider: &str) -> Result<Vec<AgentCliModel>, MappedAiProviderError> {
    // Model discovery can cold-start several large runtimes. The provider
    // chooser requests every ready CLI together, so serialize those launches
    // instead of letting them contend until their individual timeouts expire.
    let _permit = MODEL_DISCOVERY_PERMIT
        .acquire()
        .await
        .map_err(|_| MappedAiProviderError::new(AiProviderError::Internal))?;

    match provider {
        PROVIDER_CLAUDE_CODE => Ok(curated_claude_models()),
        PROVIDER_PI | PROVIDER_OMP => {
            let spec = spec_for(provider).expect("known model-list provider");
            model_cache::list(spec, &model_binary(spec).await?).await
        }
        PROVIDER_CODEX => {
            let payload = run_model_list_command(
                &model_binary(&CODEX_SPEC).await?,
                CODEX_MODEL_LIST_ARGV,
                &[],
                false,
            )
            .await?;
            parse_codex_models(&payload)
        }
        PROVIDER_FX => {
            let payload = run_model_list_command(
                &model_binary(&FX_SPEC).await?,
                FX_MODEL_LIST_ARGV,
                FX_SPEC.static_env,
                true,
            )
            .await?;
            parse_fx_models(&payload)
        }
        PROVIDER_OPENCODE => {
            let binary = model_binary(&OPENCODE_SPEC).await?;
            let (_, help, _) =
                discover_capabilities_for_polish(&binary, &OPENCODE_SPEC, false).await;
            // 2.x listing starts a private server, so it carries the same
            // isolation config that keeps Polish free of plugins.
            let (list_argv, config_argv, env) = if is_opencode_v2(&help) {
                (
                    OPENCODE_V2_MODEL_LIST_ARGV,
                    OPENCODE_V2_CONFIG_ARGV,
                    OPENCODE_V2_SPEC.static_env,
                )
            } else {
                (OPENCODE_MODEL_LIST_ARGV, OPENCODE_CONFIG_ARGV, &[][..])
            };
            let payload = run_model_list_command(&binary, list_argv, env, false).await?;
            let models = parse_selector_models(&payload)?;
            let configured = run_model_list_command(&binary, config_argv, env, false)
                .await
                .ok()
                .and_then(|payload| parse_configured_model(&payload));
            let default_name = configured.as_deref().map(humanize_cli_model_id);
            let mut result = vec![named_cli_default(
                "OpenCode",
                default_name.as_deref(),
                configured
                    .as_deref()
                    .and_then(|model| model.split_once('/'))
                    .map(|(provider, _)| provider.to_string()),
            )];
            result.extend(models);
            Ok(result)
        }
        _ => Err(MappedAiProviderError::new(
            AiProviderError::UnsupportedProvider,
        )),
    }
}
pub(super) async fn run_model_list_command(
    binary_path: &Path,
    argv: &[&str],
    env: &[(&str, &str)],
    error_payload_is_machine_json: bool,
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
                    super::output::fx_error_code(&value).is_some()
                        || value
                            .get("code")
                            .and_then(Value::as_str)
                            .is_some_and(|code| !code.trim().is_empty())
                })
        };
        if !machine_error {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModelListCleanupStatus {
    Complete,
    Failed,
    TimedOut,
}

async fn terminate_model_list_child(
    child: &mut ProcessGroupGuard,
    deadline: tokio::time::Instant,
    stdin: Option<tokio::process::ChildStdin>,
) -> ModelListCleanupStatus {
    let pgid = child.inner().id();
    let kill_result = child.start_kill();
    drop(stdin);
    match tokio::time::timeout_at(deadline, child.wait()).await {
        Ok(Ok(_)) if group_kill_is_settled(&kill_result, pgid) => {
            child.disarm();
            ModelListCleanupStatus::Complete
        }
        Ok(Ok(_)) | Ok(Err(_)) => ModelListCleanupStatus::Failed,
        Err(_) => ModelListCleanupStatus::TimedOut,
    }
}

async fn finish_model_list_task<T>(
    mut task: tokio::task::JoinHandle<T>,
    deadline: tokio::time::Instant,
) -> (ModelListCleanupStatus, Option<T>) {
    match tokio::time::timeout_at(deadline, &mut task).await {
        Ok(Ok(value)) => (ModelListCleanupStatus::Complete, Some(value)),
        Ok(Err(_)) => (ModelListCleanupStatus::Failed, None),
        Err(_) => {
            task.abort();
            let _ = tokio::time::timeout_at(deadline, task).await;
            (ModelListCleanupStatus::TimedOut, None)
        }
    }
}

pub(super) async fn run_pi_model_listing(
    binary_path: &Path,
) -> Result<Vec<u8>, MappedAiProviderError> {
    let deadline = tokio::time::Instant::now() + MODEL_LIST_TIMEOUT;
    let temp_dir = tempfile::TempDir::new()
        .map_err(|_| MappedAiProviderError::new(AiProviderError::Internal))?;
    let mut command = Command::new(binary_path);
    command.args(PI_MODEL_LIST_ARGV);
    command.current_dir(temp_dir.path());
    command.stdin(Stdio::piped());
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    command.env("PATH", resolved_path(false).await);
    command.env("ZSH_TMUX_AUTOSTART", "false");
    command.kill_on_drop(true);
    apply_no_window(&mut command);

    let mut child = ProcessGroupGuard::new(
        command
            .group_spawn()
            .map_err(|error| MappedAiProviderError::new(map_spawn_error(&error)))?,
    );
    let mut stderr = match child.inner().stderr.take() {
        Some(stderr) => stderr,
        None => {
            let cleanup = terminate_model_list_child(&mut child, deadline, None).await;
            return Err(MappedAiProviderError::new(
                if matches!(cleanup, ModelListCleanupStatus::TimedOut) {
                    AiProviderError::Timeout
                } else {
                    AiProviderError::Internal
                },
            ));
        }
    };
    let mut stdout = match child.inner().stdout.take() {
        Some(stdout) => stdout,
        None => {
            let cleanup = terminate_model_list_child(&mut child, deadline, None).await;
            return Err(MappedAiProviderError::new(
                if matches!(cleanup, ModelListCleanupStatus::TimedOut) {
                    AiProviderError::Timeout
                } else {
                    AiProviderError::Internal
                },
            ));
        }
    };
    let stderr_task =
        tokio::spawn(async move { drain_bounded(&mut stderr, MAX_CAPTURE_BYTES).await });
    let mut stdout_task =
        tokio::spawn(async move { read_until_pi_model_response(&mut stdout).await });
    let mut stdin = match child.inner().stdin.take() {
        Some(stdin) => stdin,
        None => {
            let child_cleanup = terminate_model_list_child(&mut child, deadline, None).await;
            let (stdout_cleanup, _) = finish_model_list_task(stdout_task, deadline).await;
            let (stderr_cleanup, _) = finish_model_list_task(stderr_task, deadline).await;
            let timed_out = matches!(child_cleanup, ModelListCleanupStatus::TimedOut)
                || matches!(stdout_cleanup, ModelListCleanupStatus::TimedOut)
                || matches!(stderr_cleanup, ModelListCleanupStatus::TimedOut);
            return Err(MappedAiProviderError::new(if timed_out {
                AiProviderError::Timeout
            } else {
                AiProviderError::Internal
            }));
        }
    };
    let mut stdout_consumed = false;
    let response = tokio::time::timeout_at(deadline, async {
        stdin
            .write_all(PI_MODEL_LIST_REQUEST)
            .await
            .map_err(|_| MappedAiProviderError::new(AiProviderError::Internal))?;
        // Keep stdin open until the matching response arrives. pi's stdin EOF
        // handler otherwise exits before the asynchronous RPC command finishes.
        let joined = (&mut stdout_task).await;
        stdout_consumed = true;
        joined.map_err(|_| MappedAiProviderError::new(AiProviderError::Internal))?
    })
    .await;

    // RPC mode is intentionally persistent until its matching response (or
    // timeout). Terminate it while stdin still holds it open, then close stdin
    // and reap it; it is never retained as a session. Closing stdin first
    // would let pi exit on EOF before the group kill.
    let child_cleanup = terminate_model_list_child(&mut child, deadline, Some(stdin)).await;
    let (stdout_cleanup, _) = if stdout_consumed {
        (ModelListCleanupStatus::Complete, None)
    } else {
        finish_model_list_task(stdout_task, deadline).await
    };
    let (stderr_cleanup, _) = finish_model_list_task(stderr_task, deadline).await;
    let cleanup_timed_out = matches!(child_cleanup, ModelListCleanupStatus::TimedOut)
        || matches!(stdout_cleanup, ModelListCleanupStatus::TimedOut)
        || matches!(stderr_cleanup, ModelListCleanupStatus::TimedOut);
    let cleanup_failed = matches!(child_cleanup, ModelListCleanupStatus::Failed)
        || matches!(stdout_cleanup, ModelListCleanupStatus::Failed)
        || matches!(stderr_cleanup, ModelListCleanupStatus::Failed);

    match response {
        Err(_) => Err(MappedAiProviderError::new(AiProviderError::Timeout)),
        Ok(Err(error)) => {
            if cleanup_timed_out {
                Err(MappedAiProviderError::new(AiProviderError::Timeout))
            } else if cleanup_failed {
                Err(MappedAiProviderError::new(AiProviderError::Internal))
            } else {
                Err(error)
            }
        }
        Ok(Ok(payload)) => {
            if cleanup_timed_out {
                Err(MappedAiProviderError::new(AiProviderError::Timeout))
            } else if cleanup_failed {
                Err(MappedAiProviderError::new(AiProviderError::Internal))
            } else {
                Ok(payload)
            }
        }
    }
}

async fn read_until_pi_model_response(
    stdout: &mut tokio::process::ChildStdout,
) -> Result<Vec<u8>, MappedAiProviderError> {
    use tokio::io::AsyncReadExt as _;

    let mut retained = Vec::new();
    let mut chunk = [0_u8; 8192];
    loop {
        let read = stdout
            .read(&mut chunk)
            .await
            .map_err(|_| MappedAiProviderError::new(AiProviderError::Internal))?;
        if read == 0 {
            return Err(MappedAiProviderError::new(AiProviderError::BadResponse));
        }
        if retained.len().saturating_add(read) > MODEL_LIST_MAX_OUTPUT {
            return Err(MappedAiProviderError::new(AiProviderError::BadResponse));
        }
        retained.extend_from_slice(&chunk[..read]);
        if pi_response_is_present(&retained) {
            return Ok(retained);
        }
    }
}

fn pi_response_is_present(output: &[u8]) -> bool {
    let text = String::from_utf8_lossy(output);
    [PI_STATE_RESPONSE_ID, PI_MODELS_RESPONSE_ID]
        .into_iter()
        .all(|response_id| {
            text.lines().any(|line| {
                serde_json::from_str::<Value>(line.trim())
                    .ok()
                    .and_then(|value| value.get("id").and_then(Value::as_str).map(str::to_string))
                    .as_deref()
                    == Some(response_id)
            })
        })
}

#[cfg(test)]
mod tests;
