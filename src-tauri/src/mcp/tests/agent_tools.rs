use super::*;
use crate::ai::polish::{PolishOutcome, PolishOutput};
use crate::mcp::tools::{licensed_polish, tool_definitions, validate_tool_call};

fn payload(response: &Value) -> Value {
    serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[test]
fn schemas_match_limits_defaults_and_destinations() {
    let tools = tool_definitions();
    let find = |name| tools.iter().find(|t| t["name"] == name).unwrap();
    let speak = find(SPEAK_TOOL);
    let polish = find(POLISH_TOOL);
    for tool in [speak, polish] {
        assert_eq!(tool["inputSchema"]["required"], json!(["text"]));
    }
    assert_eq!(speak["annotations"]["openWorldHint"], false);
    assert_eq!(polish["annotations"]["openWorldHint"], true);
    let props = &speak["inputSchema"]["properties"];
    assert_eq!(props["text"]["maxLength"], 1048576);
    assert_eq!(
        props["rate"],
        json!({"type":"integer","minimum":90,"maximum":400})
    );
    assert_eq!(
        props["max_chars"],
        json!({"type":"integer","minimum":1,"maximum":10000,"default":2000})
    );
    assert_eq!(props["dry_run"]["default"], false);
    let props = &polish["inputSchema"]["properties"];
    assert_eq!(props["text"]["maxLength"], 102400);
    for category in props["app_category"]["enum"].as_array().unwrap() {
        let params = json!({"name":POLISH_TOOL,"arguments":{"text":"ok","app_category":category}});
        assert!(validate_tool_call(params.as_object().unwrap()).is_ok());
        assert!(serde_json::from_value::<crate::writing::AppCategory>(category.clone()).is_ok());
    }
}

#[tokio::test]
async fn invalid_agent_arguments_never_reach_executor_or_echo_values() {
    let mut input = initialize_line(1);
    for tool in [SPEAK_TOOL, POLISH_TOOL] {
        for args in [
            json!({}),
            json!({"text":true}),
            json!({"text":"  "}),
            json!({"text":"a\0b"}),
            json!({"text":"ok","PRIVATE":true}),
        ] {
            input += &tool_call_line(2, tool, args);
        }
    }
    for args in [
        json!({"rate":89}),
        json!({"rate":401}),
        json!({"rate":1.5}),
        json!({"rate":65726}),
        json!({"max_chars":0}),
        json!({"max_chars":10001}),
        json!({"max_chars":4294967297u64}),
        json!({"dry_run":"true"}),
        json!({"voice":"-PRIVATE"}),
        json!({"voice":7}),
        json!({"voice":"a".repeat(81)}),
    ] {
        let mut args = args;
        args["text"] = json!("PRIVATE");
        input += &tool_call_line(2, SPEAK_TOOL, args);
    }
    for args in [
        json!({"text":"ok","app_category":"PRIVATE"}),
        json!({"text":"ok","app_category":false}),
        json!({"text":"ok","language":null}),
        json!({"text":"ok","project_root":"  "}),
        json!({"text":"ok","project_root":"/PRIVATE\0"}),
        json!({"text":"ok","model":"PRIVATE"}),
        json!({"text":"é".repeat(51201)}),
    ] {
        input += &tool_call_line(2, POLISH_TOOL, args);
    }
    input += &tool_call_line(2, SPEAK_TOOL, json!({"text":"é".repeat(524289)}));
    let mut executor = FakeExecutor::new();
    let responses = run_session(&input, &mut executor).await;
    assert_eq!(responses.len(), input.lines().count());
    assert!(executor.calls.is_empty());
    for response in &responses[1..] {
        assert_eq!(response["error"]["code"], -32602);
        assert!(!response.to_string().contains("PRIVATE"));
    }
}

#[tokio::test]
async fn speech_dry_run_uses_real_preparation_without_app_or_reply_content() {
    let mut executor = ProductionExecutor::without_context_for_tests();
    let input = initialize_line(1)
        + &tool_call_line(
            2,
            SPEAK_TOOL,
            json!({
                "text":"**Done.** PRIVATE\n```rs\nPRIVATE\n```","voice":"Samantha","rate":90,"max_chars":5,"dry_run":true
            }),
        )
        + &tool_call_line(
            3,
            SPEAK_TOOL,
            json!({"text":"a".repeat(1048576),"rate":400,"dry_run":true}),
        );
    let responses = run_session(&input, &mut executor).await;
    assert_eq!(responses.len(), 3);
    assert!(!executor.app_was_initialized());
    assert_eq!(responses[1]["result"]["isError"], false);
    let mut status = payload(&responses[1]);
    assert!(status["duration_ms"].is_u64());
    status.as_object_mut().unwrap().remove("duration_ms");
    assert_eq!(
        status,
        json!({"spoken":false,"char_count":5,"code_blocks_omitted":1,"truncated":true})
    );
    assert_eq!(payload(&responses[2])["char_count"], 2000);
    assert!(!json!(responses).to_string().contains("PRIVATE"));
}

struct PolishExecutor {
    licensed: bool,
    runs: usize,
}

impl ToolExecutor for PolishExecutor {
    fn call<'a>(
        &'a mut self,
        call: ValidatedToolCall,
    ) -> Pin<Box<dyn Future<Output = ToolExecution> + 'a>> {
        Box::pin(async move {
            let ValidatedToolCall::Polish(args) = call else {
                panic!("expected Polish")
            };
            let license = if self.licensed {
                Ok(())
            } else {
                crate::cli::cli_license_decision(&Err("PRIVATE".into())).map_err(str::to_owned)
            };
            let result = licensed_polish(license, args, |text, options, terms| {
                self.runs += 1;
                async move {
                    assert!(options.reference_input.is_none());
                    let (output, outcome) = if terms.is_empty() {
                        (text, PolishOutcome::Skipped)
                    } else {
                        assert!(terms.contains(&"VoiceTyprKit".to_string()));
                        assert_eq!(options.language.as_deref(), Some("en"));
                        assert!(matches!(
                            options.app_category,
                            Some(crate::ai::polish_cli::Category::Email)
                        ));
                        ("Hello.".into(), PolishOutcome::Polished)
                    };
                    Ok(PolishOutput {
                        output,
                        outcome,
                        fallback_reason: Some("PRIVATE".into()),
                        provider: "example".into(),
                        model: "example-model".into(),
                        timings_ms: Default::default(),
                    })
                }
            })
            .await;
            match result {
                Ok(value) => ToolExecution::Success(value),
                Err(message) => ToolExecution::RuntimeError(message),
            }
        })
    }

    fn shutdown<'a>(&'a mut self) -> Pin<Box<dyn Future<Output = ()> + 'a>> {
        Box::pin(async {})
    }
}

#[tokio::test]
async fn polish_checks_license_before_project_access_and_redacts_errors() {
    let input = initialize_line(1)
        + &tool_call_line(
            2,
            POLISH_TOOL,
            json!({"text":"PRIVATE","project_root":"/missing/PRIVATE"}),
        );
    for (licensed, expected) in [(false, "license"), (true, "project_root")] {
        let mut executor = PolishExecutor { licensed, runs: 0 };
        let responses = run_session(&input, &mut executor).await;
        assert_eq!(executor.runs, 0);
        assert_eq!(responses[1]["result"]["isError"], true);
        assert!(payload(&responses[1])["error"]
            .as_str()
            .unwrap()
            .contains(expected));
        assert!(!responses[1].to_string().contains("PRIVATE"));
    }
    let responses = run_session(&input, &mut ProductionExecutor::without_context_for_tests()).await;
    assert_eq!(
        payload(&responses[1]),
        json!({"error":"Could not initialize Polish"})
    );
}

#[tokio::test]
async fn polish_project_terms_and_metadata_are_per_request() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("package.json"),
        r#"{"name":"VoiceTyprKit"}"#,
    );
    let input = initialize_line(1)
        + &tool_call_line(
            2,
            POLISH_TOOL,
            json!({"text":"hello","language":"en","app_category":"email","project_root":dir.path()}),
        )
        + &tool_call_line(3, POLISH_TOOL, json!({"text":"  unchanged\n"}));
    let mut executor = PolishExecutor {
        licensed: true,
        runs: 0,
    };
    let responses = run_session(&input, &mut executor).await;
    assert_eq!(executor.runs, 2);
    assert_eq!(
        payload(&responses[1]),
        json!({"text":"Hello.","changed":true,"outcome":"polished","provider":"example","model":"example-model"})
    );
    let skipped = payload(&responses[2]);
    assert_eq!(skipped["text"], "  unchanged\n");
    assert_eq!(skipped["changed"], false);
    assert_eq!(skipped["outcome"], "skipped");
}

#[tokio::test]
async fn escaped_speech_fits_transport_and_oversized_frames_do_not_desync() {
    use crate::mcp::protocol::MAX_LINE_BYTES;
    let escaped = tool_call_line(2, SPEAK_TOOL, json!({"text":"placeholder","dry_run":true}))
        .replace(
            "placeholder",
            &"\\u0061".repeat(crate::speech_out::MAX_INPUT_BYTES),
        );
    let input = initialize_line(1)
        + &escaped
        + &"x".repeat(MAX_LINE_BYTES + 1)
        + "\n"
        + &tool_call_line(3, POLISH_TOOL, json!({"text":"é".repeat(51200)}));
    let mut executor = FakeExecutor::new();
    let responses = run_session(&input, &mut executor).await;
    assert_eq!(responses.len(), 4);
    assert_eq!(responses[1]["result"]["isError"], false);
    assert_eq!(responses[2]["error"]["code"], -32600);
    assert_eq!(responses[3]["result"]["isError"], false);
    assert_eq!(executor.calls.len(), 2);
}
