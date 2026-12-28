use crate::ai::agent_cli::{cold_spawn_timeout_ms, supports_fast_mode};
use crate::ai::catalog;
use crate::ai::contract::AiPolishRequest;
use crate::ai::error::{persisted_message, user_facing_message, AiProviderError};
use crate::ai::executor::{AiExecutor, OpenAiCompatibleConfig};
use crate::ai::genai_runtime::AiKeyResolver;
use crate::ai::providers::{
    launch_providers, AGENT_CLI_PROVIDER_IDS, PROVIDER_CUSTOM, PROVIDER_OPENROUTER,
};
pub(crate) use crate::ai::settings_selection::selected_ai_provider_and_model;
use crate::ai::settings_selection::selection_meets_model_requirement;
use crate::ai::EnhancementOptions;
use crate::commands::settings::{
    persist_settings_and_invalidate, FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
    TRANSCRIPTION_TASK_TRANSCRIBE,
};
use crate::writing::{
    load_writing_settings, spoken_punctuation_reference, SpokenPunctuationLanguage, WritingSettings,
};
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tauri::Emitter;
use tauri_plugin_store::StoreExt;

const DEFAULT_OPENAI_BASE_URL: &str = "https://api.openai.com/v1";
const OPENROUTER_BASE_URL: &str = "https://openrouter.ai/api/v1";
const CUSTOM_BASE_URL_KEY: &str = "ai_custom_base_url";
const CUSTOM_NO_AUTH_KEY: &str = "ai_custom_no_auth";
const LEGACY_OPENAI_BASE_URL_KEY: &str = "ai_openai_base_url";
const LEGACY_OPENAI_NO_AUTH_KEY: &str = "ai_openai_no_auth";
const AGENT_CLI_REASONING_KEY: &str = "ai_agent_cli_reasoning_by_provider";
const AGENT_CLI_FAST_MODE_KEY: &str = "ai_agent_cli_fast_mode_by_provider";

#[path = "ai_catalog.rs"]
mod ai_catalog;
#[path = "ai_custom.rs"]
pub(crate) mod ai_custom;
#[path = "ai_keys.rs"]
mod ai_keys;
#[path = "ai_on_device.rs"]
mod ai_on_device;
#[path = "ai_polish_choices.rs"]
mod ai_polish_choices;
#[path = "ai_settings.rs"]
mod ai_settings;

#[cfg(test)]
use ai_catalog::*;
use ai_keys::*;
use ai_on_device::on_device_providers;
use ai_polish_choices::*;
use ai_settings::*;

pub(crate) use ai_catalog::invalidate_agent_cli_probe_cache;
#[allow(unused_imports)]
pub use ai_catalog::{
    list_ai_providers, list_provider_models, probe_agent_cli, AgentCliProbe, ProviderInfo,
    ProviderModel,
};
pub(crate) use ai_keys::{
    ai_provider_has_key, ai_provider_key_names, ai_provider_origin, has_ai_model_and_key,
};
#[allow(unused_imports)]
pub use ai_keys::{
    cache_ai_api_key, clear_ai_api_key_cache, clear_all_api_key_cache, test_openai_endpoint,
    validate_ai_api_key, warm_ai_key_cache_from_secure_store, CacheApiKeyArgs,
    ValidateAiApiKeyArgs,
};
#[allow(unused_imports)]
pub use ai_settings::{
    disable_ai_enhancement, get_ai_settings, get_ai_settings_for_provider, get_enhancement_options,
    get_enhancement_options_for_ai_enabled, get_openai_config, get_spoken_punctuation_commands,
    get_writing_settings, set_openai_config, update_agent_cli_fast_mode,
    update_agent_cli_reasoning, update_ai_settings, update_enhancement_options,
    update_writing_settings, AISettings, OpenAIConfig, SetOpenAIConfigArgs,
};

/// True when recording-start should fire a connection warmup for this provider.
///
/// Mirrors `executor_for_provider`'s credential preconditions: custom routes
/// (selected `custom`, or OpenAI's legacy custom fallback without an OpenAI
/// key) need either a cached custom key or an effective no-auth config —
/// otherwise the executor rejects before any HTTP request and warmup must not
/// contact the origin either. Other HTTP providers need a cached key.
/// Agent-CLI is never warmed.
fn should_warm_resolved_ai_provider(
    provider_id: &str,
    has_cached_key: bool,
    custom_route_usable: bool,
) -> bool {
    if catalog::runtime_kind(provider_id) == Some("agent_cli") {
        return false;
    }
    if provider_id == PROVIDER_CUSTOM {
        return custom_route_usable;
    }
    if has_cached_key {
        return true;
    }
    provider_id == "openai" && custom_route_usable
}

pub(crate) fn custom_provider_has_bound_key<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> bool {
    ai_custom::resolve(app, None)
        .ok()
        .and_then(|(_, key)| key)
        .is_some()
}

pub(crate) fn http_polish_configured<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    provider: &str,
    key: bool,
    selected: bool,
) -> bool {
    let selected_model = if selected {
        match selected_ai_provider_and_model(app) {
            Ok((_, model)) => Some(model),
            Err(_) => return false,
        }
    } else {
        None
    };
    let custom = matches!(provider, PROVIDER_CUSTOM | "openai")
        && ai_custom::resolve(app, selected_model.as_deref()).is_ok();
    should_warm_resolved_ai_provider(provider, key, custom)
}

pub(crate) fn should_warm_ai_provider(app: &tauri::AppHandle, provider_id: &str) -> bool {
    let custom_route_usable = matches!(provider_id, PROVIDER_CUSTOM | "openai")
        && selected_ai_provider_and_model(app).is_ok_and(|(provider, model)| {
            provider == provider_id && ai_custom::resolve(app, Some(&model)).is_ok()
        });
    should_warm_resolved_ai_provider(
        provider_id,
        ai_provider_has_key(provider_id),
        custom_route_usable,
    )
}

pub(crate) async fn warm_ai_provider(app: tauri::AppHandle, provider_id: String) {
    if let Some(origin) = ai_provider_origin(&app, &provider_id) {
        let _ = shared_ai_client()
            .head(&origin)
            .timeout(std::time::Duration::from_secs(8))
            .send()
            .await;
    }
}

/// Recording-start prefetch for the selected polish provider. HTTP providers
/// get a pooled HEAD on their resolved origin; agent-CLI providers get a
/// binary + `--help` capability prefetch. No user text is sent on either path.
pub(crate) async fn prefetch_ai_provider(
    app: tauri::AppHandle,
    provider_id: String,
    generation: u64,
) {
    if crate::enterprise_policy::current().blocks_cloud_polish() {
        return;
    }
    if crate::ai::catalog::runtime_kind(&provider_id) == Some("agent_cli") {
        crate::ai::agent_cli::prefetch_polish_capabilities(&provider_id).await;
        super::ai_lifecycle::prefetch(app, generation).await;
    } else if should_warm_ai_provider(&app, &provider_id) {
        warm_ai_provider(app, provider_id).await;
    }
}

#[derive(Debug)]
pub(crate) struct AiPolishAttemptError {
    pub error: AiProviderError,
    pub provider_id: String,
    pub model_id: String,
}

impl AiPolishAttemptError {
    fn unattributed(error: AiProviderError) -> Self {
        Self {
            error,
            provider_id: String::new(),
            model_id: String::new(),
        }
    }

    fn for_provider(error: AiProviderError, provider_id: impl Into<String>) -> Self {
        Self {
            error,
            provider_id: provider_id.into(),
            model_id: String::new(),
        }
    }

    fn with_model(mut self, model_id: String) -> Self {
        self.model_id = model_id;
        self
    }
}

#[derive(PartialEq)]
pub(crate) struct McpPolishRoute {
    pub provider: String,
    model: String,
    endpoint: Option<String>,
    no_auth: Option<bool>,
    generation: Option<serde_json::Value>,
}

pub(crate) fn mcp_polish_route<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
) -> Result<Option<McpPolishRoute>, String> {
    let store = app
        .store("settings")
        .map_err(|_| "Cannot read Polish settings")?;
    if store.get("ai_enabled").and_then(|v| v.as_bool()) != Some(true) {
        return Ok(None);
    }
    let (provider, model) = stored_selection(&store);
    Ok(Some(McpPolishRoute {
        provider,
        model,
        // Include legacy OpenAI fallback settings as well as custom routes.
        endpoint: custom_base_url(&store),
        no_auth: custom_no_auth(&store),
        generation: store.get(crate::secure_store::custom_ai::GENERATION),
    }))
}

/// Long-lived MCP sessions reload settings between calls. Invalidate the
/// matching keys before reading disk, including OpenAI's legacy custom route.
pub(crate) fn refresh_mcp_credentials<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    provider: &str,
) -> Result<(), String> {
    match catalog::runtime_kind(provider) {
        Some("agent_cli") => return Ok(()),
        None => return Err("Unsupported Polish provider".into()),
        _ => {}
    }
    let selected = provider_key_name(provider);
    let fallback = (provider == "openai").then(|| provider_key_name(PROVIDER_CUSTOM));
    {
        let mut cache = API_KEY_CACHE
            .lock()
            .map_err(|_| "Cannot refresh Polish credentials")?;
        cache.remove(&selected);
        if let Some(name) = &fallback {
            cache.remove(name);
        }
    }
    for name in std::iter::once(selected).chain(fallback) {
        if let Some(key) = crate::secure_store::secure_get(app, &name)
            .map_err(|_| "Cannot read Polish credentials")?
            .filter(|key| !key.trim().is_empty())
        {
            API_KEY_CACHE
                .lock()
                .map_err(|_| "Cannot refresh Polish credentials")?
                .insert(name, key);
            break;
        }
    }
    Ok(())
}

fn executor_for_provider<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    selected_provider: &str,
    expected_model: Option<&str>,
) -> Result<(AiExecutor, String), AiPolishAttemptError> {
    let cache = API_KEY_CACHE.lock().map_err(|_| {
        AiPolishAttemptError::for_provider(AiProviderError::Internal, selected_provider)
    })?;
    // A cached custom key alone has no endpoint identity. Always resolve the
    // pair from a single secure-store snapshot, including the legacy fallback.
    let key = (selected_provider != PROVIDER_CUSTOM)
        .then(|| cache.get(&provider_key_name(selected_provider)).cloned())
        .flatten();
    drop(cache);
    let legacy_custom = selected_provider == "openai" && key.is_none();
    let runtime_provider = if legacy_custom {
        PROVIDER_CUSTOM
    } else {
        selected_provider
    };
    let missing_key =
        |provider| AiPolishAttemptError::for_provider(AiProviderError::MissingApiKey, provider);
    let (config, key) = match runtime_provider {
        PROVIDER_CUSTOM => ai_custom::resolve(app, expected_model)
            .map_err(|error| AiPolishAttemptError::for_provider(error, selected_provider))?,
        // Subscription CLIs never receive a cached key or an HTTP endpoint.
        provider if catalog::runtime_kind(provider) == Some("agent_cli") => {
            (OpenAiCompatibleConfig::custom(String::new(), true), None)
        }
        provider => {
            let key = key.ok_or_else(|| missing_key(provider))?;
            let config = if provider == PROVIDER_OPENROUTER {
                openrouter_config()
            } else {
                OpenAiCompatibleConfig::custom(DEFAULT_OPENAI_BASE_URL.to_string(), false)
            };
            (config, Some(key))
        }
    };
    Ok((
        provider_executor(runtime_provider, key, config),
        runtime_provider.to_string(),
    ))
}

fn disable_native_fast_mode_after_refusal(app: &tauri::AppHandle, provider: &str, model: &str) {
    let persisted = app
        .store("settings")
        .map_err(|error| error.to_string())
        .and_then(|store| {
            crate::ai::native_settings::persist_native_fast_mode_disabled(&store, provider)
        });
    if persisted.is_err() {
        log::warn!("Failed to persist native fast mode disable");
        return;
    }
    log::warn!(
        "AI fast mode unavailable for provider={} model={}; persisted fast mode off",
        provider,
        model
    );
    if let Err(error) = app.emit(
        "ai-fast-mode-unavailable",
        json!({
            "provider": provider,
            "model": model,
        }),
    ) {
        log::warn!("Failed to emit ai-fast-mode-unavailable: {error}");
    }
}

pub(crate) fn prepare_polish_runtime<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    provider: &str,
    model: &str,
) -> Result<crate::ai::polish::PolishRuntime, AiPolishAttemptError> {
    prepare_runtime(app, provider, model, false)
}

pub(crate) fn prepare_runtime<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    provider: &str,
    model: &str,
    explicit_model: bool,
) -> Result<crate::ai::polish::PolishRuntime, AiPolishAttemptError> {
    let (executor, runtime_provider) =
        executor_for_provider(app, provider, (!explicit_model).then_some(model))
            .map_err(|error| error.with_model(model.to_string()))?;
    let resolved_model = catalog::resolve_model(&runtime_provider, model).ok_or_else(|| {
        AiPolishAttemptError::for_provider(AiProviderError::InvalidModel, &runtime_provider)
    })?;
    let model = resolved_model.as_str();
    // The subprocess runtime owns provider-specific local-agent budgets; reuse
    // that value here so the executor cannot cancel a healthy child first.
    let is_agent_cli = catalog::runtime_kind(&runtime_provider) == Some("agent_cli");
    let timeout_ms = if is_agent_cli {
        cold_spawn_timeout_ms(&runtime_provider)
    } else {
        30_000
    };
    let is_native = catalog::is_native_provider(&runtime_provider);
    let (reasoning_level, fast_mode) = if is_agent_cli || is_native {
        let store = app.store("settings").map_err(|_| {
            AiPolishAttemptError::for_provider(AiProviderError::Internal, runtime_provider.clone())
                .with_model(model.to_string())
        })?;
        if is_agent_cli {
            (
                Some(
                    load_agent_cli_reasoning(&store)
                        .remove(&runtime_provider)
                        .unwrap_or_else(|| {
                            default_agent_cli_reasoning(&runtime_provider).to_string()
                        }),
                ),
                load_agent_cli_fast_mode(&store)
                    .remove(&runtime_provider)
                    .unwrap_or(false),
            )
        } else {
            // Native providers send the stored level; the runtime resolves it
            // against the model's catalog reasoning_levels.
            let stored = crate::ai::native_settings::effective_native_reasoning(
                &store,
                &runtime_provider,
                model,
            );
            // Fast applies only to models whose catalog entry opts into the
            // provider's fast tier.
            let fast = crate::ai::native_settings::load_native_fast_mode(&store)
                .remove(&runtime_provider)
                .unwrap_or(false)
                && catalog::find_model(&runtime_provider, model)
                    .is_some_and(|model| model.fast_mode);
            (Some(stored), fast)
        }
    } else {
        (None, false)
    };
    Ok(crate::ai::polish::PolishRuntime {
        executor,
        provider: runtime_provider,
        model: model.to_string(),
        reasoning_level,
        fast_mode,
        timeout_ms,
    })
}

#[allow(clippy::too_many_arguments)] // single caller (writing pipeline); mirrors its request fields
pub async fn polish_text_typed(
    app: &tauri::AppHandle,
    text: &str,
    options: &crate::ai::EnhancementOptions,
    output_language: Option<&str>,
    transcript_language: Option<&str>,
    context: Option<&str>,
    destination: crate::writing::DestinationProfile,
    tone_app_name: Option<&str>,
    needs_output_language_transform: bool,
    spoken_punctuation: bool,
    indic: Option<transcript_text::scripts::IndicPolishIntent>,
    generation: u64,
) -> Result<crate::ai::contract::AiPolishResult, AiPolishAttemptError> {
    crate::observability::update(
        generation,
        "polish_keep_words",
        serde_json::json!(crate::ai::keep_words::read(app)),
    );
    crate::observability::update(
        generation,
        "polish_style",
        serde_json::json!(match options.preset {
            crate::ai::prompts::EnhancementPreset::PersonalDictation => "off",
            crate::ai::prompts::EnhancementPreset::CleanDictation => "clean",
            crate::ai::prompts::EnhancementPreset::Writing => "writing",
            crate::ai::prompts::EnhancementPreset::Notes => "notes",
            crate::ai::prompts::EnhancementPreset::Message => "message",
            crate::ai::prompts::EnhancementPreset::Code => "code",
        }),
    );
    let (provider, model) =
        selected_ai_provider_and_model(app).map_err(AiPolishAttemptError::unattributed)?;
    let keep_words = crate::ai::keep_words::read(app);
    let destination = destination.with_learned_tone(crate::writing::tone::prompt_guidance(
        app,
        tone_app_name,
        keep_words,
    ));
    let disfluency = crate::ai::polish::disfluency_policy(app);
    // Zero-wait: already-clean text needs no model call. The caller decides
    // eligibility (no translation pending); unknown/non-English transcripts always run.
    if destination.learned_tone.is_none()
        && !needs_output_language_transform
        && indic.is_none()
        && !spoken_punctuation
        && crate::ai::skip::should_skip(text, options.preset, transcript_language, disfluency)
    {
        crate::observability::update(generation, "polish_skip_used", serde_json::json!(true));
        return Ok(crate::ai::contract::AiPolishResult {
            output_text: text.to_string(),
            provider_id: provider,
            model_id: model,
            duration_ms: 0,
            fast_mode_fallback: false,
        });
    }
    let prompt = crate::ai::polish::assemble_prompt_parts(
        options,
        output_language,
        transcript_language,
        context,
        destination.destination_guidance().as_deref(),
        keep_words,
    )
    .with_spoken_punctuation(spoken_punctuation)
    .with_disfluency_policy(disfluency)
    .with_learned_register(destination.learned_tone.as_deref(), !keep_words);
    let runtime = prepare_polish_runtime(app, &provider, &model).inspect_err(|error| {
        let provider = crate::telemetry::PROVIDERS
            .iter()
            .copied()
            .find(|p| *p == error.provider_id)
            .unwrap_or("unknown");
        let code = match &error.error {
            AiProviderError::MissingApiKey | AiProviderError::InvalidApiKey => "unauthorized",
            AiProviderError::InvalidModel => "model_unavailable",
            _ => "unknown",
        };
        crate::telemetry::capture_error(
            "polish_provider_failed",
            crate::telemetry::ErrorContext {
                generation: Some(generation),
                provider: Some(provider),
                provider_code: Some(code),
                ..Default::default()
            },
        );
    })?;
    let mut timings = crate::ai::polish::PolishTimings::default();
    let result = crate::ai::sentence_polish::execute_stop_polish(
        app,
        generation,
        text,
        &runtime,
        options.preset,
        output_language,
        transcript_language,
        spoken_punctuation,
        keep_words,
        prompt,
        needs_output_language_transform,
        indic,
        &mut timings,
    )
    .await
    .map_err(|failure| {
        if failure.fast_mode_fallback {
            disable_native_fast_mode_after_refusal(app, &runtime.provider, &runtime.model);
        }
        let error = failure.error;
        let provider = crate::telemetry::PROVIDERS
            .iter()
            .copied()
            .find(|p| *p == runtime.provider)
            .unwrap_or("unknown");
        let code = match &error {
            crate::ai::error::AiProviderError::Timeout => "timeout",
            crate::ai::error::AiProviderError::RateLimited => "rate_limited",
            crate::ai::error::AiProviderError::Network => "network",
            crate::ai::error::AiProviderError::InvalidApiKey
            | crate::ai::error::AiProviderError::MissingApiKey => "unauthorized",
            crate::ai::error::AiProviderError::ServiceUnavailable => "unavailable",
            crate::ai::error::AiProviderError::Canceled => "cancelled",
            crate::ai::error::AiProviderError::BadResponse => "invalid_response",
            crate::ai::error::AiProviderError::OutputGuard(reason) => {
                crate::observability::update(
                    generation,
                    "polish_guard_reason",
                    serde_json::json!(reason.code()),
                );
                "invalid_response"
            }
            _ => "unknown",
        };
        crate::telemetry::capture_error(
            "polish_provider_failed",
            crate::telemetry::ErrorContext {
                generation: Some(generation),
                provider: Some(provider),
                provider_code: Some(code),
                ..Default::default()
            },
        );
        AiPolishAttemptError {
            error,
            provider_id: runtime.provider,
            model_id: model,
        }
    })?;
    if result.fast_mode_fallback {
        disable_native_fast_mode_after_refusal(app, &result.provider_id, &result.model_id);
    }
    log::info!(
        "Text enhanced successfully via {} (original: {}, enhanced: {}, duration_ms: {})",
        result.provider_id,
        text.len(),
        result.output_text.len(),
        result.duration_ms
    );
    Ok(result)
}

#[cfg(test)]
#[path = "ai_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "ai_defaults_tests.rs"]
mod defaults_tests;
