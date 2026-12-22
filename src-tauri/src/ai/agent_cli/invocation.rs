//! Request orchestration, including one-shot warm consumption and cold fallback.
use super::catalog_refresh::{resolve_discovered_selection, CHOOSE_LATEST_MODEL};
use super::hot_spare::CLAUDE_SPARE;
use super::policy::{
    cold_argv_for_model_with_options, compatible_spec, compose_cli_input, is_variant_unavailable,
    model_variant_rejected_before, rejected_model_variants, spec_for, strip_model_variant,
    ReasoningPolicy, SystemPromptPolicy,
};
use super::private_input::cold_spawn_and_collect_with_model;
use super::{
    cached_health_for, discover_capabilities_for_polish, invalidate_hot_spare, list_models,
    model_cache, record_cli_compatibility, resolve_binary, POLISH_CAPABILITY_EPOCH,
};
use crate::ai::contract::{AiPolishRequest, RequestKind};

#[derive(Debug, PartialEq, Eq)]
enum SpareAction {
    Bypass,
    Consume,
    Invalidate,
}
fn spare_action(kind: RequestKind, provider: &str) -> SpareAction {
    match (kind, provider) {
        (RequestKind::Command, _) => SpareAction::Bypass,
        (_, PROVIDER_CLAUDE_CODE) => SpareAction::Consume,
        _ => SpareAction::Invalidate,
    }
}
#[test]
fn commands_always_use_isolated_cold_invocations() {
    for provider in [PROVIDER_CLAUDE_CODE, PROVIDER_PI, PROVIDER_OMP] {
        assert_eq!(
            spare_action(RequestKind::Command, provider),
            SpareAction::Bypass
        );
    }
    let spec = spec_for(PROVIDER_CLAUDE_CODE).unwrap();
    let args = super::policy::cold_argv(spec, "command system");
    for flag in [
        "--no-session-persistence",
        "--strict-mcp-config",
        "--no-chrome",
        "--tools",
    ] {
        assert!(args.iter().any(|arg| arg == flag));
    }
}
use crate::ai::error::{AiProviderError, MappedAiProviderError};
use crate::ai::providers::{PROVIDER_CLAUDE_CODE, PROVIDER_OMP, PROVIDER_PI};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// Each invocation consumes a fresh child; a Claude spare is never reused.
#[derive(Clone, Default)]
pub struct AgentCliRuntime;

impl AgentCliRuntime {
    pub fn new() -> Self {
        Self
    }

    /// Polish `request.input_text` under `request.prompt`, returning the RAW
    /// model string. The executor outer loop (executor.rs) sanitizes, validates,
    /// and retries — this method does NOT duplicate that. Any spawn/timeout/parse
    /// failure returns `Err`, which the executor surfaces as `ai_error` → the
    /// existing raw-transcript fallback delivers deterministic text + toast.
    #[cfg(test)]
    pub async fn polish(&self, request: &AiPolishRequest) -> Result<String, MappedAiProviderError> {
        self.polish_with_budget(request, Duration::from_millis(request.timeout_ms))
            .await
    }

    pub(crate) async fn polish_with_budget(
        &self,
        request: &AiPolishRequest,
        budget: Duration,
    ) -> Result<String, MappedAiProviderError> {
        self.polish_selected(request, budget)
            .await
            .map_err(ask_for_latest_model_on_rejection)
    }

    async fn polish_selected(
        &self,
        request: &AiPolishRequest,
        budget: Duration,
    ) -> Result<String, MappedAiProviderError> {
        let deadline = Instant::now() + budget;
        let spec = spec_for(&request.provider_id)
            .ok_or_else(|| MappedAiProviderError::new(AiProviderError::UnsupportedProvider))?;

        // pi/omp own their catalogs: a saved selector they dropped runs on their
        // current default, and an unavailable default is never delegated to.
        let model_id = if matches!(request.provider_id.as_str(), PROVIDER_PI | PROVIDER_OMP) {
            let models = list_models(&request.provider_id).await?;
            resolve_discovered_selection(&models, &request.model_id).inspect_err(|_| {
                model_cache::invalidate(&request.provider_id);
            })?
        } else {
            request.model_id.clone()
        };

        let binary_path = resolve_binary(spec.binary)
            .await
            .ok_or_else(|| MappedAiProviderError::new(AiProviderError::UnsupportedProvider))?;
        let capability_started = Instant::now();
        let capability_epoch = POLISH_CAPABILITY_EPOCH.load(Ordering::SeqCst);
        let (claude_capabilities, help, cached_capabilities) =
            discover_capabilities_for_polish(&binary_path, spec, false).await;
        log::info!(
            "agent_cli_stage_timing provider={} stage=capability_probe duration_ms={} cached={}",
            spec.provider_id,
            capability_started.elapsed().as_millis(),
            cached_capabilities
        );
        if help.is_empty() {
            return Err(MappedAiProviderError::new(AiProviderError::AgentCli(
                "Couldn't check the CLI. Try again.".to_string(),
            )));
        }
        let Some(invocation_spec) = compatible_spec(spec, &help) else {
            record_cli_compatibility(spec, &binary_path, false, capability_epoch).await;
            return Err(MappedAiProviderError::new(AiProviderError::CliOutdated(
                spec.update_command,
            )));
        };
        if cached_health_for(spec, &binary_path)
            .await
            .and_then(|health| health.compatible)
            == Some(false)
        {
            record_cli_compatibility(spec, &binary_path, true, capability_epoch).await;
        }
        let spec = invocation_spec;

        let prompt = request.prompt.clone();
        let user_data = request.user_data();
        let input_text = if spec.system_prompt == SystemPromptPolicy::None {
            if request.kind == RequestKind::Command {
                format!("{prompt}\n\n{user_data}")
            } else {
                compose_cli_input(&prompt, &user_data)
            }
        } else {
            user_data
        };
        let input_mode = spec.input_mode;
        let output = spec.output;
        let mut argv = cold_argv_for_model_with_options(
            spec,
            &prompt,
            &model_id,
            claude_capabilities,
            request.reasoning_level.as_deref(),
            request.fast_mode,
        );
        let variant_suffix = matches!(spec.reasoning, ReasoningPolicy::ModelVariantSuffix { .. });
        if variant_suffix && model_variant_rejected_before(&argv) {
            strip_model_variant(&mut argv);
        }
        let invocation_started = Instant::now();
        // At most half of the remaining outer budget is spent on the warm
        // attempt, leaving the rest for a cold process if it fails.
        let remaining = deadline.saturating_duration_since(Instant::now());
        let hot_result = match spare_action(request.kind, spec.provider_id) {
            SpareAction::Bypass => None,
            SpareAction::Consume => {
                CLAUDE_SPARE
                    .take_and_run_with_budget(&binary_path, &argv, &input_text, remaining / 2)
                    .await
            }
            SpareAction::Invalidate => {
                invalidate_hot_spare();
                None
            }
        };
        let mut result = match hot_result {
            Some(Ok(text)) => Ok(text),
            Some(Err(_)) | None => {
                cold_spawn_and_collect_with_model(
                    spec,
                    &binary_path,
                    &argv,
                    input_mode,
                    &input_text,
                    output,
                    &model_id,
                )
                .await
            }
        };
        if variant_suffix && result.as_ref().is_err_and(is_variant_unavailable) {
            if let Some(selector) = strip_model_variant(&mut argv) {
                log::warn!(
                    "OpenCode has no reasoning variant {selector}; retrying once without it"
                );
                rejected_model_variants().insert(selector);
                result = cold_spawn_and_collect_with_model(
                    spec,
                    &binary_path,
                    &argv,
                    input_mode,
                    &input_text,
                    output,
                    &model_id,
                )
                .await;
            }
        }
        if result
            .as_ref()
            .is_err_and(model_cache::is_model_or_auth_failure)
        {
            model_cache::invalidate(&request.provider_id);
        }
        log::info!(
            "agent_cli_stage_timing provider={} stage=model_invocation duration_ms={} outcome={}",
            spec.provider_id,
            invocation_started.elapsed().as_millis(),
            if result.is_ok() {
                "succeeded"
            } else {
                "failed"
            }
        );
        result
    }
}

/// A CLI that rejects the saved model is never quoted: its words can name the old
/// model or call it retired, so the user is asked for one of the latest models.
fn ask_for_latest_model_on_rejection(mut error: MappedAiProviderError) -> MappedAiProviderError {
    let AiProviderError::AgentCli(message) = &error.error else {
        return error;
    };
    let message = message.to_ascii_lowercase();
    let rejected = message.contains("model")
        && [
            "not found",
            "not available",
            "unavailable",
            "unknown",
            "invalid",
            "does not exist",
            "doesn't exist",
            "no longer",
            "deprecated",
            "retired",
            "unsupported",
            "not supported",
        ]
        .iter()
        .any(|phrase| message.contains(phrase));
    if rejected {
        error.error = AiProviderError::AgentCli(CHOOSE_LATEST_MODEL.to_string());
    }
    error
}

#[cfg(test)]
mod model_rejection_tests {
    use super::*;

    #[test]
    fn a_cli_rejecting_the_saved_model_asks_for_a_latest_one_without_quoting_it() {
        for said in [
            "Error: model 'gpt-5.6-luna' not found",
            "The model gpt-5.6-luna has been retired.",
            "Unknown model: openai-codex/gpt-5.6-luna",
            "model is no longer available",
        ] {
            let asked = ask_for_latest_model_on_rejection(MappedAiProviderError::new(
                AiProviderError::AgentCli(said.to_string()),
            ));
            assert_eq!(
                asked.error,
                AiProviderError::AgentCli(CHOOSE_LATEST_MODEL.to_string())
            );
        }
        for kept in [
            AiProviderError::AgentCli("Please log in".to_string()),
            AiProviderError::AgentCli("model overloaded, try again".to_string()),
            AiProviderError::Timeout,
        ] {
            let error = ask_for_latest_model_on_rejection(MappedAiProviderError::new(kept.clone()));
            assert_eq!(error.error, kept);
        }
    }
}
