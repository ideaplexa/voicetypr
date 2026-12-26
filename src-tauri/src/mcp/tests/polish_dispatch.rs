use super::*;
use crate::{mcp::tools::polish_tool, secure_store};
use tauri_plugin_store::StoreExt;
use wiremock::{Mock, MockServer, ResponseTemplate};

struct Fixture {
    app: tauri::App<tauri::test::MockRuntime>,
    dir: tempfile::TempDir,
    licensed: bool,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut context = tauri::test::mock_context(tauri::test::noop_assets());
        context.config_mut().identifier = dir.path().to_str().unwrap().to_string();
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .build(context)
            .unwrap();
        assert_eq!(
            tauri_plugin_store::resolve_store_path(app.handle(), "settings").unwrap(),
            dir.path().join("settings")
        );
        Self {
            app,
            dir,
            licensed: true,
        }
    }

    fn settings(&self, enabled: bool, server: &MockServer) {
        write(
            &self.dir.path().join("settings"),
            &json!({
                "ai_enabled":enabled,"ai_provider":"custom","ai_model":"test-model",
                "ai_custom_no_auth":false,"ai_custom_base_url":server.uri(),
            })
            .to_string(),
        );
    }

    async fn request(&mut self, root: Option<&std::path::Path>) -> Value {
        let mut args = json!({"text":"please send the report tomorrow","language":"en","app_category":"email"});
        if let Some(root) = root {
            args["project_root"] = json!(root);
        }
        let input = initialize_line(1) + &tool_call_line(2, POLISH_TOOL, args);
        let responses = run_session(&input, self).await;
        serde_json::from_str(
            responses[1]["result"]["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap()
    }
}

impl ToolExecutor for Fixture {
    fn call<'a>(
        &'a mut self,
        call: ValidatedToolCall,
    ) -> Pin<Box<dyn Future<Output = ToolExecution> + 'a>> {
        Box::pin(async move {
            let ValidatedToolCall::Polish(args) = call else {
                panic!("expected Polish")
            };
            let license = async {
                if self.licensed {
                    Ok(())
                } else {
                    crate::cli::cli_license_decision(&Err("PRIVATE".into())).map_err(str::to_owned)
                }
            };
            match polish_tool(self.app.handle(), args, license).await {
                Ok(value) => ToolExecution::Success(value),
                Err(message) => ToolExecution::RuntimeError(message),
            }
        })
    }
    fn shutdown<'a>(&'a mut self) -> Pin<Box<dyn Future<Output = ()> + 'a>> {
        Box::pin(async {})
    }
}

async fn provider() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(wiremock::matchers::method("POST")).respond_with(ResponseTemplate::new(200).set_body_json(json!({
        "id":"completion","object":"chat.completion","created":1,"model":"test-model",
        "choices":[{"index":0,"finish_reason":"stop","message":{"role":"assistant","content":"Please send the report tomorrow."}}]
    }))).mount(&server).await;
    server
}

#[tokio::test]
async fn polish_checks_license_before_project_access_and_redacts_errors() {
    let mut fixture = Fixture::new();
    let missing = fixture.dir.path().join("PRIVATE");
    for (licensed, expected) in [(false, "license"), (true, "project_root")] {
        fixture.licensed = licensed;
        let result = fixture.request(Some(&missing)).await;
        assert!(result["error"].as_str().unwrap().contains(expected));
        assert!(!result.to_string().contains("PRIVATE"));
    }
    let input = initialize_line(1) + &tool_call_line(2, POLISH_TOOL, json!({"text":"PRIVATE"}));
    let responses = run_session(&input, &mut ProductionExecutor::without_context_for_tests()).await;
    assert!(!responses[1].to_string().contains("PRIVATE"));
    assert_eq!(responses[1]["result"]["isError"], true);
}

#[tokio::test]
#[serial_test::serial]
async fn polish_reloads_settings_and_credentials_between_real_http_calls() {
    secure_store::initialize_encryption_key().unwrap();
    let mut fixture = Fixture::new();
    let first = provider().await;
    let second = provider().await;
    let root = fixture.dir.path().to_owned();
    write(&root.join("package.json"), r#"{"name":"VoiceTyprKit"}"#);
    let key = "ai_api_key_custom";
    fixture.settings(false, &first);
    let skipped = fixture.request(None).await;
    assert_eq!(skipped["outcome"], "skipped");
    assert_eq!(skipped["changed"], false);
    fixture.settings(true, &first);
    assert!(fixture.request(None).await["error"].is_string());
    assert!(first.received_requests().await.unwrap().is_empty());
    secure_store::secure_set(fixture.app.handle(), key, "fixture-one").unwrap();
    let result = fixture.request(Some(&root)).await;
    assert_eq!(
        result,
        json!({"text":"Please send the report tomorrow.","changed":true,"outcome":"polished","provider":"custom","model":"test-model"})
    );
    let requests = first.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].headers["authorization"] == "Bearer fixture-one");
    assert!(String::from_utf8_lossy(&requests[0].body).contains("VoiceTyprKit"));

    fixture.settings(true, &second);
    secure_store::secure_set(fixture.app.handle(), key, "fixture-two").unwrap();
    assert_eq!(fixture.request(None).await["outcome"], "polished");
    let requests = second.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].headers["authorization"] == "Bearer fixture-two");
    assert!(!String::from_utf8_lossy(&requests[0].body).contains("VoiceTyprKit"));

    std::fs::remove_file(root.join("settings")).unwrap();
    assert_eq!(fixture.request(None).await["outcome"], "skipped");
    assert!(fixture
        .app
        .store("settings")
        .unwrap()
        .get("ai_enabled")
        .is_none());
    fixture.settings(true, &second);
    secure_store::secure_delete(fixture.app.handle(), key).unwrap();
    assert!(fixture.request(None).await["error"].is_string());
    assert!(!crate::commands::ai::ai_provider_has_key("custom"));
    write(&root.join(secure_store::SECURE_STORE_FILE), "PRIVATE");
    assert_eq!(
        fixture.request(None).await["error"],
        "Cannot read Polish credentials"
    );
    write(&root.join("settings"), "PRIVATE");
    assert_eq!(
        fixture.request(None).await["error"],
        "Cannot read Polish settings"
    );
    assert_eq!(second.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
#[serial_test::serial]
async fn endpoint_and_key_rotated_during_license_check_dispatch_only_to_new_route() {
    secure_store::initialize_encryption_key().unwrap();
    let fixture = Fixture::new();
    let first = provider().await;
    let second = provider().await;
    let app = fixture.app.handle();
    let key = "ai_api_key_custom";
    fixture.settings(true, &first);
    secure_store::secure_set(app, key, "fixture-one").unwrap();
    // Model an already-running session with A in memory.
    assert!(app.store("settings").unwrap().get("ai_custom_base_url") == Some(json!(first.uri())));
    let params = json!({"name": POLISH_TOOL,"arguments":{"text":"please send the report tomorrow","language":"en"}});
    let ValidatedToolCall::Polish(args) =
        crate::mcp::tools::validate_tool_call(params.as_object().unwrap()).unwrap()
    else {
        panic!("expected Polish")
    };
    let license = async {
        fixture.settings(true, &second);
        secure_store::secure_set(app, key, "fixture-two").unwrap();
        Ok(())
    };
    let result = polish_tool(app, args, license).await.unwrap();
    assert!(first.received_requests().await.unwrap().is_empty());
    let requests = second.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].headers["authorization"] == "Bearer fixture-two");
    assert_eq!(result["outcome"], "polished");
    secure_store::secure_delete(app, key).unwrap();
    crate::commands::ai::refresh_mcp_credentials(app, "custom").unwrap();
}
