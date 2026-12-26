use super::*;
use crate::secure_store::custom_ai;
use tauri::{AppHandle, Runtime};

const GENERATION: &str = "ai_custom_generation";
const FAILED: &str = "Could not save custom provider configuration";

fn binding(generation: &str, endpoint: &str, no_auth: bool) -> String {
    json!([generation, endpoint.trim_end_matches('/'), no_auth]).to_string()
}

pub(in crate::commands) fn resolve<R: Runtime>(
    app: &AppHandle<R>,
    legacy_fallback: bool,
) -> Result<(OpenAiCompatibleConfig, Option<String>), AiProviderError> {
    use AiProviderError::{BadResponse, MissingApiKey};
    let store = app.store("settings").map_err(|_| MissingApiKey)?;
    let generation = store.get(GENERATION);
    let endpoint = match custom_base_url(&store) {
        Some(endpoint) => endpoint,
        None if legacy_fallback || generation.is_some() => return Err(MissingApiKey),
        None => DEFAULT_OPENAI_BASE_URL.to_string(),
    };
    validate_custom_base_url(&endpoint).map_err(|_| BadResponse)?;
    let no_auth = custom_no_auth(&store);
    let (key, saved_binding) = custom_ai::read(app).map_err(|_| MissingApiKey)?;
    if store.get(GENERATION) != generation {
        return Err(MissingApiKey);
    }
    let no_auth = no_auth.unwrap_or(key.is_none());
    match (generation, saved_binding) {
        // Only pre-migration configurations have neither marker.
        (None, None) => {}
        (Some(serde_json::Value::String(id)), Some(saved))
            if saved == binding(&id, &endpoint, no_auth) => {}
        _ => return Err(MissingApiKey),
    }
    let key = if no_auth {
        None
    } else {
        Some(key.ok_or(MissingApiKey)?)
    };
    Ok((OpenAiCompatibleConfig::custom(endpoint, no_auth), key))
}

struct CustomConfig {
    endpoint: String,
    model: String,
    key: Option<String>,
    enabled: bool,
}

impl CustomConfig {
    async fn validate(
        base_url: &str,
        model: &str,
        api_key: &str,
        enabled: bool,
    ) -> Result<Self, String> {
        let endpoint = base_url.trim().trim_end_matches('/').to_owned();
        validate_custom_base_url(&endpoint)?;
        let model = resolve_custom_validation_model(Some(model), None)?;
        let key = (!api_key.trim().is_empty()).then(|| api_key.trim().to_owned());
        run_openai_chat_probe(
            &shared_ai_client(),
            &endpoint,
            &model,
            key.as_deref(),
            key.is_none(),
        )
        .await?;
        Ok(Self {
            endpoint,
            model,
            key,
            enabled,
        })
    }

    fn commit<R: Runtime>(
        self,
        app: &AppHandle<R>,
        cache: &Mutex<HashMap<String, String>>,
    ) -> Result<(), String> {
        let store = app.store("settings").map_err(|_| FAILED)?;
        let mut cache = cache.lock().map_err(|_| FAILED)?;
        let id = uuid::Uuid::new_v4().to_string();
        let no_auth = self.key.is_none();
        let tag = binding(&id, &self.endpoint, no_auth);
        let mut models = load_models_by_provider(&store, PROVIDER_CUSTOM, &self.model);
        remember_provider_model(&mut models, PROVIDER_CUSTOM, &self.model);
        let mut changes = vec![
            (GENERATION, Some(json!(id))),
            (CUSTOM_BASE_URL_KEY, Some(json!(self.endpoint))),
            (CUSTOM_NO_AUTH_KEY, Some(json!(no_auth))),
            ("ai_provider", Some(json!(PROVIDER_CUSTOM))),
            ("ai_model", Some(json!(self.model))),
            ("ai_models_by_provider", Some(json!(models))),
            ("ai_enabled", Some(json!(self.enabled))),
            ("ai_model_needs_reselection", Some(json!(false))),
        ];
        // Match update_ai_settings without staging changes in the live store.
        let options = if self.enabled {
            changes.push((crate::ai::starting_style::KEY, None));
            crate::ai::starting_style::enabled_options(&store)
        } else {
            changes.push((
                "final_text_language",
                Some(json!(FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT)),
            ));
            changes.push((
                "transcription_task",
                Some(json!(TRANSCRIPTION_TASK_TRANSCRIBE)),
            ));
            EnhancementOptions::default_for_ai_enabled(false)
        };
        changes.push(("enhancement_options", Some(json!(options))));
        custom_ai::commit(app, self.key.as_deref(), &tag, || {
            store.save_changes(changes).map_err(|_| ())
        })?;
        if let Some(key) = self.key {
            cache.insert(custom_ai::KEY.into(), key);
        } else {
            cache.remove(custom_ai::KEY);
        }
        Ok(())
    }
}

#[tauri::command]
pub async fn save_custom_ai_provider_config(
    app: AppHandle,
    base_url: String,
    model: String,
    api_key: String,
    enabled: bool,
) -> Result<(), String> {
    let config = CustomConfig::validate(&base_url, &model, &api_key, enabled).await?;
    let saving = app.clone();
    tauri::async_runtime::spawn_blocking(move || config.commit(&saving, &API_KEY_CACHE))
        .await
        .map_err(|_| FAILED)??;
    crate::commands::ai_lifecycle::invalidate();
    crate::commands::audio::invalidate_recording_config_cache(&app).await;
    crate::menu::runtime::refresh(&app);
    let _ = app.emit("settings-changed", ());
    Ok(())
}

#[cfg(test)]
#[path = "ai_custom_tests.rs"]
mod tests;
