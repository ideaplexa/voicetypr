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

/// Classify agy's machine-envelope error text without echoing it. Error text
/// can quote prompt content, account data or paths, so unknown failures stay a
/// clean bad response.
pub(in crate::ai::agent_cli) fn map_agy_error_message(message: &str) -> MappedAiProviderError {
    if agy_output_has_auth_required(message) {
        return MappedAiProviderError::new(AiProviderError::CliAuthRequired(
            AGY_SPEC.login_command,
        ));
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
    let stdout_text = String::from_utf8_lossy(stdout);
    if agy_output_has_auth_required(&stderr_text) || agy_output_has_auth_required(&stdout_text) {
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
}
