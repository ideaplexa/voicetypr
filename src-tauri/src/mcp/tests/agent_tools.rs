use super::*;
use crate::mcp::tools::{tool_definitions, validate_tool_call};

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

#[derive(Default)]
struct WaitingSpeech {
    reaped: std::sync::Arc<tokio::sync::Notify>,
    shutdown: bool,
}

impl ToolExecutor for WaitingSpeech {
    fn call<'a>(
        &'a mut self,
        call: ValidatedToolCall,
    ) -> Pin<Box<dyn Future<Output = ToolExecution> + 'a>> {
        Box::pin(async move {
            let ValidatedToolCall::Speak(request) = call else {
                panic!("expected speech")
            };
            request.playback_handle().unwrap().cancelled().await;
            tokio::task::yield_now().await;
            self.reaped.notify_one();
            ToolExecution::RuntimeError("Interrupted".into())
        })
    }
    fn shutdown<'a>(&'a mut self) -> Pin<Box<dyn Future<Output = ()> + 'a>> {
        Box::pin(async move {
            self.shutdown = true;
        })
    }
}

#[tokio::test]
async fn speech_waits_for_cleanup_on_cancel_shutdown_and_disconnect() {
    use tokio::io::AsyncWriteExt;
    for stop in ["notifications/cancelled", "shutdown", ""] {
        let (mut client, stream) = tokio::io::duplex(2048);
        let mut reader = tokio::io::BufReader::new(stream);
        let input = initialize_line(1)
            + &tool_call_line(2, SPEAK_TOOL, json!({"text":"test"}))
            + &format!(
                "{}\n",
                json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":3}})
            );
        client.write_all(input.as_bytes()).await.unwrap();
        let mut executor = WaitingSpeech::default();
        let mut output = Vec::new();
        let reaped = executor.reaped.clone();
        let peer = async {
            // Cancellation for a different request must leave speech running.
            assert!(
                tokio::time::timeout(std::time::Duration::from_millis(20), reaped.notified())
                    .await
                    .is_err()
            );
            if stop.is_empty() {
                client.shutdown().await.unwrap();
            } else {
                let line = format!(
                    "{}\n",
                    json!({"jsonrpc":"2.0","method":stop,"params":{"requestId":2}})
                );
                client.write_all(line.as_bytes()).await.unwrap();
            }
            // Require cleanup while the transport is still open.
            reaped.notified().await;
            if stop == "notifications/cancelled" {
                client
                    .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"ping\"}\n")
                    .await
                    .unwrap();
                client.shutdown().await.unwrap();
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            let (result, ()) = tokio::join!(serve(&mut reader, &mut output, &mut executor), peer);
            result.unwrap();
        })
        .await
        .unwrap();
        assert!(executor.shutdown);
        let responses: Vec<Value> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(responses[1]["result"]["isError"], true);
        if stop == "notifications/cancelled" {
            assert_eq!(responses[2]["id"], 4);
        }
    }
}
