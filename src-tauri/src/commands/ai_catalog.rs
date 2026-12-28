use super::*;

static AGENT_CLI_PROBE_CACHE: Lazy<Mutex<HashMap<String, AgentCliProbe>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

pub(crate) fn invalidate_agent_cli_probe_cache(provider: &str) {
    if let Ok(mut cache) = AGENT_CLI_PROBE_CACHE.lock() {
        cache.remove(provider);
    }
}

/// Re-export the probe result type so the Tauri command signature uses the
/// canonical definition in `ai::agent_cli` (avoids a duplicate struct that the
/// compiler sees as a distinct type).
pub use crate::ai::agent_cli::AgentCliProbe;

/// Detect an installed agent CLI from the hydrated login-shell PATH. Detection
/// is cached for the app session; explicit Refresh rehydrates PATH, reruns
/// executable resolution, and performs the bounded version/compatibility probe.
#[tauri::command]
pub async fn probe_agent_cli(
    provider: String,
    refresh: Option<bool>,
) -> Result<AgentCliProbe, String> {
    // A coding CLI may reach its provider even to report status.
    if crate::enterprise_policy::current().blocks_cloud_polish() {
        return Err(crate::enterprise_policy::CLOUD_POLISH_BLOCKED.to_string());
    }
    let refresh = refresh.unwrap_or(false);
    if !refresh {
        if let Some(probe) = AGENT_CLI_PROBE_CACHE
            .lock()
            .map_err(|_| "Failed to access agent status cache".to_string())?
            .get(&provider)
            .cloned()
        {
            return Ok(probe);
        }
    }

    let probe = crate::ai::agent_cli::probe(&provider, refresh).await;
    AGENT_CLI_PROBE_CACHE
        .lock()
        .map_err(|_| "Failed to access agent status cache".to_string())?
        .insert(provider, probe.clone());
    Ok(probe)
}

/// A model available from a provider.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ProviderModel {
    pub id: String,
    pub name: String,
    pub recommended: bool,
    pub reasoning: bool,
    #[serde(rename = "contextWindow")]
    pub context_window: Option<u64>,
    #[serde(rename = "sourceProvider")]
    pub source_provider: Option<String>,
    #[serde(rename = "cliDefault")]
    pub cli_default: bool,
    #[serde(rename = "costInput")]
    pub cost_input: Option<f64>,
    #[serde(rename = "costOutput")]
    pub cost_output: Option<f64>,
    #[serde(rename = "reasoningLevels")]
    pub reasoning_levels: Vec<String>,
    #[serde(rename = "supportsFastMode")]
    pub supports_fast_mode: bool,
    #[serde(rename = "smallFast")]
    pub small_fast: bool,
}

pub(super) fn provider_models(provider: &str) -> Vec<ProviderModel> {
    catalog::all_provider_models(provider)
        .into_iter()
        .map(|model| ProviderModel {
            id: model.model_id.clone(),
            name: model.label.clone(),
            recommended: model.recommended,
            reasoning: model.reasoning,
            context_window: model.context,
            source_provider: None,
            cli_default: false,
            cost_input: model.cost_input,
            cost_output: model.cost_output,
            reasoning_levels: model.reasoning_levels.clone(),
            supports_fast_mode: model.fast_mode,
            small_fast: catalog::is_small_fast_model(&model.model_id),
        })
        .collect()
}

pub(super) fn provider_model_from_agent_cli(
    model: crate::ai::agent_cli::AgentCliModel,
) -> ProviderModel {
    ProviderModel {
        id: model.id,
        name: model.name,
        recommended: model.recommended,
        reasoning: model.reasoning,
        context_window: model.context_window,
        source_provider: model.source_provider,
        cli_default: model.cli_default,
        // Agent-CLI model discovery does not provide token pricing, and
        // subscription CLIs must never be presented as having token costs.
        cost_input: None,
        cost_output: None,
        // Reasoning levels and fast support are provider capabilities, not
        // model discovery metadata; they come from the agent probe.
        reasoning_levels: Vec::new(),
        supports_fast_mode: false,
        small_fast: false,
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ProviderInfo {
    pub id: String,
    pub name: String,
    pub status: String,
}

pub(super) fn provider_infos() -> Vec<ProviderInfo> {
    launch_providers()
        .into_iter()
        .map(|provider| ProviderInfo {
            id: provider.id,
            name: provider.label,
            status: provider.status,
        })
        .collect()
}

#[tauri::command]
pub async fn list_ai_providers(_app: tauri::AppHandle) -> Result<Vec<ProviderInfo>, String> {
    Ok(provider_infos())
}

/// List available models for a provider.
#[tauri::command]
pub async fn list_provider_models(
    provider: String,
    _app: tauri::AppHandle,
) -> Result<Vec<ProviderModel>, String> {
    validate_provider_name(&provider)?;

    if provider == PROVIDER_CUSTOM {
        // The custom provider has no catalog models; its model is whatever the
        // user configured for the endpoint.
        return Ok(Vec::new());
    }

    if catalog::runtime_kind(&provider) == Some("agent_cli") {
        if crate::enterprise_policy::current().blocks_cloud_polish() {
            return Err(crate::enterprise_policy::CLOUD_POLISH_BLOCKED.to_string());
        }
        let models = crate::ai::agent_cli::list_models(&provider)
            .await
            .map_err(|error| persisted_message(&error.error).into_owned())?;
        return Ok(models
            .into_iter()
            .map(provider_model_from_agent_cli)
            .collect());
    }

    let models = provider_models(&provider);
    if models.is_empty() {
        Err(format!(
            "Unsupported provider for model listing: {}",
            provider
        ))
    } else {
        Ok(models)
    }
}
