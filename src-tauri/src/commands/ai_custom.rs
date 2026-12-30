use super::*;
use crate::secure_store::custom_ai;
use tauri::{AppHandle, Runtime};

use custom_ai::GENERATION;
const FAILED: &str = "Could not save custom provider configuration";

fn binding(generation: &str, endpoint: &str, no_auth: bool, model: Option<&str>) -> String {
    let endpoint = endpoint.trim_end_matches('/');
    match model {
        Some(model) => json!([generation, endpoint, no_auth, model]),
        // Existing records and legacy endpoint-only configurations.
        None => json!([generation, endpoint, no_auth]),
    }
    .to_string()
}

fn current_model<R: Runtime>(store: &tauri_plugin_store::Store<R>) -> Option<String> {
    let (provider, model) = stored_selection(store);
    if provider == PROVIDER_CUSTOM {
        Some(model)
    } else {
        load_models_by_provider(store, &provider, &model).remove(PROVIDER_CUSTOM)
    }
}

// Startup migration runs before the in-memory native key cache is populated.
pub(crate) fn openai_fallback_at_startup<R: Runtime>(app: &AppHandle<R>) -> bool {
    custom_base_url_from_settings(app).is_some()
        && !crate::secure_store::secure_has(app, &provider_key_name("openai")).unwrap_or(false)
}

pub(super) fn selection_generation<R: Runtime>(
    app: &AppHandle<R>,
) -> Result<Option<serde_json::Value>, String> {
    Ok(app.store("settings").map_err(|_| FAILED)?.get(GENERATION))
}

/// Serialize the entire selection mutation (including the remembered models
/// map) with custom commits. Recheck after locking, even for disabled saves.
pub(super) fn lock_selection<R: Runtime>(
    app: &AppHandle<R>,
    provider: &str,
    model: &str,
    enabled: bool,
    previous: Option<serde_json::Value>,
) -> Result<std::sync::MutexGuard<'static, HashMap<String, String>>, String> {
    let guard = API_KEY_CACHE.lock().map_err(|_| FAILED)?;
    let fallback = provider == "openai" && !guard.contains_key(&provider_key_name("openai"));
    if provider == PROVIDER_CUSTOM || fallback {
        let generation = selection_generation(app)?;
        if previous != generation
            || ((enabled || generation.is_some()) && resolve(app, Some(model)).is_err())
        {
            return Err("Save the model with the custom provider configuration".into());
        }
    }
    Ok(guard)
}

pub(in crate::commands) fn resolve<R: Runtime>(
    app: &AppHandle<R>,
    expected_model: Option<&str>,
) -> Result<(OpenAiCompatibleConfig, Option<String>), AiProviderError> {
    use AiProviderError::{BadResponse, MissingApiKey};
    let store = app.store("settings").map_err(|_| MissingApiKey)?;
    let generation = store.get(GENERATION);
    let endpoint = match custom_base_url(&store) {
        Some(endpoint) => endpoint,
        None => return Err(MissingApiKey),
    };
    validate_custom_base_url(&endpoint).map_err(|_| BadResponse)?;
    let current = current_model(&store);
    if let (Some(expected), Some(model)) = (expected_model, current.as_deref()) {
        if model != expected {
            return Err(AiProviderError::InvalidModel);
        }
    }
    let no_auth = custom_no_auth(&store);
    let (key, saved_binding) = custom_ai::read(app, generation.as_ref().and_then(|v| v.as_str()))
        .map_err(|_| MissingApiKey)?;
    if store.get(GENERATION) != generation {
        return Err(MissingApiKey);
    }
    let no_auth = no_auth.unwrap_or(false);
    match (generation, saved_binding) {
        // Only pre-migration configurations have neither marker.
        (None, None) => {}
        (Some(serde_json::Value::String(id)), Some(saved))
            if saved == binding(&id, &endpoint, no_auth, current.as_deref())
                || saved == binding(&id, &endpoint, no_auth, None) => {}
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
        crate::ai::openai_compatible::validate_resolved_endpoint_ips(&endpoint)
            .await
            .map_err(|err| err.to_string())?;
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
        let tag = binding(&id, &self.endpoint, no_auth, Some(&self.model));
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
        let previous = store.get(GENERATION);
        custom_ai::commit(
            app,
            previous.as_ref().and_then(|v| v.as_str()),
            Some((&id, self.key.as_deref(), &tag)),
            || store.save_changes(changes).map_err(|_| ()),
        )?;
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
    tauri::async_runtime::spawn_blocking(move || {
        let _settings = crate::commands::settings::SETTINGS_SAVE_LOCK.blocking_lock();
        config.commit(&saving, &API_KEY_CACHE)
    })
    .await
    .map_err(|_| FAILED)??;
    let _ = app.emit("api-key-saved", json!({"provider": PROVIDER_CUSTOM}));
    notify(&app).await;
    Ok(())
}

async fn notify(app: &AppHandle) {
    crate::commands::ai_lifecycle::invalidate();
    crate::commands::audio::invalidate_recording_config_cache(app).await;
    crate::menu::runtime::refresh(app);
    let _ = app.emit("settings-changed", ());
}

/// Compatibility edits may retain a credential at the same destination only.
/// Removing authentication explicitly is distinct from deleting a required key.
fn edit<R: Runtime>(
    app: &AppHandle<R>,
    args: Option<SetOpenAIConfigArgs>,
    cache: &Mutex<HashMap<String, String>>,
) -> Result<(), String> {
    let store = app.store("settings").map_err(|_| FAILED)?;
    let mut cache = cache.lock().map_err(|_| FAILED)?;
    let previous = store.get(GENERATION);
    let id = uuid::Uuid::new_v4().to_string();
    let mut changes = vec![(GENERATION, Some(json!(id)))];
    let tag = if let Some(args) = args {
        let endpoint = args.base_url.trim().trim_end_matches('/');
        validate_custom_base_url(endpoint)?;
        let same = custom_base_url(&store).is_some_and(|url| url.trim_end_matches('/') == endpoint);
        if same
            && (args.no_auth.is_none()
                || args.no_auth == Some(custom_no_auth(&store).unwrap_or(false)))
        {
            return Ok(());
        }
        if args.no_auth != Some(true) {
            return Err(
                "Save the endpoint with a new API key or explicitly choose no authentication"
                    .into(),
            );
        }
        changes.push((CUSTOM_BASE_URL_KEY, Some(json!(endpoint))));
        changes.push((CUSTOM_NO_AUTH_KEY, Some(json!(true))));
        Some(binding(
            &id,
            endpoint,
            true,
            current_model(&store).as_deref(),
        ))
    } else if let Some((route, _)) = resolve(app, None).ok().filter(|(route, _)| route.no_auth) {
        // Keep intentional no-auth, retiring any stale or staged keys.
        Some(binding(
            &id,
            &route.base_url,
            true,
            current_model(&store).as_deref(),
        ))
    } else {
        // A fresh tombstone prevents fallback to a legacy key even if cleanup
        // is interrupted after the settings rename.
        changes.push((CUSTOM_NO_AUTH_KEY, Some(json!(false))));
        if store.get("ai_provider") == Some(json!(PROVIDER_CUSTOM)) {
            changes.push(("ai_enabled", Some(json!(false))));
        }
        None
    };
    custom_ai::commit(
        app,
        previous.as_ref().and_then(|v| v.as_str()),
        tag.as_deref().map(|tag| (id.as_str(), None, tag)),
        || store.save_changes(changes).map_err(|_| ()),
    )?;
    cache.remove(custom_ai::KEY);
    Ok(())
}

pub(in crate::commands) async fn edit_config(
    app: AppHandle,
    args: Option<SetOpenAIConfigArgs>,
) -> Result<(), String> {
    let saving = app.clone();
    tauri::async_runtime::spawn_blocking(move || edit(&saving, args, &API_KEY_CACHE))
        .await
        .map_err(|_| FAILED)??;
    notify(&app).await;
    Ok(())
}

#[cfg(test)]
#[path = "ai_custom_tests.rs"]
mod tests;
