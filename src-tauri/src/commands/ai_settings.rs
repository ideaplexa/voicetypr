use super::*;

pub(super) fn default_agent_cli_reasoning(provider: &str) -> &'static str {
    if matches!(provider, "pi" | "omp") {
        "off"
    } else if provider == "codex" {
        "medium"
    } else {
        "low"
    }
}

pub(super) fn supported_agent_cli_reasoning(provider: &str, reasoning: &str) -> bool {
    if provider == "fx" {
        return false;
    }
    matches!(reasoning, "off" | "low" | "medium")
        || (matches!(provider, "pi" | "omp" | "opencode") && reasoning == "minimal")
        || (provider == "agy" && reasoning == "high")
}

pub(super) fn normalize_agent_cli_reasoning(provider: &str, reasoning: &str) -> String {
    match reasoning {
        "high" if provider != "agy" => "medium",
        level if supported_agent_cli_reasoning(provider, level) => level,
        _ => default_agent_cli_reasoning(provider),
    }
    .to_string()
}

pub(super) fn validate_agent_cli_reasoning(provider: &str, reasoning: &str) -> Result<(), String> {
    if catalog::runtime_kind(provider) != Some("agent_cli") {
        return Err("Reasoning is not configurable for this local agent".to_string());
    }
    if !supported_agent_cli_reasoning(provider, reasoning) {
        return Err("Unsupported reasoning level".to_string());
    }
    Ok(())
}

pub(super) fn load_agent_cli_reasoning<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
) -> HashMap<String, String> {
    let mut levels = store
        .get(AGENT_CLI_REASONING_KEY)
        .and_then(|value| serde_json::from_value::<HashMap<String, String>>(value.clone()).ok())
        .unwrap_or_default();
    for provider in AGENT_CLI_PROVIDER_IDS {
        if *provider == "fx" {
            levels.remove(*provider);
            continue;
        }
        let normalized = levels
            .get(*provider)
            .map(|reasoning| normalize_agent_cli_reasoning(provider, reasoning))
            .unwrap_or_else(|| default_agent_cli_reasoning(provider).to_string());
        levels.insert(provider.to_string(), normalized);
    }
    levels
}

pub(super) fn load_agent_cli_fast_mode<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
) -> HashMap<String, bool> {
    let mut values = store
        .get(AGENT_CLI_FAST_MODE_KEY)
        .and_then(|value| serde_json::from_value::<HashMap<String, bool>>(value.clone()).ok())
        .unwrap_or_default();
    apply_agent_cli_fast_mode_defaults(&mut values);
    values
}

pub(super) fn apply_agent_cli_fast_mode_defaults(values: &mut HashMap<String, bool>) {
    for provider in AGENT_CLI_PROVIDER_IDS {
        values
            .entry(provider.to_string())
            .or_insert(*provider == "codex");
    }
}

pub(super) fn stored_selection<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
) -> (String, String) {
    let provider = store
        .get("ai_provider")
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_default();
    let model = store
        .get("ai_model")
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_default();
    (provider, model)
}

pub(super) fn load_models_by_provider<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
    current_provider: &str,
    current_model: &str,
) -> HashMap<String, String> {
    let mut models_by_provider = store
        .get("ai_models_by_provider")
        .and_then(|v| serde_json::from_value::<HashMap<String, String>>(v.clone()).ok())
        .unwrap_or_default();

    if !current_provider.is_empty()
        && selection_meets_model_requirement(current_provider, current_model)
        && !models_by_provider.contains_key(current_provider)
    {
        models_by_provider.insert(current_provider.to_string(), current_model.to_string());
    }

    models_by_provider
}

pub(super) fn remember_provider_model(
    models_by_provider: &mut HashMap<String, String>,
    provider: &str,
    model: &str,
) {
    if provider.is_empty() {
        return;
    }

    if !selection_meets_model_requirement(provider, model) {
        models_by_provider.remove(provider);
    } else {
        models_by_provider.insert(provider.to_string(), model.to_string());
    }
}

pub(super) fn selection_clears_model_reselection(provider: &str, model: &str) -> bool {
    selection_meets_model_requirement(provider, model)
}

#[derive(Debug, Serialize, Deserialize)]
pub struct AISettings {
    pub enabled: bool,
    pub provider: String,
    pub model: String,
    #[serde(rename = "hasApiKey")]
    pub has_api_key: bool,
    #[serde(rename = "modelsByProvider")]
    pub models_by_provider: HashMap<String, String>,
    #[serde(rename = "reasoningByProvider")]
    pub reasoning_by_provider: HashMap<String, String>,
    #[serde(rename = "fastModeByProvider")]
    pub fast_mode_by_provider: HashMap<String, bool>,
    #[serde(rename = "aiModelNeedsReselection")]
    pub ai_model_needs_reselection: bool,
    /// The same gate dictation uses before it runs Polish.
    #[serde(rename = "polishReady", default)]
    pub polish_ready: bool,
}

// Validation pattern for providers
lazy_static::lazy_static! {
    static ref PROVIDER_REGEX: regex::Regex = regex::Regex::new(r"^[a-zA-Z0-9_-]+$").unwrap();
}

// Providers come from a broad catalog; validate only the identifier shape here.
// Availability comes from the Rust provider/model catalog in crate::ai::providers.
pub(super) fn validate_provider_name(provider: &str) -> Result<(), String> {
    if !PROVIDER_REGEX.is_match(provider) {
        return Err("Invalid provider name format".to_string());
    }

    Ok(())
}

#[tauri::command]
pub async fn get_ai_settings(app: tauri::AppHandle) -> Result<AISettings, String> {
    read_ai_settings(&app, None)
}

#[tauri::command]
pub async fn get_ai_settings_for_provider(
    provider: String,
    app: tauri::AppHandle,
) -> Result<AISettings, String> {
    validate_provider_name(&provider)?;
    read_ai_settings(&app, Some(provider))
}

pub(super) fn read_ai_settings(
    app: &tauri::AppHandle,
    requested: Option<String>,
) -> Result<AISettings, String> {
    let store = app.store("settings").map_err(|e| e.to_string())?;

    let enabled = store
        .get("ai_enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    // The active view resolves ai_model directly. A provider-specific view
    // uses its remembered model, even if it is also the active provider.
    let (current_provider, mut current_model) = stored_selection(&store);
    if requested.is_none() {
        current_model =
            catalog::resolve_model(&current_provider, &current_model).unwrap_or(current_model);
    }
    let models_by_provider: HashMap<_, _> =
        load_models_by_provider(&store, &current_provider, &current_model)
            .into_iter()
            .map(|(provider, model)| {
                let model = catalog::resolve_model(&provider, &model).unwrap_or(model);
                (provider, model)
            })
            .collect();
    let mut reasoning_by_provider = load_agent_cli_reasoning(&store);
    reasoning_by_provider.extend(
        crate::ai::native_settings::effective_native_reasoning_by_provider(
            &store,
            &models_by_provider,
        ),
    );
    let mut fast_mode_by_provider = load_agent_cli_fast_mode(&store);
    fast_mode_by_provider.extend(crate::ai::native_settings::load_native_fast_mode(&store));

    let (provider, model) = match requested {
        Some(provider) => {
            let model = models_by_provider
                .get(&provider)
                .cloned()
                .unwrap_or_default();
            (provider, model)
        }
        None => (current_provider, current_model),
    };
    let ai_model_needs_reselection = store
        .get("ai_model_needs_reselection")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let has_api_key = has_provider_config(&provider, &store)?;

    Ok(AISettings {
        enabled,
        provider,
        model,
        has_api_key,
        models_by_provider,
        reasoning_by_provider,
        fast_mode_by_provider,
        ai_model_needs_reselection,
        polish_ready: has_ai_model_and_key(app)?,
    })
}

#[tauri::command]
pub async fn update_ai_settings(
    enabled: bool,
    provider: String,
    model: String,
    app: tauri::AppHandle,
) -> Result<(), String> {
    // Allow empty provider and model for deselection
    if !provider.is_empty() {
        validate_provider_name(&provider)?;
    }

    // Don't allow enabling without a model selected
    if enabled && !selection_meets_model_requirement(&provider, &model) {
        log::warn!("Attempted to enable AI enhancement without a model selected");
        return Err("Please select a model before enabling AI enhancement".to_string());
    }

    // Subscription CLIs authenticate out of band. Only the two compatible
    // routes consult settings for a configured endpoint in lieu of a key.
    if enabled && catalog::runtime_kind(&provider) != Some("agent_cli") {
        let configured = match provider.as_str() {
            "openai" | PROVIDER_CUSTOM => {
                let store = app.store("settings").map_err(|e| e.to_string())?;
                has_provider_config(&provider, &store)?
            }
            _ => has_cached_key(&provider)?,
        };
        if !configured {
            if provider == PROVIDER_CUSTOM {
                log::warn!(
                    "Attempted to enable AI enhancement without cached API key or configured base URL for provider: {}",
                    provider
                );
            } else {
                log::warn!(
                    "Attempted to enable AI enhancement without cached API key for provider: {}",
                    provider
                );
            }
            return Err("API key not found. Please add an API key first.".to_string());
        }
    }

    persist_settings_and_invalidate(
        &app,
        |store| {
            let mut models_by_provider = load_models_by_provider(store, &provider, &model);
            remember_provider_model(&mut models_by_provider, &provider, &model);

            crate::ai::native_settings::maybe_set_fast_default_reasoning(
                store, enabled, &provider, &model,
            );
            store.set("ai_enabled", json!(enabled));
            store.set("ai_provider", json!(provider));
            store.set("ai_model", json!(model));
            store.set("ai_models_by_provider", json!(models_by_provider));
            if selection_clears_model_reselection(&provider, &model) {
                store.set("ai_model_needs_reselection", json!(false));
            }
            let options = if enabled {
                crate::ai::starting_style::take_enabled_options(store)
            } else {
                EnhancementOptions::default_for_ai_enabled(false)
            };
            store.set(
                "enhancement_options",
                serde_json::to_value(options)
                    .map_err(|e| format!("Failed to serialize enhancement options: {}", e))?,
            );
            if !enabled {
                store.set(
                    "final_text_language",
                    json!(FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT),
                );
                store.set("transcription_task", json!(TRANSCRIPTION_TASK_TRANSCRIBE));
            }

            Ok(())
        },
        |e| format!("Failed to save AI settings: {}", e),
    )
    .await?;

    log::info!(
        "AI settings updated: enabled={}, provider={}, model={}",
        enabled,
        provider,
        model
    );

    Ok(())
}

#[tauri::command]
pub async fn update_agent_cli_reasoning(
    provider: String,
    reasoning: String,
    app: tauri::AppHandle,
) -> Result<(), String> {
    validate_provider_name(&provider)?;
    validate_agent_cli_reasoning(&provider, &reasoning)?;
    persist_settings_and_invalidate(
        &app,
        |store| {
            let mut levels = load_agent_cli_reasoning(store);
            levels.insert(provider.clone(), reasoning.clone());
            store.set(AGENT_CLI_REASONING_KEY, json!(levels));
            Ok(())
        },
        |error| format!("Failed to save reasoning level: {error}"),
    )
    .await
}

#[tauri::command]
pub async fn update_agent_cli_fast_mode(
    provider: String,
    enabled: bool,
    app: tauri::AppHandle,
) -> Result<(), String> {
    validate_provider_name(&provider)?;
    if !supports_fast_mode(&provider) {
        return Err("Fast mode is not supported by this local agent".to_string());
    }
    persist_settings_and_invalidate(
        &app,
        |store| {
            let mut values = load_agent_cli_fast_mode(store);
            values.insert(provider.clone(), enabled);
            store.set(AGENT_CLI_FAST_MODE_KEY, json!(values));
            Ok(())
        },
        |error| format!("Failed to save fast mode: {error}"),
    )
    .await
}

#[tauri::command]
pub async fn disable_ai_enhancement(app: tauri::AppHandle) -> Result<(), String> {
    persist_settings_and_invalidate(
        &app,
        |store| {
            store.set("ai_enabled", json!(false));
            store.set(
                "enhancement_options",
                serde_json::to_value(EnhancementOptions {
                    preset: crate::ai::prompts::EnhancementPreset::PersonalDictation,
                })
                .map_err(|e| format!("Failed to serialize enhancement options: {}", e))?,
            );
            store.set(
                "final_text_language",
                json!(FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT),
            );
            store.set("transcription_task", json!(TRANSCRIPTION_TASK_TRANSCRIBE));

            Ok(())
        },
        |e| format!("Failed to save AI settings: {}", e),
    )
    .await?;

    log::info!("AI enhancement disabled");

    Ok(())
}

pub async fn get_enhancement_options_for_ai_enabled(
    app: tauri::AppHandle,
    ai_enabled: bool,
) -> Result<EnhancementOptions, String> {
    let store = app.store("settings").map_err(|e| e.to_string())?;
    let has_model_and_key = has_ai_model_and_key(&app)?;
    let builtin_polish = crate::ai::builtin::active(&app, has_model_and_key);
    let local_light_ready = crate::local_polish::light::standalone_ready(&app, has_model_and_key);
    let stored_options = store.get("enhancement_options");
    let options = crate::ai::prompts::enhancement_options_for_availability(
        stored_options.as_ref(),
        ai_enabled || builtin_polish,
        local_light_ready,
    )?;

    let settings = load_writing_settings(&app)?;
    let effective = crate::writing::resolve_pipeline_config(
        &settings,
        options.preset,
        FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
        None,
        crate::writing::PipelineAiState {
            stored_ai_enabled: ai_enabled,
            has_model_and_key,
            builtin_polish,
            local_light_ready,
        },
    );

    Ok(EnhancementOptions {
        preset: effective.preset,
    })
}

#[tauri::command]
pub async fn get_enhancement_options(app: tauri::AppHandle) -> Result<EnhancementOptions, String> {
    let store = app.store("settings").map_err(|e| e.to_string())?;
    let ai_enabled = store
        .get("ai_enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    drop(store);
    get_enhancement_options_for_ai_enabled(app, ai_enabled).await
}

#[tauri::command]
pub async fn update_enhancement_options(
    options: EnhancementOptions,
    app: tauri::AppHandle,
) -> Result<(), String> {
    persist_settings_and_invalidate(
        &app,
        |store| {
            store.set(
                "enhancement_options",
                serde_json::to_value(&options)
                    .map_err(|e| format!("Failed to serialize options: {}", e))?,
            );

            Ok(())
        },
        |e| format!("Failed to save enhancement options: {}", e),
    )
    .await?;

    let _ = app.emit("polish-options-changed", ());
    log::info!("Enhancement options updated: preset={:?}", options.preset);

    Ok(())
}

#[tauri::command]
pub async fn get_writing_settings(app: tauri::AppHandle) -> Result<WritingSettings, String> {
    load_writing_settings(&app)
}

#[tauri::command]
pub fn get_spoken_punctuation_commands() -> Vec<SpokenPunctuationLanguage> {
    spoken_punctuation_reference()
}

#[tauri::command]
pub async fn update_writing_settings(
    settings: WritingSettings,
    app: tauri::AppHandle,
) -> Result<(), String> {
    save_writing_settings(&app, &settings)?;
    // Writing settings are persisted by writing::settings; keep one invalidation immediately after that save.
    crate::commands::audio::invalidate_recording_config_cache(&app).await;
    Ok(())
}

pub(super) fn custom_base_url<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
) -> Option<String> {
    store
        .get(CUSTOM_BASE_URL_KEY)
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .or_else(|| {
            store
                .get(LEGACY_OPENAI_BASE_URL_KEY)
                .and_then(|v| v.as_str().map(|s| s.to_string()))
        })
}

pub(super) fn custom_no_auth<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
) -> Option<bool> {
    store
        .get(CUSTOM_NO_AUTH_KEY)
        .and_then(|v| v.as_bool())
        .or_else(|| {
            store
                .get(LEGACY_OPENAI_NO_AUTH_KEY)
                .and_then(|v| v.as_bool())
        })
}

pub(super) fn custom_base_url_from_settings<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
) -> Option<String> {
    app.store("settings")
        .ok()
        .and_then(|store| custom_base_url(&store))
}

pub(super) fn custom_no_auth_from_settings<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    has_key: bool,
) -> bool {
    app.store("settings")
        .ok()
        .and_then(|store| custom_no_auth(&store))
        .unwrap_or(!has_key)
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct OpenAIConfig {
    #[serde(rename = "baseUrl")]
    pub base_url: String,
    #[serde(rename = "noAuth")]
    pub no_auth: bool,
}

#[derive(Deserialize)]
pub struct SetOpenAIConfigArgs {
    #[serde(alias = "baseUrl", alias = "base_url")]
    pub base_url: String,
    #[serde(alias = "noAuth", alias = "no_auth")]
    pub no_auth: Option<bool>,
}

#[tauri::command]
pub async fn set_openai_config(
    app: tauri::AppHandle,
    args: SetOpenAIConfigArgs,
) -> Result<(), String> {
    validate_custom_base_url(&args.base_url)?;
    let store = app.store("settings").map_err(|e| e.to_string())?;
    store.set(
        CUSTOM_BASE_URL_KEY,
        serde_json::Value::String(args.base_url),
    );
    if let Some(no_auth) = args.no_auth {
        // Backward-compatibility: accept but not required
        store.set(CUSTOM_NO_AUTH_KEY, serde_json::Value::Bool(no_auth));
    }
    store
        .save()
        .map_err(|e| format!("Failed to save AI settings: {}", e))?;
    crate::commands::ai_lifecycle::invalidate();
    Ok(())
}

#[tauri::command]
pub async fn get_openai_config(app: tauri::AppHandle) -> Result<OpenAIConfig, String> {
    let store = app.store("settings").map_err(|e| e.to_string())?;
    let base_url = custom_base_url(&store).unwrap_or_else(|| DEFAULT_OPENAI_BASE_URL.to_string());
    let no_auth = custom_no_auth(&store).unwrap_or(false);
    Ok(OpenAIConfig { base_url, no_auth })
}
