//! Antigravity stream-json decoding and content-free failure classification.

use super::super::policy::AGY_SPEC;
use super::extract_json_payload;
use crate::ai::error::{AiProviderError, MappedAiProviderError};
use serde_json::Value;

pub(in crate::ai::agent_cli) fn agy_output_has_auth_required(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    [
        "please sign in",
        "not signed in",
        "not authenticated",
        "authentication required",
        "unauthenticated",
        "not logged in",
        "agy login",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}

struct AgyMachineError {
    status: String,
    code: i64,
    short: String,
}

fn agy_machine_error(message: &str) -> Option<AgyMachineError> {
    let payload = extract_json_payload(message).unwrap_or(message.trim());
    let value = serde_json::from_str::<Value>(payload).ok()?;
    let machine = if value.get("short_error").is_some() || value.get("error_code").is_some() {
        &value
    } else {
        value.get("error")?
    };
    if !machine.is_object() {
        return None;
    }
    Some(AgyMachineError {
        status: machine
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_ascii_uppercase(),
        code: machine
            .get("error_code")
            .and_then(Value::as_i64)
            .unwrap_or_default(),
        short: machine
            .get("short_error")
            .and_then(Value::as_str)
            .or_else(|| machine.get("message").and_then(Value::as_str))
            .unwrap_or_default()
            .to_ascii_lowercase(),
    })
}

/// Classify agy's machine-envelope error text without echoing it. Error text
/// can quote prompt content, account data or paths, so unknown failures stay a
/// clean bad response.
pub(in crate::ai::agent_cli) fn map_agy_error_message(message: &str) -> MappedAiProviderError {
    if agy_output_has_auth_required(message) {
        return MappedAiProviderError::new(AiProviderError::CliAuthRequired(
            AGY_SPEC.login_command,
        ));
    }
    if let Some(machine) = agy_machine_error(message) {
        let status = machine.status.as_str();
        let code = machine.code;
        let short = machine.short.as_str();
        if status == "UNAUTHENTICATED" || code == 401 {
            return MappedAiProviderError::new(AiProviderError::CliAuthRequired(
                AGY_SPEC.login_command,
            ));
        }
        if status == "RESOURCE_EXHAUSTED"
            || code == 429
            || short.contains("rate limit")
            || short.contains("quota")
            || short.contains("out of ai credits")
        {
            return MappedAiProviderError::new(AiProviderError::RateLimited);
        }
        if status == "DEADLINE_EXCEEDED" || code == 408 {
            return MappedAiProviderError::new(AiProviderError::Timeout);
        }
        if status == "INVALID_ARGUMENT" && short.contains("model") {
            return MappedAiProviderError::new(AiProviderError::InvalidModel);
        }
        if status == "PERMISSION_DENIED" || code == 403 {
            return MappedAiProviderError::new(AiProviderError::AgentCli(
                "Antigravity Polish is unavailable for this account.".to_string(),
            ));
        }
        if status == "UNAVAILABLE" || code >= 500 {
            return MappedAiProviderError::new(AiProviderError::ServiceUnavailable);
        }
    }
    let normalized = message.to_ascii_lowercase();
    if normalized.contains("rate limit")
        || normalized.contains("rate_limit")
        || normalized.contains("quota")
        || normalized.contains("out of ai credits")
    {
        return MappedAiProviderError::new(AiProviderError::RateLimited);
    }
    if (normalized.contains("invalid model")
        || normalized.contains("unknown model")
        || normalized.contains("no model named")
        || normalized.contains("not recognized as a known model")
        || normalized.contains("model is not recognized"))
        && [
            "invalid",
            "unknown",
            "not recognized",
            "no model named",
            "does not exist",
        ]
        .iter()
        .any(|needle| normalized.contains(needle))
    {
        return MappedAiProviderError::new(AiProviderError::InvalidModel);
    }
    MappedAiProviderError::new(AiProviderError::BadResponse)
}

pub(super) fn extract_process_error_mapped(stdout: &[u8], stderr: &[u8]) -> MappedAiProviderError {
    let stderr_text = String::from_utf8_lossy(stderr);
    if agy_stderr_requests_auth(stderr) || agy_stdout_requests_auth(stdout) {
        return MappedAiProviderError::new(AiProviderError::CliAuthRequired(
            AGY_SPEC.login_command,
        ));
    }
    if let Err(error) = parse_agy_stream_json(stdout) {
        if !matches!(error.error, AiProviderError::BadResponse) {
            return error;
        }
    }
    let stderr_error = map_agy_error_message(&stderr_text);
    if !matches!(stderr_error.error, AiProviderError::BadResponse) {
        return stderr_error;
    }
    MappedAiProviderError::new(AiProviderError::AgentCli(
        "Antigravity could not complete Polish.".to_string(),
    ))
}

pub(super) fn extract_process_error(stdout: &[u8], stderr: &[u8]) -> String {
    match extract_process_error_mapped(stdout, stderr).error {
        AiProviderError::AgentCli(message) => message,
        AiProviderError::CliAuthRequired(command) => {
            format!("Sign in required — run {command}")
        }
        AiProviderError::InvalidModel => {
            "Antigravity selected model is invalid or unavailable. Choose another Antigravity model in Polish settings."
                .to_string()
        }
        AiProviderError::RateLimited => {
            "Antigravity is rate limited or out of AI credits. Try again later.".to_string()
        }
        _ => "Antigravity could not complete Polish.".to_string(),
    }
}

/// Progressive stdout classifier used to stop an OAuth print-mode hang as
/// soon as agy asks for interactive sign-in. Successful model JSON is never
/// classified from response text: only plain non-JSON lines or explicit error
/// fields count, so dictated text containing these words cannot be mistaken
/// for the provider's own sign-in prompt.
pub(in crate::ai::agent_cli) fn agy_stdout_requests_auth(stdout: &[u8]) -> bool {
    let text = String::from_utf8_lossy(stdout);
    text.lines().any(|line| {
        let line = line.trim();
        if line.is_empty() {
            return false;
        }
        if !line.starts_with('{') {
            return agy_output_has_auth_required(line);
        }
        serde_json::from_str::<Value>(line)
            .ok()
            .is_some_and(|value| {
                value
                    .get("error")
                    .and_then(Value::as_str)
                    .or_else(|| value.pointer("/result/error").and_then(Value::as_str))
                    .is_some_and(agy_output_has_auth_required)
            })
    })
}

pub(in crate::ai::agent_cli) fn agy_stderr_requests_auth(stderr: &[u8]) -> bool {
    agy_output_has_auth_required(&String::from_utf8_lossy(stderr))
}

fn agy_result_failure(value: &Value) -> Option<MappedAiProviderError> {
    let status = value.get("status").and_then(Value::as_str)?;
    let has_error = value
        .get("error")
        .and_then(Value::as_str)
        .is_some_and(|error| !error.trim().is_empty());
    if status == "SUCCESS" && !has_error {
        return None;
    }
    let message = value
        .get("error")
        .and_then(Value::as_str)
        .filter(|error| !error.trim().is_empty())
        .unwrap_or(status);
    Some(map_agy_error_message(message))
}

fn agy_result_text(value: &Value) -> Result<String, MappedAiProviderError> {
    if let Some(error) = agy_result_failure(value) {
        return Err(error);
    }
    if value
        .get("finished_reason")
        .is_some_and(|reason| !reason.is_null())
    {
        return Err(MappedAiProviderError::new(AiProviderError::BadResponse));
    }
    if value.get("denied_actions").is_some_and(|actions| {
        !actions.is_null() && actions.as_array().is_none_or(|items| !items.is_empty())
    }) {
        return Err(MappedAiProviderError::new(AiProviderError::BadResponse));
    }
    value
        .get("response")
        .and_then(Value::as_str)
        .filter(|response| !response.trim().is_empty())
        .map(str::to_string)
        .ok_or_else(|| MappedAiProviderError::new(AiProviderError::BadResponse))
}

/// Parse agy's `--output-format stream-json` print-mode stream. The final
/// `result` event has the same envelope as `--output-format json`; using the
/// stream lets Polish fail closed if the agent unexpectedly executes a tool.
pub(super) fn parse_agy_stream_json(stdout: &[u8]) -> Result<String, MappedAiProviderError> {
    let text = String::from_utf8_lossy(stdout);
    let mut result = None;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || !line.starts_with('{') {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let event = value.get("event").and_then(Value::as_str);
        if event != Some("result") {
            if let Some(error) = value.get("error").and_then(Value::as_str) {
                if !error.trim().is_empty() {
                    return Err(map_agy_error_message(error));
                }
            }
        }
        if event == Some("step_update") {
            let step_type = value
                .get("step_update")
                .and_then(|step| step.get("step_type"))
                .and_then(Value::as_str);
            if step_type == Some("tool") {
                return Err(MappedAiProviderError::new(AiProviderError::BadResponse));
            }
        }
        if event == Some("result") {
            result = value.get("result").cloned();
        }
    }
    // Older/agy-compatible emitters may print the same envelope as one JSON
    // object rather than an NDJSON result event.
    if result.is_none() {
        let payload = extract_json_payload(&text).unwrap_or(text.as_ref());
        if let Ok(value) = serde_json::from_str::<Value>(payload) {
            if value.get("event").and_then(Value::as_str) == Some("result") {
                result = value.get("result").cloned();
            } else if value.get("status").and_then(Value::as_str).is_some() {
                result = Some(value);
            }
        }
    }
    let result = result.ok_or_else(|| MappedAiProviderError::new(AiProviderError::BadResponse))?;
    agy_result_text(&result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_agy_stream_json_returns_only_successful_final_response() {
        let stream = br#"{"event":"init","init":{"cwd":"/private","tools":["run_command"]}}
{"event":"step_update","step_update":{"step_type":"agent_response","text_delta":"Fixed"}}
{"event":"result","result":{"conversation_id":"id","status":"SUCCESS","response":"Fixed text.","duration_seconds":1,"num_turns":1,"usage":{"input_tokens":1,"output_tokens":1,"thinking_tokens":0,"cache_read_tokens":0,"total_tokens":2}}}
"#;
        assert_eq!(parse_agy_stream_json(stream).unwrap(), "Fixed text.");

        let envelope = br#"{"conversation_id":"id","status":"SUCCESS","response":"Envelope text.","duration_seconds":1,"num_turns":1}"#;
        assert_eq!(parse_agy_stream_json(envelope).unwrap(), "Envelope text.");
    }

    #[test]
    fn parse_agy_stream_json_fails_closed_on_tool_use_denials_and_partial_results() {
        let tool = br#"{"event":"step_update","step_update":{"step_type":"tool","state":"DONE"}}
{"event":"result","result":{"status":"SUCCESS","response":"do not paste"}}
"#;
        assert!(parse_agy_stream_json(tool).is_err());

        let denied = br#"{"event":"result","result":{"status":"SUCCESS","response":"do not paste","denied_actions":[{"action":"run_command"}]}}
"#;
        assert!(parse_agy_stream_json(denied).is_err());

        let partial = br#"{"event":"result","result":{"status":"SUCCESS","response":"do not paste","finished_reason":"print_timeout"}}
"#;
        assert!(parse_agy_stream_json(partial).is_err());

        for payload in [
            b"" as &[u8],
            b"not json",
            br#"{"event":"result","result":{"status":"SUCCESS","response":""}}"#,
            br#"{"event":"step_update","step_update":{"step_type":"agent_response","text_delta":"partial"}}"#,
        ] {
            assert!(parse_agy_stream_json(payload).is_err());
        }
    }

    #[test]
    fn parse_agy_stream_json_maps_auth_invalid_model_and_rate_errors_without_raw_text() {
        let auth = parse_agy_stream_json(
            br#"{"event":"result","result":{"status":"ERROR","response":"","error":"authentication required: run agy login"}}"#,
        )
        .expect_err("auth failure");
        assert_eq!(
            auth.error,
            AiProviderError::CliAuthRequired(AGY_SPEC.login_command)
        );

        let invalid = parse_agy_stream_json(
            br#"{"event":"result","result":{"status":"ERROR","response":"","error":"invalid model selection (--model \"private\"): model private is not recognized as a known model"}}"#,
        )
        .expect_err("invalid model failure");
        assert_eq!(invalid.error, AiProviderError::InvalidModel);

        let rate = parse_agy_stream_json(
            br#"{"event":"result","result":{"status":"ERROR","response":"","error":"rate limit exceeded"}}"#,
        )
        .expect_err("rate failure");
        assert_eq!(rate.error, AiProviderError::RateLimited);

        let process = extract_process_error_mapped(
            b"",
            b"authentication required with TRANSCRIPT_CANARY_082",
        );
        assert_eq!(
            process.error,
            AiProviderError::CliAuthRequired(AGY_SPEC.login_command)
        );
        let invalid_stderr = extract_process_error_mapped(
            b"",
            br#"invalid model selection (--model "private" --effort "low"): model private is not recognized as a known model"#,
        );
        assert_eq!(invalid_stderr.error, AiProviderError::InvalidModel);
        let rate_stderr = extract_process_error_mapped(b"", b"rate limit exceeded");
        assert_eq!(rate_stderr.error, AiProviderError::RateLimited);
        let generic = extract_process_error_mapped(
            br#"{"status":"ERROR","error":"some private TRANSCRIPT_CANARY_082"}"#,
            b"/Users/private/path",
        );
        match generic.error {
            AiProviderError::AgentCli(message) => {
                assert_eq!(message, "Antigravity could not complete Polish.");
                assert!(!message.contains("TRANSCRIPT_CANARY_082"));
                assert!(!message.contains("/Users"));
            }
            other => panic!("expected curated agy CLI error, got {other:?}"),
        }
    }

    #[test]
    fn agy_machine_error_json_maps_without_leaking_account_details() {
        let denied = map_agy_error_message(
            r##"AGY_ERROR: {"short_error":"PERMISSION_DENIED (code 403): service disabled for private-account@example.com","status":"PERMISSION_DENIED","error_code":403,"code_kind":"http","retryable":true}"##,
        );
        match denied.error {
            AiProviderError::AgentCli(message) => {
                assert_eq!(
                    message,
                    "Antigravity Polish is unavailable for this account."
                );
                assert!(!message.contains("private-account"));
            }
            other => panic!("expected curated account error, got {other:?}"),
        }

        let limited = map_agy_error_message(
            r##"AGY_ERROR: {"short_error":"RESOURCE_EXHAUSTED (code 429): quota exhausted","status":"RESOURCE_EXHAUSTED","error_code":429,"code_kind":"http","retryable":true}"##,
        );
        assert_eq!(limited.error, AiProviderError::RateLimited);

        let auth = map_agy_error_message(
            r##"AGY_ERROR: {"short_error":"UNAUTHENTICATED (code 401): sign in","status":"UNAUTHENTICATED","error_code":401,"code_kind":"http","retryable":false}"##,
        );
        assert_eq!(
            auth.error,
            AiProviderError::CliAuthRequired(AGY_SPEC.login_command)
        );

        let invalid = map_agy_error_message(
            r##"AGY_ERROR: {"short_error":"INVALID_ARGUMENT: invalid model selection for private-model","status":"INVALID_ARGUMENT","error_code":400,"code_kind":"http","retryable":false}"##,
        );
        assert_eq!(invalid.error, AiProviderError::InvalidModel);

        let stdout = br#"{"event":"result","result":{"status":"ERROR","response":"","error":"service disabled for this account","finished_reason":"error"}}"#;
        let stderr = br##"error: service disabled for this account
AGY_ERROR: {"short_error":"PERMISSION_DENIED (code 403): service disabled for this account","status":"PERMISSION_DENIED","error_code":403,"code_kind":"http","retryable":false}"##;
        let process = extract_process_error_mapped(stdout, stderr);
        match process.error {
            AiProviderError::AgentCli(message) => {
                assert_eq!(
                    message,
                    "Antigravity Polish is unavailable for this account."
                );
            }
            other => panic!("expected curated account error, got {other:?}"),
        }
    }

    #[test]
    fn agy_progressive_auth_detection_never_reads_successful_response_text() {
        assert!(agy_stdout_requests_auth(
            b"Authentication required. Please visit the URL to log in
"
        ));
        assert!(agy_stdout_requests_auth(
            br#"{"event":"result","result":{"status":"ERROR","error":"authentication required"}}"#
        ));
        assert!(!agy_stdout_requests_auth(
            br#"{"event":"result","result":{"status":"SUCCESS","response":"Authentication required. Please visit the URL to log in."}}"#
        ));
        assert!(agy_stderr_requests_auth(
            b"Authentication required. Please visit the URL to log in
"
        ));
    }
}
