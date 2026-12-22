//! Decode provider responses and extract bounded errors from failed commands.

use super::policy::{AgentCliSpec, OutputParser, FX_SPEC};
use super::process::sanitize_cli_error;
use crate::ai::error::{AiProviderError, MappedAiProviderError};
use serde_json::Value;

mod agy;
mod fx;
pub(super) use agy::{
    agy_output_has_auth_required, agy_stderr_requests_auth, agy_stdout_requests_auth,
    map_agy_error_message,
};
pub(super) use fx::map_fx_error_code;

/// Content-free auth-signal detection for subprocess failure output. This is
/// only a classifier: the text itself is never surfaced or persisted.
pub(super) fn output_has_auth_required(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    [
        "authentication",
        "unauthorized",
        "unauthenticated",
        "not authenticated",
        "not authorized",
        "credential",
        "api key",
        "api_key",
        "login",
        "log in",
        "not logged in",
        "please sign in",
        "not signed in",
        "sign-in required",
        "auth required",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}

/// Rewrite a CLI-owned auth failure to the typed, curated sign-in guidance for
/// this spec. The subprocess text is inspected only as a classifier and is
/// never copied into the error.
pub(super) fn with_cli_login_hint(
    mut error: MappedAiProviderError,
    spec: &AgentCliSpec,
    stdout: &[u8],
    stderr: &[u8],
) -> MappedAiProviderError {
    let AiProviderError::AgentCli(message) = &error.error else {
        return error;
    };
    let stream_auth = if spec.output == OutputParser::AgyStreamJson {
        agy_stdout_requests_auth(stdout) || agy_stderr_requests_auth(stderr)
    } else {
        output_has_auth_required(&String::from_utf8_lossy(stdout))
            || output_has_auth_required(&String::from_utf8_lossy(stderr))
    };
    if output_has_auth_required(message) || stream_auth {
        error.error = AiProviderError::CliAuthRequired(spec.login_command);
    }
    error
}

pub(super) fn extract_process_error_mapped(
    output: OutputParser,
    stdout: &[u8],
    stderr: &[u8],
) -> MappedAiProviderError {
    if output == OutputParser::FxJson {
        if let Err(error) = parse_fx_json(stdout) {
            if !matches!(error.error, AiProviderError::BadResponse) {
                return error;
            }
        }
        let stderr_text = String::from_utf8_lossy(stderr).to_ascii_lowercase();
        if output_has_auth_required(&stderr_text) {
            return MappedAiProviderError::new(AiProviderError::CliAuthRequired(
                FX_SPEC.login_command,
            ));
        }
        return MappedAiProviderError::new(AiProviderError::AgentCli(
            "fx could not complete Polish.".to_string(),
        ));
    }
    if output == OutputParser::AgyStreamJson {
        return agy::extract_process_error_mapped(stdout, stderr);
    }
    MappedAiProviderError::new(AiProviderError::AgentCli(extract_process_error(
        output, stdout, stderr,
    )))
}

pub(super) fn extract_process_error(output: OutputParser, stdout: &[u8], stderr: &[u8]) -> String {
    // fx JSON is content-bearing even on failure (`output` may be a partial
    // polish), and its stderr can describe blocked file actions. Only its
    // stable machine error code is safe to surface.
    if output == OutputParser::FxJson {
        return match extract_process_error_mapped(output, stdout, stderr).error {
            AiProviderError::AgentCli(message) => message,
            AiProviderError::CliAuthRequired(command) => {
                format!("Sign in required — run {command}")
            }
            AiProviderError::InvalidModel => {
                "fx selected model is invalid or unavailable. Choose another fx model in Polish settings."
                    .to_string()
            }
            AiProviderError::RateLimited => "fx is rate limited. Try again later.".to_string(),
            _ => "fx could not complete Polish.".to_string(),
        };
    }
    if output == OutputParser::AgyStreamJson {
        return agy::extract_process_error(stdout, stderr);
    }
    if let Ok(stderr_text) = std::str::from_utf8(stderr) {
        if !stderr_text.trim().is_empty() {
            let detail = sanitize_cli_error(stderr_text);
            if !detail.is_empty() {
                return detail;
            }
        }
    }
    match parse_cli_output(output, stdout) {
        Ok(message) => {
            let detail = sanitize_cli_error(&message);
            if !detail.is_empty() {
                return detail;
            }
        }
        Err(error) => {
            if let AiProviderError::AgentCli(message) = error.error {
                let detail = sanitize_cli_error(&message);
                if !detail.is_empty() {
                    return detail;
                }
            }
        }
    }
    let stdout_text = String::from_utf8_lossy(stdout);
    let stdout_text = stdout_text.trim();
    if !stdout_text.is_empty() {
        let detail = sanitize_cli_error(stdout_text);
        if !detail.is_empty() {
            return detail;
        }
    }
    "The CLI could not complete this request.".to_string()
}

/// Select the parser for a CLI's stdout shape.
pub(super) fn parse_cli_output(
    output: OutputParser,
    stdout: &[u8],
) -> Result<String, MappedAiProviderError> {
    match output {
        OutputParser::ClaudeJson => parse_claude_json(stdout),
        OutputParser::CodexJsonl => parse_codex_jsonl(stdout),
        OutputParser::PiJsonl => parse_pi_jsonl(stdout),
        OutputParser::FxJson => parse_fx_json(stdout),
        OutputParser::AgyStreamJson => agy::parse_agy_stream_json(stdout),
        OutputParser::PlainText => parse_plain_text(stdout),
    }
}

pub(super) fn parse_plain_text(stdout: &[u8]) -> Result<String, MappedAiProviderError> {
    let text = String::from_utf8_lossy(stdout);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        Err(MappedAiProviderError::new(AiProviderError::BadResponse))
    } else {
        Ok(trimmed.to_string())
    }
}

fn is_truncated_or_refused_reason(reason: &str) -> bool {
    matches!(
        reason.trim().to_ascii_lowercase().as_str(),
        "length"
            | "max_tokens"
            | "max_output_tokens"
            | "model_context_window_exceeded"
            | "content_filter"
            | "refusal"
            | "safety"
            | "incomplete"
            | "aborted"
            | "error"
            | "error_max_turns"
    )
}

fn value_has_bad_stop_reason(value: &Value) -> bool {
    for key in [
        "stopReason",
        "stop_reason",
        "finishReason",
        "finish_reason",
        "subtype",
        "status",
    ] {
        if let Some(reason) = value.get(key).and_then(Value::as_str) {
            if is_truncated_or_refused_reason(reason) {
                return true;
            }
        }
    }
    if value
        .get("incomplete_details")
        .is_some_and(|v| !v.is_null())
    {
        return true;
    }
    false
}

fn parse_codex_jsonl(stdout: &[u8]) -> Result<String, MappedAiProviderError> {
    let text = String::from_utf8_lossy(stdout);
    let mut last_message = None;
    for raw_line in text.lines() {
        let Ok(value) = serde_json::from_str::<Value>(raw_line.trim()) else {
            continue;
        };
        if value.get("type").and_then(Value::as_str) == Some("error") {
            return Err(MappedAiProviderError::new(AiProviderError::AgentCli(
                cli_error_message(&value),
            )));
        }
        if value_has_bad_stop_reason(&value)
            || value.get("response").is_some_and(value_has_bad_stop_reason)
            || value.get("item").is_some_and(value_has_bad_stop_reason)
        {
            return Err(MappedAiProviderError::new(AiProviderError::BadResponse));
        }
        if value.get("type").and_then(Value::as_str) != Some("item.completed") {
            continue;
        }
        let Some(item) = value.get("item") else {
            continue;
        };
        if item.get("type").and_then(Value::as_str) != Some("agent_message") {
            continue;
        }
        if let Some(message) = item
            .get("text")
            .and_then(Value::as_str)
            .filter(|message| !message.trim().is_empty())
        {
            last_message = Some(message.to_string());
        }
    }
    last_message.ok_or_else(|| MappedAiProviderError::new(AiProviderError::BadResponse))
}

/// Parse claude's `--output-format json` result. It emits an object with
/// `.result` (string) or `.content` (string / array of
/// `{type:"text", text:"..."}` blocks). A noisy prefix line (update notice,
/// shell banner) before the JSON is tolerated by slicing between the first `{`
/// and the last `}` — mirrors parakeet's `extract_json_payload`.
pub(super) fn parse_claude_json(stdout: &[u8]) -> Result<String, MappedAiProviderError> {
    let text = String::from_utf8_lossy(stdout);
    let payload = extract_json_payload(&text).unwrap_or(text.as_ref());
    let value: Value = serde_json::from_str(payload)
        .map_err(|_| MappedAiProviderError::new(AiProviderError::BadResponse))?;

    // The CLI signals a fatal (non-result) outcome with `is_error: true` and/or
    // a `subtype`/`type` of `error`. We must NOT return `result` as polished
    // text — that would type the CLI's OWN message (e.g. "Not logged in ·
    // Please run /login") at the user's cursor. Surface the CLI's words as Err
    // (AgentCli) so the executor falls back to the raw transcript and the UI
    // toasts the cause the CLI itself printed.
    if is_cli_error_marker(&value) {
        return Err(MappedAiProviderError::new(AiProviderError::AgentCli(
            cli_error_message(&value),
        )));
    }
    if value_has_bad_stop_reason(&value) {
        return Err(MappedAiProviderError::new(AiProviderError::BadResponse));
    }

    if let Some(result) = value.get("result").and_then(Value::as_str) {
        return Ok(result.to_string());
    }
    if let Some(content) = value.get("content") {
        if let Some(s) = content.as_str() {
            return Ok(s.to_string());
        }
        if let Some(arr) = content.as_array() {
            let mut parts = Vec::new();
            for item in arr {
                if let Some(text) = item.get("text").and_then(Value::as_str) {
                    parts.push(text.to_string());
                }
            }
            if !parts.is_empty() {
                return Ok(parts.join("\n"));
            }
        }
    }
    Err(MappedAiProviderError::new(AiProviderError::BadResponse))
}

/// True when the CLI's JSON marks a fatal (non-result) outcome. Claude emits
/// `is_error: true`; some CLIs use a `subtype`/`type` of `error` instead.
fn is_cli_error_marker(value: &Value) -> bool {
    if value
        .get("is_error")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return true;
    }
    let marker = value
        .get("subtype")
        .or_else(|| value.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("");
    marker.eq_ignore_ascii_case("error")
}

/// Extract the CLI's own error text from its JSON. Prefers `result` (Claude's
/// fatal-result message), then `error`/`message` fields, else a short generic.
fn cli_error_message(value: &Value) -> String {
    for field in ["result", "error", "message"] {
        if let Some(s) = value.get(field).and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return sanitize_cli_error(trimmed);
            }
        }
    }
    "The CLI could not complete this request.".to_string()
}

pub(super) fn extract_json_payload(raw: &str) -> Option<&str> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    // `.then_some` is eager — it would compute the slice before the guard
    // runs, panicking when `}` precedes `{`. The closure form `.then` is lazy.
    (start < end).then(|| &raw[start..=end])
}

pub(super) fn fx_error_code(value: &Value) -> Option<&str> {
    value
        .get("error")
        .and_then(|err| {
            err.as_str()
                .or_else(|| err.get("code").and_then(Value::as_str))
        })
        .map(str::trim)
        .filter(|code| !code.is_empty())
}

/// Parse `fx ask --json`. fx documents `final_output` as the completed final
/// response and `output` as accumulated assistant Markdown. Prefer the final
/// response; use accumulated output only when an otherwise successful result
/// left `final_output` empty. A run that used any tool is refused rather than
/// pasted: fx has no per-run no-tool flag in v0.0.7, so this is the final
/// fail-closed check on the isolation contract.
fn parse_fx_json(stdout: &[u8]) -> Result<String, MappedAiProviderError> {
    let text = String::from_utf8_lossy(stdout);
    let payload = extract_json_payload(&text).unwrap_or(text.as_ref());
    let value: Value = serde_json::from_str(payload)
        .map_err(|_| MappedAiProviderError::new(AiProviderError::BadResponse))?;

    if let Some(code) = fx_error_code(&value) {
        return Err(map_fx_error_code(code));
    }
    if value.get("exit_code").and_then(Value::as_i64) != Some(0) {
        return Err(MappedAiProviderError::new(AiProviderError::BadResponse));
    }
    if value.get("tool_calls").is_some_and(|calls| {
        !calls.is_null() && calls.as_array().is_none_or(|items| !items.is_empty())
    }) {
        return Err(MappedAiProviderError::new(AiProviderError::AgentCli(
            "fx attempted to use a tool during Polish; the result was discarded.".to_string(),
        )));
    }

    for field in ["final_output", "output"] {
        if let Some(output) = value
            .get(field)
            .and_then(Value::as_str)
            .filter(|output| !output.trim().is_empty())
        {
            return Ok(output.to_string());
        }
    }
    Err(MappedAiProviderError::new(AiProviderError::BadResponse))
}

/// Parse pi/omp's `--mode json` result. It emits a JSONL EVENT STREAM — one
/// JSON object per line — NOT claude's single `{"result":...}` object. Event
/// types include `session`, `agent_start`, `turn_start`, `message_start`,
/// `message_update`, `message_end` (user + assistant), `turn_end`, `agent_end`.
/// The polished text is the ASSISTANT message's text: we scan every line, keep
/// the LAST non-empty `message.content[].text` (type=="text") of any event
/// whose `message.role == "assistant"`. (`message_end`, `message_update`, and
/// `turn_end` all carry the full final assistant text; taking the last non-empty
/// one yields the completed polished output.) Unparseable lines are skipped. If
/// no assistant text is found → `Err(BadResponse)`. Best-effort: a line carrying
/// an error event/message surfaces `Err(AgentCli(message))` (its own words).
fn parse_pi_jsonl(stdout: &[u8]) -> Result<String, MappedAiProviderError> {
    let text = String::from_utf8_lossy(stdout);
    let mut last_assistant_text: Option<String> = None;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        // Cheap skip: only JSON object lines start with `{`. Blank lines, shell
        // banners, or an update notice before the stream are ignored.
        if line.is_empty() || !line.starts_with('{') {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue; // tolerate stray non-JSON lines without failing the parse
        };
        // Best-effort error detection BEFORE extracting text, so an error event
        // is never mistaken for a (possibly-present) assistant message.
        if let Some(message) = pi_error_message(&value) {
            return Err(MappedAiProviderError::new(AiProviderError::AgentCli(
                message,
            )));
        }
        if value_has_bad_stop_reason(&value)
            || value
                .get("message")
                .filter(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
                .is_some_and(value_has_bad_stop_reason)
        {
            return Err(MappedAiProviderError::new(AiProviderError::BadResponse));
        }
        if let Some(message_text) = assistant_message_text(&value) {
            if !message_text.trim().is_empty() {
                last_assistant_text = Some(message_text);
            }
        }
    }
    last_assistant_text.ok_or_else(|| MappedAiProviderError::new(AiProviderError::BadResponse))
}

/// Extract the joined text of an assistant message from a JSONL event line.
/// Returns `Some` only when `message.role == "assistant"` and `message.content`
/// is an array of `{type:"text", text:"..."}` blocks with at least one text
/// block; the blocks are joined with `\n` (mirrors parse_claude_json's content
/// handling). Non-assistant events (user, session, agent_end) yield `None`.
fn assistant_message_text(value: &Value) -> Option<String> {
    let message = value.get("message")?;
    if message.get("role").and_then(Value::as_str) != Some("assistant") {
        return None;
    }
    let content = message.get("content")?;
    let arr = content.as_array()?;
    let mut parts = Vec::new();
    for item in arr {
        if item.get("type").and_then(Value::as_str) == Some("text") {
            if let Some(text) = item.get("text").and_then(Value::as_str) {
                parts.push(text.to_string());
            }
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}

/// Best-effort pi/omp error extraction from a JSONL event line. Triggered when
/// a line has top-level `type == "error"` OR an `error` field; the message is
/// mined from `error`/`message`/`result` string fields, else a short generic.
/// pi/omp error event shapes are not formally documented, so this only
/// short-circuits clearly-error lines — a malformed assistant reply still falls
/// through to `Err(BadResponse)` via the caller.
fn pi_error_message(value: &Value) -> Option<String> {
    let is_error_type = value
        .get("type")
        .and_then(Value::as_str)
        .map(|t| t.eq_ignore_ascii_case("error"))
        .unwrap_or(false);
    if !is_error_type && value.get("error").is_none() {
        return None;
    }
    for field in ["error", "message", "result"] {
        if let Some(s) = value.get(field).and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(sanitize_cli_error(trimmed));
            }
        }
    }
    Some("The CLI could not complete this request.".to_string())
}

#[cfg(test)]
#[path = "output_tests.rs"]
mod tests;
