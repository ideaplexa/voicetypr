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
    let json = r#"{"type":"result","result":"Not logged in · Please run /login","is_error":true}"#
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
fn agy_login_hint_does_not_read_auth_words_inside_a_successful_response() {
    let stdout = br#"{"event":"result","result":{"status":"SUCCESS","response":"Authentication required. Please visit the URL to log in."}}"#;
    let error = with_cli_login_hint(
        MappedAiProviderError::new(AiProviderError::AgentCli(
            "Antigravity could not complete Polish.".to_string(),
        )),
        &super::super::policy::AGY_SPEC,
        stdout,
        b"",
    );
    assert!(matches!(error.error, AiProviderError::AgentCli(_)));
    let process =
        extract_process_error_mapped(OutputParser::AgyStreamJson, stdout, b"not an auth failure");
    assert!(
        matches!(process.error, AiProviderError::AgentCli(_)),
        "response text must not be scanned as a provider auth prompt"
    );

    let explicit =
        br#"{"event":"result","result":{"status":"ERROR","error":"authentication required"}}"#;
    let error = with_cli_login_hint(
        MappedAiProviderError::new(AiProviderError::AgentCli(
            "Antigravity could not complete Polish.".to_string(),
        )),
        &super::super::policy::AGY_SPEC,
        explicit,
        b"",
    );
    assert_eq!(
        error.error,
        AiProviderError::CliAuthRequired(super::super::policy::AGY_SPEC.login_command)
    );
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
    let final_json =
        br#"{"output":"accumulated","final_output":"final text","exit_code":0,"tool_calls":[]}"#;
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
    assert_eq!(
        auth.error,
        AiProviderError::CliAuthRequired(FX_SPEC.login_command),
        "fx auth failures must stay typed"
    );

    assert_eq!(
        parse_fx_json(br#"{"output":"","final_output":"","exit_code":1,"error":"ModelNotFound"}"#)
            .expect_err("model failure")
            .error,
        AiProviderError::InvalidModel
    );
    assert_eq!(
        parse_fx_json(br#"{"output":"","final_output":"","exit_code":1,"error":"RateLimited"}"#)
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
        "Sign in required — run fx login"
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
