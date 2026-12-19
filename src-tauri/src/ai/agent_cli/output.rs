//! Decode provider responses and extract bounded errors from failed commands.

use super::policy::OutputParser;
use super::process::sanitize_cli_error;
use crate::ai::error::{AiProviderError, MappedAiProviderError};
use serde_json::Value;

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
        if [
            "authentication",
            "unauthorized",
            "credential",
            "login",
            "log in",
        ]
        .iter()
        .any(|needle| stderr_text.contains(needle))
        {
            return MappedAiProviderError::new(AiProviderError::AgentCli(
                "fx authentication failed. Run `fx login` to refresh the sign-in.".to_string(),
            ));
        }
        return MappedAiProviderError::new(AiProviderError::AgentCli(
            "fx could not complete Polish.".to_string(),
        ));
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
            AiProviderError::InvalidModel => {
                "fx selected model is invalid or unavailable. Choose another fx model in Polish settings."
                    .to_string()
            }
            AiProviderError::RateLimited => "fx is rate limited. Try again later.".to_string(),
            _ => "fx could not complete Polish.".to_string(),
        };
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

/// fx's machine error names are stable, content-free codes. Map broad classes
/// to actionable fixed guidance; never quote stderr or model text here because
/// either can echo private input or local paths.
pub(super) fn map_fx_error_code(code: &str) -> MappedAiProviderError {
    let normalized = code.to_ascii_lowercase();
    if normalized.contains("auth")
        || normalized.contains("oauth")
        || normalized.contains("credential")
        || normalized.contains("login")
        || normalized.contains("unauthorized")
    {
        return MappedAiProviderError::new(AiProviderError::AgentCli(
            "fx authentication failed. Run `fx login` to refresh the sign-in.".to_string(),
        ));
    }
    if normalized.contains("rate")
        || normalized.contains("quota")
        || normalized.contains("daily_limit")
    {
        return MappedAiProviderError::new(AiProviderError::RateLimited);
    }
    if normalized.contains("model")
        && [
            "invalid",
            "notfound",
            "not_found",
            "unknown",
            "unsupported",
            "retired",
            "deprecated",
        ]
        .iter()
        .any(|needle| normalized.contains(needle))
    {
        return MappedAiProviderError::new(AiProviderError::InvalidModel);
    }
    let detail = sanitize_cli_error(code);
    let machine_code = detail.len() <= 80
        && detail
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_');
    let message = if machine_code {
        format!("fx could not complete Polish ({detail})")
    } else {
        "fx could not complete Polish.".to_string()
    };
    MappedAiProviderError::new(AiProviderError::AgentCli(message))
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
mod tests {
    use super::*;

    #[test]
    fn codex_jsonl_returns_only_completed_agent_message() {
        let payload = br#"{"type":"thread.started","thread_id":"t"}
{"type":"item.completed","item":{"id":"1","type":"reasoning","text":"hidden"}}
{"type":"item.completed","item":{"id":"2","type":"agent_message","text":"Polished text."}}"#;
        assert_eq!(parse_codex_jsonl(payload).unwrap(), "Polished text.");
    }

    #[test]
    fn nonzero_success_looking_payload_is_not_treated_as_polish() {
        let detail = extract_process_error(
            OutputParser::ClaudeJson,
            br#"{"result":"success-looking output","is_error":false}"#,
            b"",
        );
        assert_eq!(detail, "success-looking output");
    }

    #[test]
    fn parse_claude_json_reads_result_field() {
        let json = br#"{"type":"result","result":"Hello, world.","is_error":false}"#;
        assert_eq!(parse_claude_json(json).unwrap(), "Hello, world.");
    }

    #[test]
    fn parse_claude_json_reads_content_string() {
        let json = br#"{"content":"Raw content here."}"#;
        assert_eq!(parse_claude_json(json).unwrap(), "Raw content here.");
    }

    #[test]
    fn parse_claude_json_reads_content_text_blocks() {
        let json =
            br#"{"content":[{"type":"text","text":"line one"},{"type":"text","text":"line two"}]}"#;
        assert_eq!(parse_claude_json(json).unwrap(), "line one\nline two");
    }

    #[test]
    fn parse_claude_json_recovers_from_noisy_prefix() {
        // A real CLI may emit an update notice or shell banner before the JSON.
        // We slice between the first `{` and the last `}` (parakeet precedent).
        let noisy = b"A new version of claude is available. Run npm i -g @anthropic-ai/claude-code to update.\n{\"result\":\"Polished text.\"}\n";
        assert_eq!(parse_claude_json(noisy).unwrap(), "Polished text.");
    }

    #[test]
    fn parse_claude_json_rejects_garbage() {
        assert!(parse_claude_json(b"not json at all").is_err());
        assert!(parse_claude_json(b"{}").is_err());
        assert!(parse_claude_json(b"{\"unrelated\":\"field\"}").is_err());
    }

    #[test]
    fn parse_claude_json_rejects_is_error_result_as_polish_text() {
        // Latent-bug guard: an `is_error:true` `result` is the CLI's OWN message
        // (e.g. "Not logged in · Please run /login"), NOT polished text. It must
        // surface as Err(AgentCli) carrying that message so it is never typed at
        // the cursor, and the executor falls back to the raw transcript.
        let json =
            r#"{"type":"result","result":"Not logged in · Please run /login","is_error":true}"#
                .as_bytes();
        let err =
            parse_claude_json(json).expect_err("an is_error result must NOT become polished text");
        match err.error {
            AiProviderError::AgentCli(message) => {
                assert_eq!(message, "Not logged in · Please run /login");
            }
            other => panic!("expected AgentCli error, got {other:?}"),
        }
    }

    #[test]
    fn parse_claude_json_rejects_subtype_error_marker() {
        // CLIs that signal failure via `subtype`/`type` = "error" instead of
        // `is_error` are also rejected; the message falls back to the `error`
        // field, then `message`, then a short generic.
        let json = br#"{"subtype":"error","error":"rate limit exceeded"}"#;
        let err = parse_claude_json(json).expect_err("subtype=error must be rejected");
        match err.error {
            AiProviderError::AgentCli(message) => assert_eq!(message, "rate limit exceeded"),
            other => panic!("expected AgentCli error, got {other:?}"),
        }
    }

    #[test]
    fn parse_claude_json_keeps_success_path_for_is_error_false() {
        // `is_error:false` (or absent) with a `result` stays on the success
        // path — the guard must not over-trigger on normal results.
        let json = br#"{"type":"result","result":"Hello, world.","is_error":false}"#;
        assert_eq!(parse_claude_json(json).unwrap(), "Hello, world.");
    }

    #[test]
    fn parse_pi_jsonl_returns_last_assistant_message_text() {
        // A real pi/omp `--mode json` stream: session → agent_start → turn_start
        // → user message → assistant message_start/update/end → turn_end →
        // agent_end. The polished text is the LAST assistant message's
        // `message.content[].text`. message_end carries the final text.
        let stream = b"{\"type\":\"session\",\"id\":\"abc\"}\n\
{\"type\":\"agent_start\"}\n\
{\"type\":\"turn_start\"}\n\
{\"type\":\"message_start\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"uhh fix the bug\"}]}}\n\
{\"type\":\"message_end\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"uhh fix the bug\"}]}}\n\
{\"type\":\"message_start\",\"message\":{\"role\":\"assistant\",\"content\":[]}}\n\
{\"type\":\"message_update\",\"assistantMessageEvent\":{\"type\":\"text_delta\",\"delta\":\"Fix\"},\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"Fix\"}]}}\n\
{\"type\":\"message_update\",\"assistantMessageEvent\":{\"type\":\"text_end\",\"content\":\"Fix the bug.\"},\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"Fix the bug.\"}]}}\n\
{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"Fix the bug.\"}]}}\n\
{\"type\":\"turn_end\"}\n\
{\"type\":\"agent_end\"}\n";
        assert_eq!(parse_pi_jsonl(stream).unwrap(), "Fix the bug.");
    }

    #[test]
    fn parse_plain_text_trims_output_and_rejects_empty_results() {
        assert_eq!(
            parse_plain_text(b"  Fixed text. \n").unwrap(),
            "Fixed text."
        );
        assert!(parse_plain_text(b" \n\t").is_err());
    }

    #[test]
    fn parse_pi_jsonl_picks_last_nonempty_when_multiple_assistant_messages() {
        // If the stream carries more than one assistant message (a retry, or
        // update + end both holding text), the LAST non-empty one wins — the
        // completed polished output. Here message_end's text overrides the
        // earlier message_update's shorter text.
        let stream = b"{\"type\":\"message_update\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"partial\"}]}}\n\
{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"Final polished text.\"}]}}\n";
        assert_eq!(parse_pi_jsonl(stream).unwrap(), "Final polished text.");
    }

    #[test]
    fn parse_pi_jsonl_joins_multiple_text_blocks() {
        // Multi-block assistant content joins with `\n` (mirrors parse_claude_json).
        let stream = b"{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"line one\"},{\"type\":\"text\",\"text\":\"line two\"}]}}\n";
        assert_eq!(parse_pi_jsonl(stream).unwrap(), "line one\nline two");
    }

    #[test]
    fn parse_pi_jsonl_ignores_user_messages_and_unrelated_events() {
        // The user message_end must NOT be mistaken for the polished result.
        let stream = b"{\"type\":\"message_end\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"raw dictation\"}]}}\n\
{\"type\":\"turn_end\"}\n";
        assert!(parse_pi_jsonl(stream).is_err());
    }

    #[test]
    fn parse_pi_jsonl_rejects_garbage() {
        assert!(parse_pi_jsonl(b"").is_err());
        assert!(parse_pi_jsonl(b"not json at all").is_err());
        // Only session/non-assistant events, no assistant text.
        assert!(parse_pi_jsonl(b"{\"type\":\"session\"}\n{\"type\":\"agent_start\"}\n").is_err());
    }

    #[test]
    fn parse_pi_jsonl_tolerates_stray_non_json_lines() {
        // A shell banner / update notice before the stream must not fail the
        // parse — non-`{`-prefixed and unparseable lines are skipped.
        let stream = b"some shell banner\n\
{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"Polished.\"}]}}\n\
not a json line\n";
        assert_eq!(parse_pi_jsonl(stream).unwrap(), "Polished.");
    }

    #[test]
    fn parse_pi_jsonl_surfaces_error_event_as_agent_cli_message() {
        // Best-effort: a line with type=="error" (or an `error` field) carrying
        // a message surfaces as Err(AgentCli) so it is never typed at the cursor.
        let stream = b"{\"type\":\"error\",\"error\":\"not authenticated\"}\n";
        let err = parse_pi_jsonl(stream).expect_err("error event must be rejected");
        match err.error {
            AiProviderError::AgentCli(message) => assert_eq!(message, "not authenticated"),
            other => panic!("expected AgentCli error, got {other:?}"),
        }
    }

    #[test]
    fn extract_json_payload_slices_between_braces() {
        assert_eq!(
            extract_json_payload("noise {\"a\":1} tail").unwrap(),
            "{\"a\":1}"
        );
        assert!(extract_json_payload("no braces").is_none());
        // `}` before `{` → empty slice rejected.
        assert!(extract_json_payload("} {").is_none());
    }

    #[test]
    fn parse_fx_json_prefers_final_output_and_falls_back_to_accumulated_output() {
        let final_json = br#"{"output":"accumulated","final_output":"final text","exit_code":0,"tool_calls":[]}"#;
        assert_eq!(parse_fx_json(final_json).unwrap(), "final text");

        let fallback_json =
            br#"{"output":"accumulated text","final_output":"","exit_code":0,"tool_calls":[]}"#;
        assert_eq!(parse_fx_json(fallback_json).unwrap(), "accumulated text");

        let noisy = br#"shell banner
{"output":"","final_output":"noisy final","exit_code":0}
trailing"#;
        assert_eq!(parse_fx_json(noisy).unwrap(), "noisy final");
    }

    #[test]
    fn parse_fx_json_rejects_tool_use_malformed_and_empty_results() {
        let tool_json = br#"{"output":"do not paste","final_output":"do not paste","exit_code":0,"tool_calls":[{"name":"web_fetch"}]}"#;
        let err = parse_fx_json(tool_json).expect_err("tool use must be refused");
        match err.error {
            AiProviderError::AgentCli(message) => {
                assert!(message.contains("tool"));
                assert!(!message.contains("do not paste"));
            }
            other => panic!("expected AgentCli tool error, got {other:?}"),
        }
        assert!(parse_fx_json(
            br#"{"output":"do not paste","final_output":"do not paste","exit_code":0,"tool_calls":{"count":1}}"#
        )
        .is_err());
        for payload in [
            b"" as &[u8],
            b"not json",
            br#"{}"#,
            br#"{"output":"","final_output":"","exit_code":0}"#,
            br#"{"output":"bad","final_output":"","exit_code":1}"#,
        ] {
            assert!(parse_fx_json(payload).is_err());
        }
    }

    #[test]
    fn parse_fx_json_maps_machine_error_codes_without_quoting_private_content() {
        let auth = parse_fx_json(
            br#"{"output":"","final_output":"","exit_code":1,"error":"ChatGptOAuthRequestFailed"}"#,
        )
        .expect_err("auth failure");
        match auth.error {
            AiProviderError::AgentCli(message) => {
                assert_eq!(
                    message,
                    "fx authentication failed. Run `fx login` to refresh the sign-in."
                );
            }
            other => panic!("expected auth guidance, got {other:?}"),
        }

        assert_eq!(
            parse_fx_json(
                br#"{"output":"","final_output":"","exit_code":1,"error":"ModelNotFound"}"#
            )
            .expect_err("model failure")
            .error,
            AiProviderError::InvalidModel
        );
        assert_eq!(
            parse_fx_json(
                br#"{"output":"","final_output":"","exit_code":1,"error":"RateLimited"}"#
            )
            .expect_err("rate failure")
            .error,
            AiProviderError::RateLimited
        );

        let unknown = parse_fx_json(
            br#"{"output":"","final_output":"","exit_code":1,"error":"failed reading /Users/private/TRANSCRIPT_CANARY_082"}"#,
        )
        .expect_err("unknown failure");
        match unknown.error {
            AiProviderError::AgentCli(message) => {
                assert_eq!(message, "fx could not complete Polish.");
                assert!(!message.contains("TRANSCRIPT_CANARY_082"));
            }
            other => panic!("expected generic fx error, got {other:?}"),
        }
    }

    #[test]
    fn fx_process_errors_never_quote_stderr_or_partial_output() {
        let stdout = br#"{"output":"TRANSCRIPT_CANARY_082","final_output":"","exit_code":1}"#;
        let stderr = b"read /Users/private/secret.txt while handling TRANSCRIPT_CANARY_082";
        let detail = extract_process_error(OutputParser::FxJson, stdout, stderr);
        assert!(!detail.contains("TRANSCRIPT_CANARY_082"));
        assert!(!detail.contains("/Users"));
        assert!(!detail.contains("secret.txt"));
        assert_eq!(
            extract_process_error(OutputParser::FxJson, b"", b"authentication required"),
            "fx authentication failed. Run `fx login` to refresh the sign-in."
        );

        // Structured stdout JSON error must take precedence over incidental stderr auth text
        // and preserve typed RateLimited / InvalidModel errors on non-zero exit.
        let rate_limited = extract_process_error_mapped(
            OutputParser::FxJson,
            br#"{"output":"","final_output":"","exit_code":1,"error":"RateLimited"}"#,
            b"blocked read of credential file",
        );
        assert_eq!(rate_limited.error, AiProviderError::RateLimited);

        let invalid_model = extract_process_error_mapped(
            OutputParser::FxJson,
            br#"{"output":"","final_output":"","exit_code":1,"error":{"code":"invalid_model_id","message":"bad"}}"#,
            b"",
        );
        assert_eq!(invalid_model.error, AiProviderError::InvalidModel);

        // Transient model capacity/timeout errors must NOT be misclassified as InvalidModel.
        let overloaded = map_fx_error_code("ModelOverloaded");
        assert!(matches!(overloaded.error, AiProviderError::AgentCli(_)));
    }

    #[test]
    fn structured_cli_parsers_reject_max_token_and_refusal_stops() {
        // OMP / pi JSONL truncated assistant response must fail closed.
        let pi_truncated = b"{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"stopReason\":\"length\",\"content\":[{\"type\":\"text\",\"text\":\"Partial truncated\"}]}}\n";
        assert!(parse_pi_jsonl(pi_truncated).is_err());

        let pi_max_tokens = b"{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"stop_reason\":\"max_tokens\",\"content\":[{\"type\":\"text\",\"text\":\"Partial truncated\"}]}}\n";
        assert!(parse_pi_jsonl(pi_max_tokens).is_err());

        let pi_ok = b"{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"stopReason\":\"stop\",\"content\":[{\"type\":\"text\",\"text\":\"Complete output.\"}]}}\n";
        assert_eq!(parse_pi_jsonl(pi_ok).unwrap(), "Complete output.");

        // Claude JSON refusal / max_tokens must fail closed.
        let claude_refusal =
            br#"{"type":"result","result":"Sorry","stop_reason":"refusal","is_error":false}"#;
        assert!(parse_claude_json(claude_refusal).is_err());

        // Codex JSONL incomplete response must fail closed.
        let codex_incomplete = br#"{"type":"item.completed","item":{"id":"1","type":"agent_message","text":"Partial"}}
{"type":"response.incomplete","status":"incomplete","incomplete_details":{"reason":"max_output_tokens"}}"#;
        assert!(parse_codex_jsonl(codex_incomplete).is_err());
    }
}
