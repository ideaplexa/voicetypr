//! Catalog-refresh selection guards and Claude aliases.
use super::models::{
    find_pi_response, humanize_cli_model_id, named_cli_default, parse_pi_models,
    pi_response_has_auth_required, strip_reasoning_suffix, AgentCliModel, PI_STATE_RESPONSE_ID,
};
use super::output::extract_json_payload;
use super::policy::{AgentCliSpec, PI_SPEC};
use crate::ai::error::{AiProviderError, MappedAiProviderError};
use crate::ai::providers::PROVIDER_CLAUDE_CODE;
use serde_json::Value;
use tokio::process::Command;

pub(super) fn apply_claude_effort_env(command: &mut Command, spec: &AgentCliSpec, argv: &[String]) {
    if spec.provider_id == PROVIDER_CLAUDE_CODE {
        // The inherited environment can outrank --effort. Override it for this
        // subprocess only, including the conservative help-probe fallback.
        let level = argv
            .windows(2)
            .find(|pair| pair[0] == "--effort")
            .map(|pair| pair[1].as_str())
            .unwrap_or("low");
        command.env("CLAUDE_CODE_EFFORT_LEVEL", level);
    }
}

/// Asked only when the CLI offers no default to use instead of the saved model.
pub(crate) const CHOOSE_LATEST_MODEL: &str = "Choose one of the latest models in Polish settings.";

/// The model to run: the saved one while the CLI still offers it, else the CLI's
/// own default. Without a usable default the user is asked to choose.
pub(super) fn resolve_discovered_selection(
    models: &[AgentCliModel],
    selected: &str,
) -> Result<String, MappedAiProviderError> {
    models
        .iter()
        .find(|model| model.id == selected)
        .or_else(|| models.iter().find(|model| model.cli_default))
        .map(|model| model.id.clone())
        .ok_or_else(|| {
            MappedAiProviderError::new(AiProviderError::AgentCli(CHOOSE_LATEST_MODEL.to_string()))
        })
}

pub(super) fn curated_claude_models() -> Vec<AgentCliModel> {
    let mut models = vec![named_cli_default("Claude", None, None)];
    models.extend(
        [
            ("fable", "Fable 5.1"),
            ("opus", "Opus 5.5"),
            ("sonnet", "Sonnet 5.5"),
        ]
        .into_iter()
        .map(|(id, name)| AgentCliModel {
            id: id.to_string(),
            name: name.to_string(),
            recommended: false,
            reasoning: false,
            context_window: None,
            source_provider: None,
            cli_default: false,
        }),
    );
    models
}

pub(super) fn parse_pi_default_model(
    stdout: &[u8],
) -> Result<AgentCliModel, MappedAiProviderError> {
    let value = find_pi_response(stdout, PI_STATE_RESPONSE_ID)
        .ok_or_else(|| MappedAiProviderError::new(AiProviderError::BadResponse))?;
    if pi_response_has_auth_required(&value) {
        return Err(MappedAiProviderError::new(
            AiProviderError::CliAuthRequired(PI_SPEC.login_command),
        ));
    }
    let model = value
        .get("data")
        .and_then(|data| data.get("model"))
        .ok_or_else(|| MappedAiProviderError::new(AiProviderError::BadResponse))?;
    let model_id = model
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.trim().is_empty())
        .ok_or_else(|| MappedAiProviderError::new(AiProviderError::BadResponse))?;
    if let Ok(available) = parse_pi_models(stdout) {
        let selector = format!(
            "{}/{}",
            model
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            model_id
        );
        if !available.iter().any(|model| model.id == selector) {
            return Err(MappedAiProviderError::new(AiProviderError::InvalidModel));
        }
    }
    let name = model
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| humanize_cli_model_id(model_id));
    let source_provider = model
        .get("provider")
        .and_then(Value::as_str)
        .filter(|provider| !provider.trim().is_empty())
        .map(str::to_string);
    Ok(named_cli_default("Pi", Some(&name), source_provider))
}

pub(super) fn parse_omp_default_model(
    stdout: &[u8],
    models: &[AgentCliModel],
) -> Result<AgentCliModel, MappedAiProviderError> {
    let text = String::from_utf8_lossy(stdout);
    let payload = extract_json_payload(&text).unwrap_or(text.trim());
    let value: Value = serde_json::from_str(payload)
        .map_err(|_| MappedAiProviderError::new(AiProviderError::BadResponse))?;
    let configured = value
        .get("value")
        .and_then(|roles| roles.get("default"))
        .and_then(Value::as_str)
        .filter(|model| !model.trim().is_empty())
        .ok_or_else(|| MappedAiProviderError::new(AiProviderError::BadResponse))?;
    let selector = strip_reasoning_suffix(configured);
    let matched = models.iter().find(|model| model.id == selector);
    if matched.is_none() {
        return Err(MappedAiProviderError::new(AiProviderError::InvalidModel));
    }
    let name = matched
        .map(|model| model.name.clone())
        .unwrap_or_else(|| humanize_cli_model_id(selector));
    let source_provider = matched
        .and_then(|model| model.source_provider.clone())
        .or_else(|| {
            selector
                .split_once('/')
                .map(|(provider, _)| provider.to_string())
        });
    Ok(named_cli_default("oh-my-pi", Some(&name), source_provider))
}

#[cfg(test)]
mod tests {
    use super::super::policy::{
        cold_argv_for_model, cold_argv_for_model_with_reasoning, ClaudeCapabilities,
        CLAUDE_CODE_SPEC,
    };
    #[cfg(unix)]
    use super::super::{
        invalidate_polish_capabilities, model_cache, models::MODEL_DISCOVERY_PERMIT,
        policy::OMP_SPEC,
    };
    use super::*;
    #[cfg(unix)]
    use crate::ai::providers::PROVIDER_OMP;
    #[cfg(unix)]
    use tempfile::TempDir;

    #[test]
    fn claude_effort_overrides_inherited_env_without_changing_other_agents() {
        for (level, expected) in [
            (None, "low"),
            (Some("off"), "low"),
            (Some("medium"), "medium"),
        ] {
            let argv = cold_argv_for_model_with_reasoning(
                &CLAUDE_CODE_SPEC,
                "prompt",
                "",
                ClaudeCapabilities {
                    safe_mode: true,
                    effort: true,
                    disable_slash_commands: false,
                },
                level,
            );
            let mut command = Command::new("claude");
            apply_claude_effort_env(&mut command, &CLAUDE_CODE_SPEC, &argv);
            assert!(command
                .as_std()
                .get_envs()
                .any(|(key, value)| key == "CLAUDE_CODE_EFFORT_LEVEL"
                    && value == Some(std::ffi::OsStr::new(expected))));
        }
        let mut command = Command::new("claude");
        apply_claude_effort_env(&mut command, &CLAUDE_CODE_SPEC, &[]);
        assert!(command
            .as_std()
            .get_envs()
            .any(|(key, value)| key == "CLAUDE_CODE_EFFORT_LEVEL"
                && value == Some(std::ffi::OsStr::new("low"))));
    }

    #[test]
    fn claude_default_is_sonnet_and_saved_haiku_remains_accepted() {
        let capabilities = ClaudeCapabilities {
            safe_mode: true,
            effort: true,
            disable_slash_commands: false,
        };
        for (selected, expected) in [("", "sonnet"), ("haiku", "haiku"), ("fable", "fable")] {
            let argv = cold_argv_for_model(&CLAUDE_CODE_SPEC, "prompt", selected, capabilities);
            assert!(argv
                .windows(2)
                .any(|pair| pair[0] == "--model" && pair[1] == expected));
        }
    }

    #[test]
    fn a_saved_model_the_cli_dropped_runs_on_the_cli_default() {
        let pi = br#"{"id":"voicetypr-state","data":{"model":{"provider":"openai-codex","id":"gpt-6-luna"}}}
{"id":"voicetypr-models","data":{"models":[{"provider":"openai-codex","id":"gpt-6-luna","name":"GPT-6 Luna"}]}}"#;
        let mut models = parse_pi_models(pi).unwrap();
        models.insert(0, parse_pi_default_model(pi).unwrap());
        for (saved, runs) in [
            ("openai-codex/gpt-5.6-luna", ""),
            ("", ""),
            ("openai-codex/gpt-6-luna", "openai-codex/gpt-6-luna"),
        ] {
            assert_eq!(resolve_discovered_selection(&models, saved).unwrap(), runs);
        }
    }

    #[test]
    fn without_a_cli_default_the_user_is_asked_for_a_latest_model_without_naming_the_old_one() {
        let pi = br#"{"id":"voicetypr-state","data":{"model":{"provider":"openai-codex","id":"gpt-5.6-luna"}}}
{"id":"voicetypr-models","data":{"models":[{"provider":"openai-codex","id":"gpt-6-luna","name":"GPT-6 Luna"}]}}"#;
        assert_eq!(
            parse_pi_default_model(pi).unwrap_err().error,
            AiProviderError::InvalidModel
        );
        let models = parse_pi_models(pi).unwrap();
        for saved in ["openai-codex/gpt-5.6-luna", ""] {
            let asked = resolve_discovered_selection(&models, saved)
                .unwrap_err()
                .error;
            assert_eq!(
                asked,
                AiProviderError::AgentCli(CHOOSE_LATEST_MODEL.to_string())
            );
        }
        assert_eq!(
            resolve_discovered_selection(&models, "openai-codex/gpt-6-luna").unwrap(),
            "openai-codex/gpt-6-luna"
        );
        assert!(parse_omp_default_model(
            br#"{"value":{"default":"openai-codex/gpt-5.6-luna:high"}}"#,
            &models
        )
        .is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    #[serial_test::serial]
    async fn omp_catalog_is_cached_until_refresh_or_executable_change() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new().unwrap();
        let binary = dir.path().join("omp");
        let counter = dir.path().join("calls");
        let script = format!(
            r#"#!/bin/sh
printf call >> '{}'
if [ "$1" = models ]; then
    printf '%s\n' '{{"models":[{{"selector":"test/model","name":"Test"}}]}}'
else
    printf '%s\n' '{{"value":{{"default":"test/model"}}}}'
fi
"#,
            counter.display()
        );
        std::fs::write(&binary, &script).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _permit = MODEL_DISCOVERY_PERMIT.acquire().await.unwrap();
        model_cache::invalidate(PROVIDER_OMP);
        let first = model_cache::list(&OMP_SPEC, &binary).await.unwrap();
        assert_eq!(first.len(), 2);
        assert_eq!(first[1].id, "test/model");
        model_cache::list(&OMP_SPEC, &binary).await.unwrap();
        assert_eq!(std::fs::read(&counter).unwrap().len(), 8);

        // Use the same public invalidation as the Refresh action.
        invalidate_polish_capabilities(PROVIDER_OMP).await;
        model_cache::list(&OMP_SPEC, &binary).await.unwrap();
        assert_eq!(std::fs::read(&counter).unwrap().len(), 16);
        std::fs::write(&binary, format!("{script}\n# updated executable\n")).unwrap();
        model_cache::list(&OMP_SPEC, &binary).await.unwrap();
        assert_eq!(std::fs::read(&counter).unwrap().len(), 24);
        model_cache::invalidate(PROVIDER_OMP);

        for error in [
            AiProviderError::InvalidModel,
            AiProviderError::InvalidApiKey,
            AiProviderError::AgentCli("Please log in".to_string()),
        ] {
            assert!(model_cache::is_model_or_auth_failure(
                &MappedAiProviderError::new(error)
            ));
        }
        assert!(!model_cache::is_model_or_auth_failure(
            &MappedAiProviderError::new(AiProviderError::Timeout)
        ));
    }
}
