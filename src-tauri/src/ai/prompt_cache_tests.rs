use super::contract::AiPolishRequest;
use super::genai_runtime::{AiKeyResolver, GenaiRuntime};
use super::openai_compatible::OpenAiCompatibleRuntime;
use genai::adapter::AdapterKind;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use wiremock::matchers::{method, path_regex};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn polish_request(provider_id: &str, model_id: &str, prompt: &str) -> AiPolishRequest {
    AiPolishRequest {
        kind: Default::default(),
        max_output_tokens: None,
        provider_id: provider_id.to_string(),
        model_id: model_id.to_string(),
        reasoning_level: None,
        fast_mode: false,
        input_text: "um polished".to_string(),
        reference: None,
        indic: None,
        needs_output_language_transform: false,
        prompt: prompt.to_string(),
        timeout_ms: 1_000,
    }
}

fn key_resolver() -> AiKeyResolver {
    Arc::new(|_| Some("test-key".to_string()))
}

fn genai_runtime(server: &MockServer, provider_ids: &[&str]) -> GenaiRuntime {
    GenaiRuntime::with_endpoint_overrides(
        reqwest::Client::new(),
        key_resolver(),
        provider_ids
            .iter()
            .map(|provider_id| (provider_id.to_string(), server.uri()))
            .collect::<HashMap<_, _>>(),
    )
}

async fn mount_json(server: &MockServer, path: &'static str, body: Value) {
    Mock::given(method("POST"))
        .and(path_regex(path))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

fn anthropic_response(model: &str) -> Value {
    json!({
        "model": model,
        "content": [{ "type": "text", "text": "polished" }],
        "stop_reason": "end_turn",
        "usage": { "input_tokens": 12, "output_tokens": 2 }
    })
}

fn openai_response(model: &str) -> Value {
    json!({
        "id": "chatcmpl-test",
        "model": model,
        "choices": [{
            "message": { "role": "assistant", "content": "polished" },
            "finish_reason": "stop"
        }],
        "usage": { "prompt_tokens": 12, "completion_tokens": 2, "total_tokens": 14 }
    })
}

fn openai_responses_response(model: &str) -> Value {
    json!({
        "id": "resp_test",
        "model": model,
        "status": "completed",
        "output": [{
            "type": "message",
            "role": "assistant",
            "content": [{ "type": "output_text", "text": "polished" }]
        }],
        "usage": { "input_tokens": 12, "output_tokens": 2, "total_tokens": 14 }
    })
}

fn gemini_response() -> Value {
    json!({
        "candidates": [{
            "content": {
                "role": "model",
                "parts": [{ "text": "polished" }]
            },
            "finishReason": "STOP"
        }]
    })
}

async fn received_payloads(server: &MockServer) -> Vec<Value> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|request| serde_json::from_slice(&request.body).unwrap())
        .collect()
}

fn contains_key(value: &Value, key: &str) -> bool {
    match value {
        Value::Object(map) => {
            map.contains_key(key) || map.values().any(|value| contains_key(value, key))
        }
        Value::Array(values) => values.iter().any(|value| contains_key(value, key)),
        _ => false,
    }
}

fn assert_cache_fields_absent(payload: &Value) {
    for key in [
        "cache_control",
        "prompt_cache_key",
        "prompt_cache_retention",
    ] {
        assert!(
            !contains_key(payload, key),
            "{key} must not appear in {payload}"
        );
    }
}

fn assert_structured_ephemeral_system(payload: &Value, prompt: &str) {
    assert_eq!(
        payload["system"],
        json!([{
            "type": "text",
            "text": prompt,
            "cache_control": {"type": "ephemeral"},
        }])
    );
}

#[tokio::test]
async fn anthropic_raw_messages_marks_system_prompt_ephemeral() {
    let server = MockServer::start().await;
    mount_json(
        &server,
        r"^/messages$",
        anthropic_response("claude-haiku-5-5"),
    )
    .await;
    let runtime = genai_runtime(&server, &["anthropic"]);
    let prompt = "polish using zorpian-vocabulary-canary";

    let output = runtime
        .polish(
            &polish_request("anthropic", "claude-haiku-5-5", prompt),
            false,
        )
        .await
        .unwrap();

    assert_eq!(output, "polished");
    let payloads = received_payloads(&server).await;
    assert_eq!(payloads.len(), 1);
    assert_structured_ephemeral_system(&payloads[0], prompt);
    assert!(!contains_key(&payloads[0], "prompt_cache_key"));
    assert!(!contains_key(&payloads[0], "prompt_cache_retention"));
}

#[tokio::test]
async fn anthropic_genai_adapter_marks_system_prompt_ephemeral() {
    let server = MockServer::start().await;
    mount_json(
        &server,
        r"^/messages$",
        anthropic_response("claude-haiku-4-5"),
    )
    .await;
    let runtime = genai_runtime(&server, &["anthropic"]);
    let prompt = "polish using zorpian-vocabulary-canary";

    let output = runtime
        .polish(
            &polish_request("anthropic", "claude-haiku-4-5", prompt),
            false,
        )
        .await
        .unwrap();

    assert_eq!(output, "polished");
    let payloads = received_payloads(&server).await;
    assert_eq!(payloads.len(), 1);
    assert_structured_ephemeral_system(&payloads[0], prompt);
    assert!(!contains_key(&payloads[0], "prompt_cache_key"));
    assert!(!contains_key(&payloads[0], "prompt_cache_retention"));
}

#[tokio::test]
async fn openai_responses_sends_deterministic_privacy_safe_cache_key() {
    let server = MockServer::start().await;
    mount_json(
        &server,
        r"^/responses$",
        openai_responses_response("gpt-6-luna"),
    )
    .await;
    let runtime = genai_runtime(&server, &["openai"]);
    let prompt = "polish using zorpian-vocabulary-canary";
    let request = polish_request("openai", "gpt-6-luna", prompt);

    for _ in 0..2 {
        assert_eq!(runtime.polish(&request, false).await.unwrap(), "polished");
    }
    let changed = polish_request("openai", "gpt-6-luna", "polish using another-canary");
    assert_eq!(runtime.polish(&changed, false).await.unwrap(), "polished");

    let payloads = received_payloads(&server).await;
    assert_eq!(payloads.len(), 3);
    let keys = payloads
        .iter()
        .map(|payload| payload["prompt_cache_key"].as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    for (payload, key) in payloads.iter().zip(&keys) {
        assert!(!contains_key(payload, "prompt_cache_retention"));
        assert!(!contains_key(payload, "cache_control"));
        assert!(key.starts_with("voicetypr-polish-v1-"));
        assert_eq!(key.len(), "voicetypr-polish-v1-".len() + 16);
        assert!(!key.contains("zorpian-vocabulary-canary"));
        assert!(!key.contains(prompt));
    }
    assert_eq!(keys[0], "voicetypr-polish-v1-af55a1ee41c5d432");
    assert_eq!(keys[0], keys[1]);
    assert_eq!(keys[2], "voicetypr-polish-v1-56204c14f9f881d8");
    assert_ne!(keys[0], keys[2]);
}

#[tokio::test]
async fn openai_chat_completions_sends_cache_key_without_forcing_retention() {
    let server = MockServer::start().await;
    mount_json(&server, r"^/chat/completions$", openai_response("gpt-4o")).await;
    let runtime = genai_runtime(&server, &["openai"]);
    let prompt = "polish using zorpian-vocabulary-canary";

    let output = runtime
        .polish_with_adapter_for_test(
            &polish_request("openai", "gpt-4o", prompt),
            AdapterKind::OpenAI,
        )
        .await
        .unwrap();

    assert_eq!(output, "polished");
    let payloads = received_payloads(&server).await;
    assert_eq!(payloads.len(), 1);
    let payload = &payloads[0];
    let key = payload["prompt_cache_key"].as_str().unwrap();
    assert!(key.starts_with("voicetypr-polish-v1-"));
    assert_eq!(key, "voicetypr-polish-v1-af55a1ee41c5d432");
    assert!(!key.contains("zorpian-vocabulary-canary"));
    assert!(!contains_key(payload, "prompt_cache_retention"));
    assert!(!contains_key(payload, "cache_control"));
    assert_eq!(payload["messages"][0]["role"], "system");
    assert_eq!(payload["messages"][0]["content"], prompt);
}

#[tokio::test]
async fn gemini_requests_do_not_send_provider_specific_cache_fields() {
    let server = MockServer::start().await;
    mount_json(&server, r"^/models/.+:generateContent$", gemini_response()).await;
    let runtime = genai_runtime(&server, &["gemini"]);

    let output = runtime
        .polish(
            &polish_request(
                "gemini",
                "gemini-3.8-flash",
                "polish using zorpian-vocabulary-canary",
            ),
            false,
        )
        .await
        .unwrap();

    assert_eq!(output, "polished");
    let payloads = received_payloads(&server).await;
    assert_eq!(payloads.len(), 1);
    assert_cache_fields_absent(&payloads[0]);
}

#[tokio::test]
async fn custom_openai_compatible_requests_do_not_send_cache_fields() {
    let server = MockServer::start().await;
    mount_json(
        &server,
        r"^/chat/completions$",
        openai_response("custom-model"),
    )
    .await;
    let runtime = OpenAiCompatibleRuntime::new(
        reqwest::Client::new(),
        key_resolver(),
        server.uri(),
        true,
        "custom".to_string(),
        Vec::new(),
    );

    let output = runtime
        .polish(&polish_request(
            "custom",
            "custom-model",
            "polish using zorpian-vocabulary-canary",
        ))
        .await
        .unwrap();

    assert_eq!(output, "polished");
    let payloads = received_payloads(&server).await;
    assert_eq!(payloads.len(), 1);
    assert_cache_fields_absent(&payloads[0]);
}

#[tokio::test]
async fn empty_and_whitespace_prompts_omit_cache_directives_across_providers() {
    let server = MockServer::start().await;
    mount_json(
        &server,
        r"^/messages$",
        anthropic_response("claude-haiku-5-5"),
    )
    .await;
    mount_json(
        &server,
        r"^/responses$",
        openai_responses_response("gpt-6-luna"),
    )
    .await;
    let runtime = genai_runtime(&server, &["anthropic", "openai"]);

    for prompt in ["", "   \n\t "] {
        for (provider, model) in [
            ("anthropic", "claude-haiku-5-5"),
            ("anthropic", "claude-haiku-4-5"),
            ("openai", "gpt-6-luna"),
        ] {
            let output = runtime
                .polish(&polish_request(provider, model, prompt), false)
                .await
                .unwrap();
            assert_eq!(output, "polished");
        }
    }

    let payloads = received_payloads(&server).await;
    assert_eq!(payloads.len(), 6);
    for payload in &payloads {
        assert_cache_fields_absent(payload);
    }
}

#[tokio::test]
async fn openai_fast_mode_preserves_service_tier_and_prompt_cache_key() {
    let server = MockServer::start().await;
    mount_json(
        &server,
        r"^/responses$",
        openai_responses_response("gpt-6-luna"),
    )
    .await;
    let runtime = genai_runtime(&server, &["openai"]);
    let mut request = polish_request(
        "openai",
        "gpt-6-luna",
        "polish using zorpian-vocabulary-canary",
    );
    request.fast_mode = true;

    let output = runtime.polish(&request, false).await.unwrap();
    assert_eq!(output, "polished");

    let payloads = received_payloads(&server).await;
    assert_eq!(payloads.len(), 1);
    assert_eq!(payloads[0]["service_tier"], "fast");
    assert_eq!(
        payloads[0]["prompt_cache_key"],
        "voicetypr-polish-v1-af55a1ee41c5d432"
    );
    assert!(!contains_key(&payloads[0], "prompt_cache_retention"));
}
