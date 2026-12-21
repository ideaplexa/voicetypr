use super::super::catalog_refresh::{parse_omp_default_model, parse_pi_default_model};
use super::*;

/// MOI-1272: a model-list CLI that exits on stdin EOF, as pi does, is
/// killed while its stdin is still open, so its cleanup never races its
/// own exit (macOS refuses to signal a group of unreaped zombies).
#[cfg(unix)]
#[tokio::test]
async fn a_model_list_cli_is_killed_before_its_stdin_closes() {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "exec cat >/dev/null"]);
    command.stdin(Stdio::piped());
    let mut child = ProcessGroupGuard::new(command.group_spawn().unwrap());
    let stdin = child.inner().stdin.take().unwrap();

    let deadline = tokio::time::Instant::now() + MODEL_LIST_TIMEOUT;
    assert_eq!(
        terminate_model_list_child(&mut child, deadline, Some(stdin)).await,
        ModelListCleanupStatus::Complete
    );
}

#[test]
fn curated_claude_models_start_with_cli_default() {
    let models = curated_claude_models();
    assert_eq!(
        models
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>(),
        vec!["", "fable", "opus", "sonnet"]
    );
    assert_eq!(models[0].name, "Default");
    assert!(models[0].recommended);
    assert!(models[0].cli_default);
    assert!(models.iter().skip(1).all(|model| !model.recommended));
}

#[test]
fn cli_default_model_is_explicit_empty_selection() {
    let model = named_cli_default("Codex", Some("GPT-6.1 Sol"), Some("openai".to_string()));
    assert_eq!(model.id, "");
    assert_eq!(model.name, "Default");
    assert!(model.recommended);
    assert!(model.cli_default);
    assert_eq!(model.source_provider.as_deref(), Some("openai"));
}

#[test]
fn agent_cli_model_serializes_camel_case_metadata() {
    let model = AgentCliModel {
        id: "provider/model".to_string(),
        name: "Model".to_string(),
        recommended: false,
        reasoning: true,
        context_window: Some(12_345),
        source_provider: Some("provider".to_string()),
        cli_default: false,
    };
    let value = serde_json::to_value(model).unwrap();
    assert_eq!(value["contextWindow"], 12_345);
    assert_eq!(value["sourceProvider"], "provider");
    assert_eq!(value["cliDefault"], false);
    assert!(value.get("context_window").is_none());
    assert!(value.get("source_provider").is_none());
}

#[test]
fn model_discovery_uses_only_isolated_non_completion_commands() {
    assert_eq!(
        PI_MODEL_LIST_ARGV,
        &[
            "--mode",
            "rpc",
            "--no-tools",
            "--no-session",
            "--no-extensions",
            "--no-skills",
            "--no-prompt-templates",
            "--no-context-files",
        ][..]
    );
    assert_eq!(
        OMP_MODEL_LIST_ARGV,
        &["models", "--json", "--no-extensions"][..]
    );
    assert_eq!(
        PI_MODEL_LIST_REQUEST,
        b"{\"id\":\"voicetypr-state\",\"type\":\"get_state\"}\n{\"id\":\"voicetypr-models\",\"type\":\"get_available_models\"}\n"
    );
    assert_eq!(CODEX_MODEL_LIST_ARGV, &["debug", "models"][..]);
    assert_eq!(OPENCODE_MODEL_LIST_ARGV, &["models", "--pure"][..]);
    assert_eq!(OPENCODE_V2_MODEL_LIST_ARGV, &["models", "--standalone"][..]);
    assert_eq!(FX_MODEL_LIST_ARGV, &["models", "--json"][..]);
    assert_eq!(
        AGY_MODEL_LIST_ARGV,
        &["--output-format", "json", "models"][..]
    );
    assert!(!CODEX_MODEL_LIST_ARGV.contains(&"app-server"));
    assert!(!PI_MODEL_LIST_ARGV.contains(&"-p"));
    assert!(!OMP_MODEL_LIST_ARGV.contains(&"-p"));
    assert!(!String::from_utf8_lossy(PI_MODEL_LIST_REQUEST).contains("transcript"));
}

#[test]
fn parse_fx_models_preserves_exact_ids_and_catalog_metadata() {
    let payload = br#"{"kind":"models","count":2,"shown_count":2,"more_count":0,"private_models_hidden":false,"ids":["openai/gpt-5.3-codex","zai/glm-5"],"models":[{"id":"openai/gpt-5.3-codex","name":"GPT-5.3 Codex","efforts":["low","high"],"fast":true,"ultrafast":false}]}"#;
    let models = parse_fx_models(payload).unwrap();
    assert_eq!(models.len(), 3);
    assert_eq!(models[0].id, "");
    assert_eq!(models[0].name, "Default");
    assert!(models[0].cli_default);
    assert!(models[0].recommended);
    assert_eq!(models[1].id, "openai/gpt-5.3-codex");
    assert_eq!(models[1].name, "GPT-5.3 Codex");
    assert_eq!(models[1].source_provider.as_deref(), Some("openai"));
    assert!(models[1].reasoning);
    assert_eq!(models[2].id, "zai/glm-5");
    assert_eq!(models[2].name, "GLM 5");
    assert_eq!(models[2].source_provider.as_deref(), Some("zai"));
    assert!(!models[2].reasoning);
}

#[test]
fn parse_fx_models_rejects_missing_empty_and_error_payloads() {
    for payload in [
        b"" as &[u8],
        b"not json",
        br#"{"kind":"models"}"#,
        br#"{"kind":"models","ids":[]}"#,
    ] {
        assert!(parse_fx_models(payload).is_err());
    }
    let auth = parse_fx_models(
        br#"{"kind":"models","error":"could not list models: AuthenticationRejected","code":"AuthenticationRejected"}"#,
    )
    .expect_err("auth failure");
    assert_eq!(
        auth.error,
        AiProviderError::CliAuthRequired("fx login"),
        "fx auth failures must stay typed"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn fx_model_error_json_survives_its_documented_nonzero_exit() {
    let directory = tempfile::TempDir::new().unwrap();
    let binary = directory.path().join("fx");
    std::fs::write(
        &binary,
        "#!/bin/sh\n[ \"$1\" = models ] && [ \"$2\" = --json ] || exit 9\nprintf '%s\\n' '{\"kind\":\"models\",\"error\":\"could not list models: AuthenticationRejected\",\"code\":\"AuthenticationRejected\"}'\nexit 1\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = std::fs::metadata(&binary).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&binary, permissions).unwrap();

    let payload = run_model_list_command(&binary, FX_MODEL_LIST_ARGV, &[], true)
        .await
        .unwrap();
    let error = parse_fx_models(&payload).expect_err("auth failure");
    assert_eq!(
        error.error,
        AiProviderError::CliAuthRequired("fx login"),
        "fx auth failures must stay typed"
    );

    let hidden = run_model_list_command(&binary, FX_MODEL_LIST_ARGV, &[], false)
        .await
        .expect_err("ordinary CLIs keep nonzero output hidden");
    match hidden.error {
        AiProviderError::AgentCli(message) => {
            assert_eq!(message, "The CLI could not list models.");
        }
        other => panic!("expected generic nonzero failure, got {other:?}"),
    }
}

#[test]
fn parse_pi_models_matches_response_id_and_preserves_metadata() {
    let payload = br#"{"id":"other","data":{"models":[{"provider":"wrong","id":"wrong"}]}}
{"id":"voicetypr-models","type":"response","data":{"models":[{"provider":"anthropic","id":"claude-sonnet","name":"Sonnet","contextWindow":200000,"reasoning":true}]}}"#;
    let models = parse_pi_models(payload).unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "anthropic/claude-sonnet");
    assert_eq!(models[0].name, "Sonnet");
    assert_eq!(models[0].source_provider.as_deref(), Some("anthropic"));
    assert_eq!(models[0].context_window, Some(200_000));
    assert!(models[0].reasoning);
    assert!(!models[0].cli_default);
}

#[test]
fn parse_pi_models_rejects_nonmatching_malformed_and_empty_payloads() {
    for payload in [
        br#"{"id":"not-voicetypr-models","data":{"models":[]}}"# as &[u8],
        b"not json",
        b"",
        br#"{"id":"voicetypr-models","data":{}}"#,
    ] {
        assert!(
            parse_pi_models(payload).is_err(),
            "payload should be rejected: {:?}",
            String::from_utf8_lossy(payload)
        );
    }
    let empty_models = br#"{"id":"voicetypr-models","data":{"models":[]}}"#;
    assert!(parse_pi_models(empty_models).unwrap().is_empty());
}

#[test]
fn parse_omp_models_preserves_exact_selector_and_metadata() {
    let payload = br#"{"models":[{"provider":"openai","id":"gpt-4o","selector":"openai/gpt-4o@2024-11-20","name":"GPT-4o","context":128000,"reasoning":false}]}"#;
    let models = parse_omp_models(payload).unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "openai/gpt-4o@2024-11-20");
    assert_eq!(models[0].source_provider.as_deref(), Some("openai"));
    assert_eq!(models[0].name, "GPT-4o");
    assert_eq!(models[0].context_window, Some(128_000));
    assert!(!models[0].reasoning);
}

#[test]
fn parse_omp_models_rejects_malformed_and_empty_payloads() {
    assert!(parse_omp_models(b"").is_err());
    assert!(parse_omp_models(b"not json").is_err());
    assert!(parse_omp_models(br#"{}"#).is_err());
    assert!(parse_omp_models(br#"{"models":[]}"#).unwrap().is_empty());
}

#[test]
fn discovery_parsers_preserve_defaults_and_selectable_models() {
    let pi = br#"{"id":"voicetypr-state","data":{"model":{"provider":"openai-codex","id":"gpt-6.1-sol","name":"GPT-6.1 Sol"}}}"#;
    assert_eq!(parse_pi_default_model(pi).unwrap().name, "Default");

    let omp_models = parse_omp_models(
        br#"{"models":[{"provider":"openai-codex","selector":"openai-codex/gpt-6.1-sol","name":"GPT-6.1 Sol"}]}"#,
    )
    .unwrap();
    let omp_default = parse_omp_default_model(
        br#"{"value":{"default":"openai-codex/gpt-6.1-sol:high"}}"#,
        &omp_models,
    )
    .unwrap();
    assert_eq!(omp_default.name, "Default");

    let codex = parse_codex_models(
        br#"{"models":[{"slug":"gpt-6-luna","display_name":"GPT-6-Luna","visibility":"list","priority":4,"supported_reasoning_levels":[{"effort":"low"}]},{"slug":"gpt-reserve","display_name":"GPT-Reserve","visibility":"hide","priority":4,"supported_reasoning_levels":[{"effort":"low"}]},{"slug":"gpt-6.1-sol","display_name":"GPT-6.1-Sol","visibility":"list","priority":1,"supported_reasoning_levels":[{"effort":"low"},{"effort":"high"}]}]}"#,
    )
    .unwrap();
    assert_eq!(codex[0].name, "Default");
    assert!(codex[0].cli_default);
    let codex_ids: Vec<&str> = codex[1..].iter().map(|model| model.id.as_str()).collect();
    assert_eq!(codex_ids, ["gpt-6.1-sol", "gpt-6-luna"]);
    assert_eq!(codex[1].name, "GPT-6.1-Sol");
    assert!(codex[1].reasoning);

    let selectors =
        parse_selector_models(b"openai/gpt-6.1-sol\nanthropic/claude-sonnet-5\n").unwrap();
    assert_eq!(selectors[0].name, "GPT 6.1 Sol");
    assert_eq!(selectors[0].source_provider.as_deref(), Some("openai"));

    assert_eq!(
        parse_configured_model(br#"{"model":"openai/gpt-6.1-sol"}"#).as_deref(),
        Some("openai/gpt-6.1-sol")
    );
    assert_eq!(
        parse_configured_model(
            br#"[{"type":"document","path":"a","info":{"model":"openai/gpt-6"}},{"type":"document","path":"b","info":{"model":"zai/glm-5"}},{"type":"directory","path":"c"}]"#
        )
        .as_deref(),
        Some("zai/glm-5")
    );
}

#[test]
fn discovery_parsers_reject_missing_model_contracts() {
    assert!(parse_pi_default_model(b"{}").is_err());
    assert!(parse_codex_models(b"{}").is_err());
    assert!(parse_selector_models(b"not-a-selector\n").is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn model_list_cleanup_completes_when_the_cli_already_exited() {
    let mut command = Command::new("/bin/sh");
    command.arg("-c").arg("exit 0");
    let mut child = ProcessGroupGuard::new(command.group_spawn().expect("spawn"));
    let pid = libc::id_t::try_from(child.inner().id().expect("pid")).expect("pid fits");
    // Leave the exited CLI unreaped, as it is when it quits on stdin EOF just
    // before the kill; macOS then refuses the group kill with EPERM.
    let exited = tokio::task::spawn_blocking(move || {
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // SAFETY: WNOWAIT observes the exit without reaping the child.
        unsafe { libc::waitid(libc::P_PID, pid, &mut info, libc::WEXITED | libc::WNOWAIT) }
    })
    .await
    .expect("waitid task");
    assert_eq!(exited, 0, "waitid failed");

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    assert_eq!(
        terminate_model_list_child(&mut child, deadline, None).await,
        ModelListCleanupStatus::Complete
    );
}

/// Live model-listing smokes are intentionally ignored: they require the
/// corresponding CLI to be installed. They call only the public
/// `list_models` API — no model completion, transcript, or session
/// persistence.
#[tokio::test]
#[ignore = "requires pi CLI installed + authenticated; no completion request; run with cargo test agent_cli -- --ignored"]
async fn real_pi_model_listing_smoke() {
    let models = list_models(PROVIDER_PI)
        .await
        .expect("pi model listing should succeed locally");
    let default = models
        .first()
        .expect("pi model listing must include the CLI default entry");
    assert_eq!(default.id, "");
    assert_eq!(default.name, "Default");
    assert!(default.cli_default);
    assert!(default.recommended);
    assert!(default.source_provider.is_some());

    let discovered = models.iter().skip(1).find(|model| {
        !model.id.is_empty()
            && model
                .source_provider
                .as_deref()
                .is_some_and(|provider| !provider.is_empty())
    });
    assert!(
        discovered.is_some(),
        "pi listing must include a discovered model with a nonempty id and source provider; got {models:?}"
    );
}

#[tokio::test]
#[ignore = "requires omp CLI installed + authenticated; no completion request; run with cargo test agent_cli -- --ignored"]
async fn real_omp_model_listing_smoke() {
    let models = list_models(PROVIDER_OMP)
        .await
        .expect("omp model listing should succeed locally");
    let default = models
        .first()
        .expect("omp model listing must include the CLI default entry");
    assert_eq!(default.id, "");
    assert_eq!(default.name, "Default");
    assert!(default.cli_default);
    assert!(default.recommended);
    assert!(default.source_provider.is_some());

    // Omp model IDs are the exact selectors accepted by `omp --model`,
    // including any provider/version suffixes; never reconstruct them from
    // separate provider/id fields.
    let selectors = models
        .iter()
        .skip(1)
        .map(|model| model.id.as_str())
        .collect::<Vec<_>>();
    assert!(
        !selectors.is_empty(),
        "omp listing must include at least one discovered exact selector; got {models:?}"
    );
    assert!(
        selectors.iter().all(|selector| !selector.trim().is_empty()),
        "omp listing returned an empty exact selector: {selectors:?}"
    );
}

#[tokio::test]
#[ignore = "requires VOICETYPR_AGENT_CLI_PROVIDERS plus installed CLIs; no completion request"]
async fn real_configured_agent_cli_model_listing() {
    let providers = std::env::var("VOICETYPR_AGENT_CLI_PROVIDERS")
        .expect("set VOICETYPR_AGENT_CLI_PROVIDERS to comma-separated provider ids");
    for provider in providers
        .split(',')
        .map(str::trim)
        .filter(|provider| !provider.is_empty())
    {
        let models = list_models(provider)
            .await
            .unwrap_or_else(|error| panic!("{provider} model listing failed: {error:?}"));
        let default = models
            .first()
            .unwrap_or_else(|| panic!("{provider} returned no default model"));
        assert_eq!(default.id, "");
        assert!(default.cli_default);
        assert!(default.recommended);
        assert_ne!(default.name, "CLI default");
        if matches!(provider, PROVIDER_PI | PROVIDER_OMP | PROVIDER_OPENCODE) {
            assert!(
                models.len() > 1,
                "{provider} should expose selectable models: {models:?}"
            );
        }
    }
}

#[test]
fn parse_agy_models_reads_machine_envelope_and_prepends_default() {
    let payload = br#"{"conversation_id":"","status":"SUCCESS","response":"","duration_seconds":0,"num_turns":0,"command":{"name":"models","data":{"models":[{"id":"gemini-3.6-flash-high","label":"Gemini 3.6 Flash (High)"},{"id":"claude-sonnet-5-5-max","label":"Claude Sonnet 5.5 (Max)"}]}},"usage":{"input_tokens":0,"output_tokens":0,"thinking_tokens":0,"cache_read_tokens":0,"total_tokens":0}}"#;
    let models = parse_agy_models(payload).unwrap();
    assert_eq!(models.len(), 3);
    assert_eq!(models[0].id, "");
    assert_eq!(models[0].name, "Default");
    assert!(models[0].recommended);
    assert!(models[0].cli_default);
    assert_eq!(models[1].id, "gemini-3.6-flash-high");
    assert_eq!(models[1].name, "Gemini 3.6 Flash (High)");
    assert!(models[1].reasoning);
    assert_eq!(models[2].id, "claude-sonnet-5-5-max");
    assert_eq!(models[2].name, "Claude Sonnet 5.5 (Max)");
}

#[test]
fn parse_agy_models_accepts_tabular_fallback_and_rejects_noise_or_empty_output() {
    let payload = "⠋ Fetching available models...
gemini-3.6-flash-high	Gemini 3.6 Flash (High)
claude-sonnet-5-5-max  Claude Sonnet 5.5 (Max)
"
    .as_bytes();
    let models = parse_agy_models(payload).unwrap();
    assert_eq!(
        models
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>(),
        vec!["", "gemini-3.6-flash-high", "claude-sonnet-5-5-max"]
    );
    assert_eq!(models[1].name, "Gemini 3.6 Flash (High)");
    assert_eq!(models[2].name, "Claude Sonnet 5.5 (Max)");

    for payload in [
        b"" as &[u8],
        b"not a model list",
        br#"{"status":"SUCCESS","response":"x"}"#,
        b"Available models:
",
    ] {
        assert!(parse_agy_models(payload).is_err());
    }
}

#[test]
fn parse_agy_models_maps_auth_and_invalid_model_machine_errors_safely() {
    let auth = parse_agy_models(
        br#"{"status":"ERROR","error":"authentication required: run agy login","command":{"name":"models","data":{}}}"#,
    )
    .expect_err("auth failure");
    assert_eq!(auth.error, AiProviderError::CliAuthRequired("agy login"));

    let plain_auth = parse_agy_models(b"Please sign in with agy login before listing models.")
        .expect_err("plain auth failure");
    assert_eq!(
        plain_auth.error,
        AiProviderError::CliAuthRequired("agy login")
    );

    let invalid = parse_agy_models(
        br#"{"status":"ERROR","error":"invalid model selection: model private is not recognized as a known model"}"#,
    )
    .expect_err("invalid model failure");
    assert_eq!(invalid.error, AiProviderError::InvalidModel);
}

#[cfg(unix)]
#[tokio::test]
async fn agy_model_error_envelope_survives_its_documented_nonzero_exit() {
    let directory = tempfile::TempDir::new().unwrap();
    let binary = directory.path().join("agy");
    std::fs::write(
        &binary,
        r#"#!/bin/sh
[ "$1" = --output-format ] && [ "$2" = json ] && [ "$3" = models ] || exit 9
printf '%s\n' '{"status":"ERROR","error":"authentication required: run agy login"}'
exit 1
"#,
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = std::fs::metadata(&binary).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&binary, permissions).unwrap();

    let payload = run_model_list_command_with_auth_hint(
        &binary,
        AGY_MODEL_LIST_ARGV,
        &[],
        true,
        Some("agy login"),
    )
    .await
    .unwrap();
    let error = parse_agy_models(&payload).expect_err("auth failure");
    assert_eq!(error.error, AiProviderError::CliAuthRequired("agy login"));
}

#[test]
fn pi_model_list_auth_failure_uses_curated_login_command() {
    let error =
        parse_pi_models(br#"{"id":"voicetypr-models","type":"error","error":{"message":"authentication required"}}"#)
            .unwrap_err();
    assert_eq!(
        error.error,
        AiProviderError::CliAuthRequired("pi auth login <provider>")
    );
}
