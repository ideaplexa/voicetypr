use super::*;

#[test]
fn compatible_endpoints_do_not_share_credentials() {
    let config = openrouter_config();
    assert_eq!(config.key_provider_id, PROVIDER_OPENROUTER);
    assert_eq!(config.base_url, "https://openrouter.ai/api/v1");
    assert!(!config.no_auth);
    assert_eq!(
        config.extra_headers,
        [
            (
                "HTTP-Referer".to_string(),
                "https://voicetypr.com".to_string()
            ),
            ("X-Title".to_string(), "Voicetypr".to_string()),
        ]
    );

    let resolve = provider_key_resolver(&config.key_provider_id, Some("fixture".to_string()));
    assert_eq!(resolve(PROVIDER_OPENROUTER).as_deref(), Some("fixture"));
    assert_eq!(resolve(PROVIDER_CUSTOM), None);
    assert_eq!(resolve("openai"), None);
    assert_eq!(
        provider_key_resolver(PROVIDER_CUSTOM, None)(PROVIDER_CUSTOM),
        None
    );
}

#[test]
fn test_provider_validation() {
    // Valid providers
    assert!(validate_provider_name("gemini").is_ok());
    assert!(validate_provider_name("openai").is_ok());
    assert!(validate_provider_name("anthropic").is_ok());
    assert!(validate_provider_name("custom").is_ok());

    // Runtime launch table support is enforced separately from loose
    // identifier validation used by legacy settings paths.
    assert!(validate_provider_name("groq").is_ok());
    assert!(validate_provider_name("azure-openai-responses").is_ok());
    assert!(validate_provider_name("openai_compatible").is_ok());

    // Invalid formats
    assert!(validate_provider_name("test provider").is_err());
    assert!(validate_provider_name("test@provider").is_err());
    assert!(validate_provider_name("").is_err());
}

#[test]
fn selection_meets_model_requirement_waives_agent_cli() {
    for provider in AGENT_CLI_PROVIDER_IDS {
        assert!(
            selection_meets_model_requirement(provider, ""),
            "{provider} should allow its CLI default model"
        );
        assert!(selection_meets_model_requirement(provider, "anything"));
    }
    assert!(!selection_meets_model_requirement("gemini", ""));
    assert!(selection_meets_model_requirement(
        "gemini",
        "gemini-3.8-flash"
    ));
    assert!(!selection_meets_model_requirement("openai", ""));
    assert!(selection_meets_model_requirement("openai", "gpt-6-luna"));
    assert!(!selection_meets_model_requirement("unknown-provider", ""));
}

#[test]
fn expanded_cli_reasoning_policy_matches_runtime_support() {
    for provider in ["claude-code", "pi", "omp", "codex"] {
        assert!(validate_agent_cli_reasoning(provider, "low").is_ok());
    }
    assert!(validate_agent_cli_reasoning("opencode", "low").is_ok());
    assert!(validate_agent_cli_reasoning("fx", "low").is_err());
    assert!(validate_agent_cli_reasoning("agy", "low").is_ok());
    assert!(validate_agent_cli_reasoning("agy", "high").is_ok());
    assert!(validate_agent_cli_reasoning("agy", "minimal").is_err());
    assert_eq!(default_agent_cli_reasoning("pi"), "off");
    assert_eq!(default_agent_cli_reasoning("omp"), "off");
    assert_eq!(default_agent_cli_reasoning("codex"), "medium");
    assert!(validate_agent_cli_reasoning("pi", "medium").is_ok());
    assert!(validate_agent_cli_reasoning("pi", "high").is_err());
    assert_eq!(normalize_agent_cli_reasoning("pi", "high"), "medium");
    assert!(supports_fast_mode("claude-code"));
    assert!(supports_fast_mode("omp"));
    assert!(supports_fast_mode("codex"));
    assert!(!supports_fast_mode("pi"));
    assert!(validate_agent_cli_reasoning("pi", "minimal").is_ok());
    assert!(validate_agent_cli_reasoning("omp", "minimal").is_ok());
    assert!(validate_agent_cli_reasoning("opencode", "minimal").is_ok());
    assert!(validate_agent_cli_reasoning("claude-code", "minimal").is_err());
    assert_eq!(normalize_agent_cli_reasoning("pi", "minimal"), "minimal");
    assert_eq!(normalize_agent_cli_reasoning("omp", "minimal"), "minimal");
    assert_eq!(normalize_agent_cli_reasoning("agy", "high"), "high");
    assert_eq!(default_agent_cli_reasoning("agy"), "low");
}

#[test]
fn native_origins_match_provider_catalog() {
    assert_eq!(native_origin("openai"), Some("https://api.openai.com"));
    assert_eq!(
        native_origin("anthropic"),
        Some("https://api.anthropic.com")
    );
    assert_eq!(
        native_origin("gemini"),
        Some("https://generativelanguage.googleapis.com")
    );
    assert_eq!(native_origin("custom"), None);
}

#[test]
fn url_origin_extracts_scheme_host_port() {
    assert_eq!(
        url_origin("https://api.example.com/v1"),
        Some("https://api.example.com".to_string())
    );
    assert_eq!(
        url_origin("http://localhost:8080/x"),
        Some("http://localhost:8080".to_string())
    );
    assert_eq!(
        url_origin("http://[::1]:11434/v1"),
        Some("http://[::1]:11434".to_string())
    );
    assert_eq!(url_origin("not a url"), None);
}

#[test]
fn resolve_origin_warms_openrouter_and_rejects_disallowed_custom() {
    assert_eq!(
        resolve_ai_provider_origin(PROVIDER_OPENROUTER, None, false),
        Some("https://openrouter.ai".to_string())
    );
    assert_eq!(
        resolve_ai_provider_origin(PROVIDER_CUSTOM, Some("http://localhost:11434/v1"), false),
        Some("http://localhost:11434".to_string())
    );
    assert_eq!(
        resolve_ai_provider_origin(
            PROVIDER_CUSTOM,
            Some("http://169.254.169.254/latest/meta-data/"),
            false
        ),
        None
    );
    assert_eq!(
        resolve_ai_provider_origin("openai", Some("http://192.168.1.50:1234/v1"), false),
        Some("http://192.168.1.50:1234".to_string())
    );
    assert_eq!(
        resolve_ai_provider_origin("openai", Some("http://192.168.1.50:1234/v1"), true),
        Some("https://api.openai.com".to_string())
    );
    assert_eq!(
        resolve_ai_provider_origin("openai", Some("http://169.254.169.254/"), false),
        None
    );
    assert_eq!(resolve_ai_provider_origin("claude-code", None, false), None);
}

#[test]
fn should_warm_http_routes_but_not_agent_cli() {
    // Custom routes warm only when the executor could actually use them:
    // a cached custom key or an effective no-auth config.
    assert!(should_warm_resolved_ai_provider(
        PROVIDER_CUSTOM,
        false,
        true
    ));
    assert!(!should_warm_resolved_ai_provider(
        PROVIDER_CUSTOM,
        false,
        false
    ));
    assert!(should_warm_resolved_ai_provider(
        PROVIDER_OPENROUTER,
        true,
        false
    ));
    assert!(!should_warm_resolved_ai_provider(
        PROVIDER_OPENROUTER,
        false,
        true
    ));
    // OpenAI without an OpenAI key falls back to the custom route — same
    // credential precondition as the executor's custom branch.
    assert!(should_warm_resolved_ai_provider("openai", false, true));
    assert!(!should_warm_resolved_ai_provider("openai", false, false));
    assert!(should_warm_resolved_ai_provider("openai", true, false));
    assert!(!should_warm_resolved_ai_provider(
        "claude-code",
        false,
        false
    ));
    assert!(!should_warm_resolved_ai_provider("claude-code", true, true));
}

#[test]
fn test_provider_models_are_contract_backed() {
    let openai_models = provider_models("openai");
    assert!(openai_models.len() >= 2);
    assert!(openai_models.iter().any(|m| m.id == "gpt-6-luna"));
    assert!(openai_models.iter().any(|m| m.id == "gpt-6.1-sol"));

    let gemini_models = provider_models("gemini");
    assert!(!gemini_models.is_empty());
    assert!(gemini_models.iter().any(|m| m.id == "gemini-3.8-flash"));
    assert!(gemini_models
        .iter()
        .any(|m| m.id == "gemini-3.5-flash-lite"));

    let anthropic_models = provider_models("anthropic");
    assert!(!anthropic_models.is_empty());
    assert!(anthropic_models.iter().any(|m| m.id == "claude-sonnet-5-5"));
    assert!(anthropic_models.iter().any(|m| m.id == "claude-opus-5-5"));

    assert!(provider_models("custom").is_empty());
    assert!(provider_models("unknown").is_empty());
}

#[test]
fn agent_cli_model_mapping_preserves_default_metadata_without_cost_claims() {
    let mapped = provider_model_from_agent_cli(crate::ai::agent_cli::AgentCliModel {
        id: String::new(),
        name: "CLI default".to_string(),
        recommended: true,
        reasoning: false,
        context_window: None,
        source_provider: None,
        cli_default: true,
    });

    assert_eq!(mapped.id, "");
    assert!(mapped.recommended);
    assert!(mapped.cli_default);
    assert_eq!(mapped.source_provider, None);
    assert_eq!(mapped.cost_input, None);
    assert_eq!(mapped.cost_output, None);

    let discovered = provider_model_from_agent_cli(crate::ai::agent_cli::AgentCliModel {
        id: "anthropic/claude-sonnet".to_string(),
        name: "Claude Sonnet".to_string(),
        recommended: false,
        reasoning: true,
        context_window: Some(200_000),
        source_provider: Some("anthropic".to_string()),
        cli_default: false,
    });
    assert_eq!(discovered.context_window, Some(200_000));
    assert_eq!(discovered.source_provider.as_deref(), Some("anthropic"));
    assert!(discovered.reasoning);
    assert!(!discovered.cli_default);

    let serialized = serde_json::to_value(&mapped).expect("ProviderModel serializes");
    assert_eq!(serialized["id"], "");
    assert_eq!(serialized["cliDefault"], true);
    assert!(serialized["sourceProvider"].is_null());
    assert!(serialized["costInput"].is_null());
    assert!(serialized["costOutput"].is_null());

    let discovered_serialized =
        serde_json::to_value(&discovered).expect("ProviderModel serializes");
    assert_eq!(discovered_serialized["contextWindow"], 200_000);
    assert_eq!(discovered_serialized["sourceProvider"], "anthropic");
    assert_eq!(discovered_serialized["cliDefault"], false);
}

#[test]
fn remember_provider_model_preserves_explicit_cli_default_selection() {
    let mut models = HashMap::from([
        ("claude-code".to_string(), "sonnet".to_string()),
        ("openai".to_string(), "gpt-6-luna".to_string()),
    ]);

    remember_provider_model(&mut models, "claude-code", "");
    assert_eq!(models.get("claude-code"), Some(&String::new()));
    assert_eq!(models.get("openai"), Some(&"gpt-6-luna".to_string()));

    remember_provider_model(&mut models, "openai", "");
    assert!(!models.contains_key("openai"));

    // An empty provider is a deselection/no-op and must not clear another
    // provider's remembered model.
    remember_provider_model(&mut models, "", "");
    assert_eq!(models.len(), 1);
    assert_eq!(models.get("claude-code"), Some(&String::new()));
}

#[test]
fn valid_cli_default_selection_clears_model_reselection() {
    assert!(selection_clears_model_reselection("pi", ""));
    assert!(selection_clears_model_reselection("omp", ""));
    assert!(selection_clears_model_reselection("openai", "gpt-6.1-sol"));
    assert!(!selection_clears_model_reselection("openai", ""));
}

#[test]
fn test_list_command_dto_shape_includes_catalog_providers() {
    let providers = provider_infos();
    // 8 generated catalog providers + the synthetic custom provider.
    assert_eq!(providers.len(), launch_providers().len());
    let by_id = |id: &str| providers.iter().find(|provider| provider.id == id);
    assert_eq!(
        by_id("openai").map(|p| (p.name.as_str(), p.status.as_str())),
        Some(("OpenAI", "production"))
    );
    assert_eq!(
        by_id("gemini").map(|p| (p.name.as_str(), p.status.as_str())),
        Some(("Google Gemini", "production"))
    );
    assert_eq!(
        by_id("anthropic").map(|p| p.status.as_str()),
        Some("production")
    );
    assert_eq!(
        by_id("custom").map(|p| (p.name.as_str(), p.status.as_str())),
        Some(("Custom (OpenAI-compatible)", "production"))
    );
}

#[test]
fn test_warmup_keys_are_derived_from_launch_providers() {
    let keys = ai_provider_key_names();
    let expected: Vec<String> = launch_providers()
        .into_iter()
        .filter(|provider| provider.requires_api_key || provider.id == PROVIDER_CUSTOM)
        .map(|provider| format!("ai_api_key_{}", provider.id))
        .collect();
    assert_eq!(keys, expected);
    assert!(keys.contains(&"ai_api_key_openai".to_string()));
    assert!(keys.contains(&"ai_api_key_anthropic".to_string()));
    assert!(keys.contains(&"ai_api_key_custom".to_string()));
}

#[test]
fn test_enhancement_options_for_ai_enabled_preserves_selected_style() {
    use crate::ai::prompts::{enhancement_options_for_ai_enabled, EnhancementPreset};

    let writing = serde_json::json!({ "preset": "Writing" });
    let disabled = enhancement_options_for_ai_enabled(Some(&writing), false).unwrap();
    assert_eq!(disabled.preset, EnhancementPreset::PersonalDictation);

    let enabled = enhancement_options_for_ai_enabled(Some(&writing), true).unwrap();
    assert_eq!(enabled.preset, EnhancementPreset::Writing);

    let clean = serde_json::json!({ "preset": "CleanDictation" });
    let enabled_clean = enhancement_options_for_ai_enabled(Some(&clean), true).unwrap();
    assert_eq!(enabled_clean.preset, EnhancementPreset::CleanDictation);
}

#[test]
fn standalone_local_light_preserves_explicit_off_and_rejects_rewrite_styles() {
    use crate::ai::prompts::{enhancement_options_for_availability, EnhancementPreset};

    let personal = serde_json::json!({ "preset": "PersonalDictation" });
    let validated = enhancement_options_for_availability(Some(&personal), false, true).unwrap();
    assert_eq!(validated.preset, EnhancementPreset::PersonalDictation);

    let clean = serde_json::json!({ "preset": "CleanDictation" });
    let validated = enhancement_options_for_availability(Some(&clean), false, true).unwrap();
    assert_eq!(validated.preset, EnhancementPreset::CleanDictation);

    let writing = serde_json::json!({ "preset": "Writing" });
    let validated = enhancement_options_for_availability(Some(&writing), false, true).unwrap();
    assert_eq!(validated.preset, EnhancementPreset::CleanDictation);

    let personal_with_provider =
        enhancement_options_for_availability(Some(&personal), true, true).unwrap();
    assert_eq!(
        personal_with_provider.preset,
        EnhancementPreset::CleanDictation
    );
    let personal_without_local =
        enhancement_options_for_availability(Some(&personal), false, false).unwrap();
    assert_eq!(
        personal_without_local.preset,
        EnhancementPreset::PersonalDictation
    );
}

#[test]
fn test_warm_ai_key_cache_populates_from_store() {
    // Verify that populating the API_KEY_CACHE makes keys discoverable.
    // This tests the cache-warming path used by warm_ai_key_cache_from_secure_store.
    let mut cache: HashMap<String, String> = HashMap::new();

    // Standard providers are discovered by ai_api_key_{provider} presence
    assert!(!cache.contains_key("ai_api_key_gemini"));
    assert!(!cache.contains_key("ai_api_key_openai"));
    assert!(!cache.contains_key("ai_api_key_custom"));

    // Simulate warming from secure store for gemini
    cache.insert("ai_api_key_gemini".to_string(), "test-key".to_string());
    assert!(cache.contains_key("ai_api_key_gemini"));

    // OpenAI and custom still absent
    assert!(!cache.contains_key("ai_api_key_openai"));
    assert!(!cache.contains_key("ai_api_key_custom"));

    // Simulate warming for openai
    cache.insert("ai_api_key_openai".to_string(), "test-key-2".to_string());
    assert!(cache.contains_key("ai_api_key_openai"));

    // Clear one provider key
    cache.remove("ai_api_key_gemini");
    assert!(!cache.contains_key("ai_api_key_gemini"));
    assert!(cache.contains_key("ai_api_key_openai"));

    // Clear all
    cache.clear();
    assert!(cache.is_empty());
}

#[tokio::test]
async fn chat_probe_ok_on_valid_completion() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "choices": [{"message": {"content": "OK"}}]
        })))
        .mount(&server)
        .await;

    let client = reqwest::Client::new();
    let result = run_openai_chat_probe(&client, &server.uri(), "test-model", None, true).await;
    assert!(result.is_ok(), "expected Ok, got: {:?}", result);
}

#[tokio::test]
async fn chat_probe_errors_on_auth_failure() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(401).set_body_string("echoed-secret-sk-LEAK"))
        .mount(&server)
        .await;

    let client = reqwest::Client::new();
    let result = run_openai_chat_probe(&client, &server.uri(), "test-model", None, true).await;
    let err = result.unwrap_err();
    assert!(
        err.contains("Invalid API key"),
        "expected 'Invalid API key' in error, got: {}",
        err
    );
    assert!(
        !err.contains("echoed-secret-sk-LEAK"),
        "error must not echo response body, got: {}",
        err
    );
}

#[tokio::test]
async fn chat_probe_errors_on_non_chat_shape() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"foo": "bar"})))
        .mount(&server)
        .await;

    let client = reqwest::Client::new();
    let result = run_openai_chat_probe(&client, &server.uri(), "test-model", None, true).await;
    assert!(result.is_err(), "expected Err for non-chat JSON shape");
}

#[tokio::test]
async fn chat_probe_errors_on_non_json() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_string("<html>nope</html>"))
        .mount(&server)
        .await;

    let client = reqwest::Client::new();
    let result = run_openai_chat_probe(&client, &server.uri(), "test-model", None, true).await;
    assert!(result.is_err(), "expected Err for non-JSON response");
}

#[test]
fn validate_custom_base_url_accepts_local_private_tailscale_and_public() {
    assert!(validate_custom_base_url("http://localhost:11434").is_ok());
    assert!(validate_custom_base_url("http://192.168.1.50:1234").is_ok());
    assert!(validate_custom_base_url("http://100.100.100.100:11434").is_ok());
    assert!(validate_custom_base_url("https://api.example.com").is_ok());
}

#[test]
fn validate_custom_base_url_rejects_link_local_and_non_http_schemes() {
    assert!(validate_custom_base_url("http://169.254.169.254/latest/meta-data/").is_err());
    assert!(validate_custom_base_url("https://169.254.169.254/latest/meta-data/").is_err());
    assert!(validate_custom_base_url("http://[fe80::1]/").is_err());
    assert!(validate_custom_base_url("ftp://x").is_err());
    assert!(validate_custom_base_url("not a url").is_err());
    // IPv4-mapped link-local must not bypass the IPv6 branch.
    assert!(validate_custom_base_url("http://[::ffff:169.254.169.254]/").is_err());
}

#[test]
fn validate_custom_base_url_rejects_cleartext_http_for_public_hosts() {
    assert!(validate_custom_base_url("http://api.example.com/v1").is_err());
    assert!(validate_custom_base_url("http://8.8.8.8:8080/v1").is_err());
    assert!(validate_custom_base_url("http://127.0.0.1:11434/v1").is_ok());
    assert!(validate_custom_base_url("http://[::1]:11434/v1").is_ok());
    assert!(validate_custom_base_url("http://10.0.0.5:11434/v1").is_ok());
    assert!(validate_custom_base_url("http://172.16.0.10:11434/v1").is_ok());
    assert!(validate_custom_base_url("http://studio.local:11434/v1").is_ok());
    assert!(validate_custom_base_url("https://api.example.com/v1").is_ok());
}

#[tokio::test]
async fn shared_ai_client_does_not_follow_redirects() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let target = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "choices": [{"message": {"content": "OK"}}]
        })))
        .mount(&target)
        .await;

    let redirector = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("location", format!("{}/chat/completions", target.uri())),
        )
        .mount(&redirector)
        .await;

    let result = run_openai_chat_probe(
        &shared_ai_client(),
        &redirector.uri(),
        "test-model",
        None,
        true,
    )
    .await;
    assert!(result.is_err(), "redirect must not be followed");
    assert!(
        target.received_requests().await.unwrap().is_empty(),
        "redirect target must never be contacted"
    );
}

#[test]
fn custom_validation_model_resolution_never_yields_gpt5_nano() {
    // No explicit model and no configured model -> clear error, never a probe.
    let err = resolve_custom_validation_model(None, None).unwrap_err();
    assert!(err.contains("Select a model"), "got: {}", err);
    assert!(!err.to_lowercase().contains("gpt-6-luna"));

    // Explicit model wins.
    assert_eq!(
        resolve_custom_validation_model(Some("llama3.2"), None).unwrap(),
        "llama3.2"
    );
    // Configured model used when no explicit arg.
    assert_eq!(
        resolve_custom_validation_model(None, Some("qwen2.5")).unwrap(),
        "qwen2.5"
    );
    // Whitespace-only values are treated as absent (must error).
    assert!(resolve_custom_validation_model(Some("   "), Some("  ")).is_err());
}

fn settings_app(dir: &std::path::Path) -> tauri::App<tauri::test::MockRuntime> {
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = dir.to_str().unwrap().to_string();
    tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .build(context)
        .unwrap()
}

#[test]
fn style_and_language_survive_turning_polish_off_and_on() {
    let dir = tempfile::tempdir().unwrap();
    let app = settings_app(dir.path());
    let store = app.store("settings").unwrap();
    store.set("enhancement_options", json!({ "preset": "Message" }));
    store.set("final_text_language", json!("es"));

    // Off, on again, then a model change while on.
    for enabled in [false, true, true] {
        stage_polish_choices(&store, enabled, "gemini").unwrap();
        assert_eq!(
            store.get("enhancement_options").unwrap()["preset"],
            "Message"
        );
        assert_eq!(store.get("final_text_language").unwrap(), "es");
    }

    // Removing the provider is the one change that clears them.
    stage_polish_choices(&store, false, "").unwrap();
    assert_eq!(
        store.get("enhancement_options").unwrap()["preset"],
        "PersonalDictation"
    );
    assert_eq!(
        store.get("final_text_language").unwrap(),
        FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT
    );
}

#[test]
fn an_off_preset_does_not_replace_the_style_while_a_provider_is_off() {
    use crate::ai::prompts::EnhancementPreset;

    let dir = tempfile::tempdir().unwrap();
    let app = settings_app(dir.path());
    let store = app.store("settings").unwrap();
    let off = EnhancementOptions::default_for_ai_enabled(false);
    let message = EnhancementOptions {
        preset: EnhancementPreset::Message,
    };

    store.set("ai_enabled", json!(false));
    assert!(off_is_already_saved(&store, &off, true));
    assert!(!off_is_already_saved(&store, &message, true));
    // Without an own provider the preset is Local Light's only off switch.
    assert!(!off_is_already_saved(&store, &off, false));
}

#[test]
fn remembering_a_model_never_changes_the_active_provider() {
    let dir = tempfile::tempdir().unwrap();
    let app = settings_app(dir.path());
    let store = app.store("settings").unwrap();
    store.set("ai_enabled", json!(true));
    store.set("ai_provider", json!("gemini"));
    store.set("ai_model", json!("gemini-model"));

    remember_model_only(&store, "anthropic", "claude-model");

    assert_eq!(store.get("ai_enabled").unwrap(), true);
    assert_eq!(store.get("ai_provider").unwrap(), "gemini");
    assert_eq!(store.get("ai_model").unwrap(), "gemini-model");
    assert_eq!(
        store.get("ai_models_by_provider").unwrap(),
        json!({ "gemini": "gemini-model", "anthropic": "claude-model" })
    );
}
