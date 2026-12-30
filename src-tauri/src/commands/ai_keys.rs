use super::*;

// In-memory cache for API keys to avoid system password prompts
// Keys are stored in Stronghold by frontend and cached here for backend use
pub(super) static API_KEY_CACHE: Lazy<Mutex<HashMap<String, String>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

// One pooled reqwest::Client shared across the LLM enhancement path so the connection pool stays hot across calls.
// Redirects are disabled to prevent SSRF/credential leakage via 3xx responses.
static SHARED_AI_CLIENT: std::sync::LazyLock<reqwest::Client> = std::sync::LazyLock::new(|| {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
});

pub(super) fn shared_ai_client() -> reqwest::Client {
    SHARED_AI_CLIENT.clone()
}

pub(super) fn provider_key_name(provider: &str) -> String {
    format!("ai_api_key_{provider}")
}

pub(crate) fn ai_provider_key_names() -> Vec<String> {
    launch_providers()
        .into_iter()
        .filter(|provider| provider.requires_api_key || provider.id == PROVIDER_CUSTOM)
        .map(|provider| provider_key_name(&provider.id))
        .collect()
}

/// Populate the in-memory API key cache from the secure store.
/// Called during backend startup BEFORE startup validation checks run.
/// This ensures credentials persisted in secure storage are visible to
/// perform_startup_checks() without waiting for the frontend to warm the cache.
pub fn warm_ai_key_cache_from_secure_store(app: &tauri::AppHandle) {
    if let Ok(mut cache) = API_KEY_CACHE.lock() {
        for key_name in ai_provider_key_names() {
            // Skip if already cached (e.g. from a prior call or concurrent frontend warm)
            if cache.contains_key(&key_name) {
                continue;
            }
            match crate::commands::keyring::read_key(app, &key_name) {
                Ok(Some(value)) => {
                    cache.insert(key_name.to_string(), value);
                    log::info!("Warmed an API key from secure store");
                }
                Ok(None) => {
                    log::debug!("An API key is not in secure store");
                }
                Err(e) => {
                    log::warn!("Failed to read an API key from secure store: {}", e);
                }
            }
        }

        if let Ok(store) = app.store("settings") {
            if let Some(provider) = store
                .get("ai_provider")
                .and_then(|v| v.as_str().map(|s| s.to_string()))
            {
                let key_name = provider_key_name(&provider);
                if !provider.is_empty() && !cache.contains_key(&key_name) {
                    match crate::commands::keyring::read_key(app, &key_name) {
                        Ok(Some(value)) => {
                            cache.insert(key_name.clone(), value);
                            log::info!("Warmed the selected provider's API key from secure store");
                        }
                        Ok(None) => {
                            log::debug!("The selected provider's API key is not in secure store");
                        }
                        Err(e) => {
                            log::warn!("Failed to read an API key from secure store: {}", e);
                        }
                    }
                }
            }
        }
    } else {
        log::error!("Failed to acquire API_KEY_CACHE lock during startup warmup");
    }
}

pub(super) fn has_cached_key(provider: &str) -> Result<bool, String> {
    let cache = API_KEY_CACHE
        .lock()
        .map_err(|_| "Failed to access cache".to_string())?;
    Ok(cache.contains_key(&provider_key_name(provider)))
}

pub(super) fn has_provider_config<R: tauri::Runtime>(
    provider: &str,
    model: &str,
    app: &tauri::AppHandle<R>,
) -> Result<bool, String> {
    if provider == PROVIDER_CUSTOM {
        return Ok(ai_custom::resolve(app, Some(model)).is_ok());
    }
    Ok(has_cached_key(provider)?
        || (provider == "openai" && ai_custom::resolve(app, Some(model)).is_ok()))
}

pub(crate) fn has_ai_model_and_key<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
) -> Result<bool, String> {
    let store = app.store("settings").map_err(|e| e.to_string())?;
    let (provider, model) = stored_selection(&store);
    if provider.is_empty() {
        return Ok(false);
    }
    // Agent-CLI providers (Claude Code) are subscription-authenticated local
    // CLIs — no API key, no catalog model. They are "ready" once selected;
    // availability is resolved at spawn time (raw-transcript fallback if the
    // CLI is missing or unauthenticated).
    if catalog::runtime_kind(&provider) == Some("agent_cli") {
        return Ok(true);
    }
    if model.is_empty() {
        return Ok(false);
    }

    has_provider_config(&provider, &model, app)
}

fn is_private_or_loopback_ipv4(ip: std::net::Ipv4Addr) -> bool {
    let octets = ip.octets();
    let is_cgnat = octets[0] == 100 && (octets[1] & 0xc0) == 64;
    ip.is_loopback() || ip.is_private() || is_cgnat
}

fn is_cleartext_http_host_allowed(bare_host: &str) -> bool {
    let lower = bare_host.to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") {
        return true;
    }
    if let Ok(ip) = bare_host.parse::<std::net::Ipv4Addr>() {
        return is_private_or_loopback_ipv4(ip);
    }
    if let Ok(ip) = bare_host.parse::<std::net::Ipv6Addr>() {
        let is_ula = (ip.segments()[0] & 0xfe00) == 0xfc00;
        let mapped_allowed = ip
            .to_ipv4_mapped()
            .or_else(|| ip.to_ipv4())
            .is_some_and(is_private_or_loopback_ipv4);
        return ip.is_loopback() || is_ula || mapped_allowed;
    }
    false
}

/// Validate a custom OpenAI-compatible base URL.
///
/// Rejects non-http(s) schemes, embedded credentials/query/fragment, link-local
/// targets (`169.254.0.0/16`, `fe80::/10`, IPv4-mapped link-local), unspecified
/// addresses (`0.0.0.0`, `::`), and plaintext `http://` to public/non-private
/// hosts. Localhost, RFC-1918 private LANs, and Tailscale `100.64.0.0/10` may
/// use `http://`; all other endpoints must use `https://`.
pub(super) fn validate_custom_base_url(raw: &str) -> Result<(), String> {
    let url = reqwest::Url::parse(raw).map_err(|_| "Invalid endpoint URL".to_string())?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("Remove credentials, query parameters and fragments from the endpoint".into());
    }
    if !matches!(url.scheme(), "http" | "https") {
        return Err("Endpoint must be an http(s) URL".to_string());
    }
    let Some(host) = url.host_str() else {
        return Err("Invalid endpoint URL".to_string());
    };
    // IPv6 literals are bracketed in the URL serialization (e.g. [fe80::1]).
    let bare_host = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare_host.parse::<std::net::Ipv4Addr>() {
        if crate::ai::openai_compatible::is_link_local_ip(std::net::IpAddr::V4(ip))
            || ip.is_unspecified()
        {
            return Err("Endpoint host is not allowed".to_string());
        }
    } else if let Ok(ip) = bare_host.parse::<std::net::Ipv6Addr>() {
        if crate::ai::openai_compatible::is_link_local_ip(std::net::IpAddr::V6(ip))
            || ip.is_unspecified()
        {
            return Err("Endpoint host is not allowed".to_string());
        }
    }
    if url.scheme() == "http" && !is_cleartext_http_host_allowed(bare_host) {
        return Err(
            "Use https:// for remote endpoints (http:// is only allowed for local or private network addresses)"
                .to_string(),
        );
    }
    Ok(())
}

// An executor only ever gets the credential for its own runtime provider.
pub(super) fn provider_key_resolver(provider: &str, key: Option<String>) -> AiKeyResolver {
    let provider = provider.to_string();
    Arc::new(move |id| if id == provider { key.clone() } else { None })
}

pub(super) fn openrouter_config() -> OpenAiCompatibleConfig {
    OpenAiCompatibleConfig {
        base_url: OPENROUTER_BASE_URL.to_string(),
        no_auth: false,
        key_provider_id: PROVIDER_OPENROUTER.to_string(),
        extra_headers: vec![
            (
                "HTTP-Referer".to_string(),
                "https://voicetypr.com".to_string(),
            ),
            ("X-Title".to_string(), "Voicetypr".to_string()),
        ],
    }
}

pub(super) fn provider_executor(
    provider: &str,
    key: Option<String>,
    config: OpenAiCompatibleConfig,
) -> AiExecutor {
    AiExecutor::with_native_endpoint_overrides(
        shared_ai_client(),
        provider_key_resolver(provider, key),
        config,
        HashMap::new(),
    )
}

pub(super) async fn run_validation_probe(
    executor: AiExecutor,
    provider: &str,
    model: &str,
    reasoning_level: Option<String>,
) -> Result<(), AiProviderError> {
    let request = AiPolishRequest {
        kind: Default::default(),
        max_output_tokens: None,
        provider_id: provider.to_string(),
        model_id: model.to_string(),
        input_text: "ok".to_string(),
        reference: None,
        indic: None,
        needs_output_language_transform: false,
        reasoning_level,
        fast_mode: false,
        prompt: "Reply with exactly: ok".to_string(),
        prompt_cache_prefix_len: None,
        timeout_ms: 10_000,
    };

    executor
        .polish(request, tokio_util::sync::CancellationToken::new())
        .await
        .map(|_| ())
        .map_err(|failure| failure.error)
}

pub(super) async fn run_openai_chat_probe(
    client: &reqwest::Client,
    base_url: &str,
    model: &str,
    api_key: Option<&str>,
    no_auth: bool,
) -> Result<(), String> {
    let key_resolver = provider_key_resolver(PROVIDER_CUSTOM, api_key.map(str::to_string));
    let executor = AiExecutor::new(client.clone(), key_resolver, base_url.to_string(), no_auth);
    run_validation_probe(executor, PROVIDER_CUSTOM, model, None)
        .await
        .map_err(|error| match error {
            AiProviderError::InvalidApiKey => {
                "Invalid API key (the endpoint rejected the credentials).".to_string()
            }
            AiProviderError::InvalidModel => "Endpoint or model not found.".to_string(),
            AiProviderError::RateLimited => "Rate limited by the provider.".to_string(),
            AiProviderError::Network => "Network error".to_string(),
            AiProviderError::BadResponse => {
                "The endpoint response is not OpenAI chat-completions compatible.".to_string()
            }
            other => user_facing_message(&other).to_string(),
        })
}

// Frontend is responsible for saving API keys to Stronghold
// This command caches the key for backend use
#[derive(Deserialize)]
pub struct CacheApiKeyArgs {
    pub provider: String,
    #[serde(alias = "apiKey", alias = "api_key")]
    pub api_key: String,
}

#[tauri::command]
pub async fn cache_ai_api_key(app: tauri::AppHandle, args: CacheApiKeyArgs) -> Result<(), String> {
    let CacheApiKeyArgs { provider, api_key } = args;
    validate_provider_name(&provider)?;

    if api_key.trim().is_empty() {
        log::warn!(
            "Attempted to cache empty API key for provider: {}",
            provider
        );
        return Err("API key cannot be empty".to_string());
    }

    // Don't validate here - this is called on startup when user might be offline
    // Validation happens when saving new keys in a separate command

    // Store API key in memory cache
    let mut cache = API_KEY_CACHE.lock().map_err(|e| {
        log::error!("Failed to acquire API key cache lock: {}", e);
        "Failed to access cache".to_string()
    })?;

    let key_name = provider_key_name(&provider);
    // A frontend/CLI warmup may have read the previous key before a save.
    // Re-resolve under the commit lock so it cannot put that credential back.
    if provider == PROVIDER_CUSTOM {
        if let Ok((_, Some(current))) = ai_custom::resolve(&app, None) {
            cache.insert(key_name, current);
        } else {
            cache.remove(&key_name);
        }
        return Ok(());
    }
    cache.insert(key_name.clone(), api_key);

    log::info!("API key cached for provider: {}", provider);

    // Verify the key was actually stored
    if cache.contains_key(&key_name) {
        log::debug!("Verified API key is in cache for provider: {}", provider);
    } else {
        log::error!(
            "Failed to store API key in cache for provider: {}",
            provider
        );
        return Err("Failed to store API key in cache".to_string());
    }

    Ok(())
}

// Validate a new API key or no-auth OpenAI-compatible configuration.
#[derive(Deserialize)]
pub struct ValidateAiApiKeyArgs {
    pub provider: String,
    #[serde(alias = "apiKey", alias = "api_key")]
    pub api_key: Option<String>,
    #[serde(alias = "baseUrl", alias = "base_url")]
    pub base_url: Option<String>,
    pub model: Option<String>,
    #[serde(alias = "noAuth", alias = "no_auth")]
    pub no_auth: Option<bool>,
}
/// Read the user's previously-configured custom model from settings.
///
/// The custom provider has no catalog models; its model is whatever the user
/// picked. It is persisted in the per-provider map (`ai_models_by_provider`),
/// or — for the currently-active provider — in the single `ai_model` value.
pub(super) fn configured_custom_model(app: &tauri::AppHandle) -> Option<String> {
    app.store("settings").ok().and_then(|store| {
        let from_map = store
            .get("ai_models_by_provider")
            .and_then(|v| serde_json::from_value::<HashMap<String, String>>(v.clone()).ok())
            .and_then(|map| {
                map.get(PROVIDER_CUSTOM)
                    .cloned()
                    .filter(|m| !m.trim().is_empty())
            });
        if from_map.is_some() {
            return from_map;
        }
        let active_provider = store
            .get("ai_provider")
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or_default();
        if active_provider == PROVIDER_CUSTOM {
            store
                .get("ai_model")
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .filter(|m| !m.trim().is_empty())
        } else {
            None
        }
    })
}

/// Decide which model id to use when validating the custom provider.
///
/// Prefer the explicit `model` arg, else the user's previously-configured
/// custom model. The custom provider has no catalog models, so this NEVER
/// falls back to `gpt-6-luna` (which would 404 against a local endpoint).
pub(super) fn resolve_custom_validation_model(
    explicit: Option<&str>,
    configured: Option<&str>,
) -> Result<String, String> {
    if let Some(model) = explicit.map(str::trim).filter(|m| !m.is_empty()) {
        return Ok(model.to_string());
    }
    if let Some(model) = configured.map(str::trim).filter(|m| !m.is_empty()) {
        return Ok(model.to_string());
    }
    Err("Select a model for your custom provider before validating.".to_string())
}

#[tauri::command]
pub async fn validate_ai_api_key(
    app: tauri::AppHandle,
    args: ValidateAiApiKeyArgs,
) -> Result<(), String> {
    let ValidateAiApiKeyArgs {
        provider,
        api_key,
        base_url,
        model,
        no_auth,
    } = args;
    validate_provider_name(&provider)?;

    let provider_is_supported = launch_providers()
        .iter()
        .any(|candidate| candidate.id == provider);
    if !provider_is_supported {
        return Err(user_facing_message(&AiProviderError::UnsupportedProvider).to_string());
    }

    let provided_key = api_key.unwrap_or_default();
    let no_auth =
        provider == PROVIDER_CUSTOM && (no_auth.unwrap_or(false) || provided_key.trim().is_empty());
    if !no_auth && provided_key.trim().is_empty() {
        return Err(user_facing_message(&AiProviderError::MissingApiKey).to_string());
    }

    let validation_model = if provider == PROVIDER_CUSTOM {
        // The custom provider has no catalog models, so a model must be
        // supplied explicitly or already configured in settings. Never fall
        // back to gpt-6-luna — that would 404 against a local endpoint.
        let configured = configured_custom_model(&app);
        resolve_custom_validation_model(model.as_deref(), configured.as_deref())?
    } else if catalog::is_native_provider(&provider) {
        catalog::default_model_id(&provider)
            .ok_or_else(|| "No validation model for this provider".to_string())?
            .to_string()
    } else {
        model
            .filter(|candidate| !candidate.trim().is_empty())
            .or_else(|| {
                crate::ai::providers::recommended_models(&provider)
                    .into_iter()
                    .find(|candidate| candidate.recommended)
                    .map(|candidate| candidate.model_id)
            })
            .ok_or_else(|| user_facing_message(&AiProviderError::InvalidModel).to_string())?
    };
    let config = match provider.as_str() {
        PROVIDER_CUSTOM => {
            let base_url = base_url
                .filter(|candidate| !candidate.trim().is_empty())
                .or_else(|| custom_base_url_from_settings(&app))
                .unwrap_or_else(|| DEFAULT_OPENAI_BASE_URL.to_string());
            validate_custom_base_url(&base_url)?;
            crate::ai::openai_compatible::validate_resolved_endpoint_ips(&base_url).await?;
            OpenAiCompatibleConfig::custom(base_url, no_auth)
        }
        PROVIDER_OPENROUTER => openrouter_config(),
        _ => OpenAiCompatibleConfig::custom(DEFAULT_OPENAI_BASE_URL.to_string(), false),
    };
    let key = provided_key.trim();
    let executor = provider_executor(
        &provider,
        (!key.is_empty()).then(|| key.to_string()),
        config,
    );
    let reasoning = catalog::lowest_reasoning_level(&provider, &validation_model);
    run_validation_probe(executor, &provider, &validation_model, reasoning)
        .await
        .map_err(|error| {
            // Command errors can be logged by frontend callers.
            let message = persisted_message(&error);
            log::warn!(
                "AI provider validation failed: provider={} category={}",
                provider,
                message
            );
            message.into_owned()
        })
}

/// Test an OpenAI-compatible endpoint without saving or caching anything.
#[tauri::command]
pub async fn test_openai_endpoint(
    base_url: String,
    model: String,
    api_key: Option<String>,
    no_auth: Option<bool>,
) -> Result<(), String> {
    validate_custom_base_url(&base_url)?;
    crate::ai::openai_compatible::validate_resolved_endpoint_ips(&base_url).await?;
    let no_auth = no_auth.unwrap_or(false)
        || api_key
            .as_deref()
            .map(|s| s.trim().is_empty())
            .unwrap_or(true);

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "Failed to initialize HTTP client".to_string())?;
    let api_key = if no_auth {
        None
    } else {
        let key = api_key.unwrap_or_default();
        if key.trim().is_empty() {
            return Err("API key is required (leave empty to use no authentication)".to_string());
        }
        Some(key.trim().to_string())
    };

    run_openai_chat_probe(&client, &base_url, &model, api_key.as_deref(), no_auth)
        .await
        .inspect_err(|_| {
            log::error!("OpenAI-compatible endpoint test failed");
        })
}

// Frontend is responsible for removing API keys from Stronghold
// This command clears the cache
#[tauri::command]
pub async fn clear_ai_api_key_cache(
    _app: tauri::AppHandle,
    provider: String,
) -> Result<(), String> {
    // Skip validation if provider is empty (happens when clearing selection)
    if !provider.is_empty() {
        validate_provider_name(&provider)?;
    }

    let mut cache = API_KEY_CACHE
        .lock()
        .map_err(|_| "Failed to access cache".to_string())?;

    if !provider.is_empty() {
        cache.remove(&provider_key_name(&provider));
        log::info!("API key cache cleared for provider: {}", provider);
    }

    Ok(())
}

// Clear entire API key cache (for reset)
pub fn clear_all_api_key_cache() -> Result<(), String> {
    let mut cache = API_KEY_CACHE
        .lock()
        .map_err(|_| "Failed to access cache".to_string())?;
    cache.clear();
    log::info!("Cleared entire API key cache");
    Ok(())
}

// Native adapter endpoints are internal; hardcode best-effort origin hosts (a wrong host is a harmless no-op HEAD).
pub(super) fn native_origin(provider_id: &str) -> Option<&'static str> {
    match catalog::adapter_name(provider_id)? {
        "OpenAI" | "OpenAIResp" => Some("https://api.openai.com"),
        "Anthropic" => Some("https://api.anthropic.com"),
        "Gemini" => Some("https://generativelanguage.googleapis.com"),
        _ => None,
    }
}

pub(super) fn url_origin(raw: &str) -> Option<String> {
    let origin = reqwest::Url::parse(raw).ok()?.origin();
    origin.is_tuple().then(|| origin.ascii_serialization())
}

pub(super) fn validated_custom_origin(base: &str) -> Option<String> {
    validate_custom_base_url(base).ok()?;
    url_origin(base)
}

/// HTTP origin the selected polish provider will actually contact.
///
/// Mirrors `executor_for_provider`: native adapters, OpenRouter, custom, and
/// the OpenAI-without-key legacy custom fallback. Custom/legacy URLs must pass
/// `validate_custom_base_url` so warmup never HEADs an origin the executor
/// would refuse. Agent-CLI providers have no HTTP origin.
pub(super) fn resolve_ai_provider_origin(
    provider_id: &str,
    custom_base_url: Option<&str>,
    openai_has_key: bool,
) -> Option<String> {
    if provider_id == PROVIDER_CUSTOM {
        let base = custom_base_url.unwrap_or(DEFAULT_OPENAI_BASE_URL);
        return validated_custom_origin(base);
    }
    if provider_id == PROVIDER_OPENROUTER {
        return url_origin(OPENROUTER_BASE_URL);
    }
    if provider_id == "openai" && !openai_has_key {
        return custom_base_url.and_then(validated_custom_origin);
    }
    native_origin(provider_id).map(str::to_string)
}

pub(crate) fn ai_provider_origin(app: &tauri::AppHandle, provider_id: &str) -> Option<String> {
    resolve_ai_provider_origin(
        provider_id,
        custom_base_url_from_settings(app).as_deref(),
        ai_provider_has_key("openai"),
    )
}

pub(crate) fn ai_provider_has_key(provider_id: &str) -> bool {
    has_cached_key(provider_id).unwrap_or(false)
}
