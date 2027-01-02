use crate::model_lifecycle::{ModelLifecycle, ModelSuccessor};
use crate::parakeet::{ParakeetManager, ParakeetModelStatus};
use crate::secure_store;
use crate::whisper::manager::{ModelInfo, WhisperManager};
use tauri::async_runtime::RwLock;
use tauri::{AppHandle, Manager, State};

use super::downloads::ModelEngine;

#[derive(serde::Serialize)]
pub struct ModelStatusResponse {
    pub models: Vec<UnifiedModelInfo>,
}

#[derive(Clone, serde::Serialize)]
pub struct UnifiedModelInfo {
    pub name: String,
    pub display_name: String,
    pub size: u64,
    pub url: String,
    pub sha256: String,
    pub downloaded: bool,
    pub speed_score: u8,
    pub accuracy_score: u8,
    pub recommended: bool,
    pub engine: String,
    pub kind: String,
    pub requires_setup: bool,
    pub available_models: Option<Vec<crate::cloud_stt::CloudSttModel>>,
    pub underlying_model: Option<String>,
    pub supported_languages: Option<Vec<String>>,
    pub runtime: Option<String>,
    pub gpu_controls_available: bool,
    /// Bytes of the update offered over an earlier verified download.
    pub update_size: Option<u64>,
    pub lifecycle: ModelLifecycle,
    pub successor: Option<ModelSuccessor>,
}

#[derive(serde::Serialize)]
pub struct ParakeetVocabularyStatusResponse {
    pub supported: bool,
    pub ready: bool,
}

/// The desktop catalog includes TinyASR on every CPU. Its packs are managed separately.
#[tauri::command]
pub async fn get_model_status(app: tauri::AppHandle) -> Result<ModelStatusResponse, String> {
    // Filesystem and keychain checks run off the async runtime; the whisper
    // write lock is held only while its downloaded flags are refreshed.
    tauri::async_runtime::spawn_blocking(move || collect_model_status(&app))
        .await
        .map_err(|e| format!("Model status task failed: {e}"))
}

fn collect_model_status(app: &AppHandle) -> ModelStatusResponse {
    log::debug!("[GET_MODEL_STATUS] Refreshing downloaded status...");

    let whisper_models: Vec<_> = {
        let whisper_state = app.state::<RwLock<WhisperManager>>();
        let mut manager = whisper_state.blocking_write();
        manager.refresh_downloaded_status();
        let listed = manager.get_listed_models();
        listed
            .into_iter()
            .map(|(name, info)| {
                let update_size = manager.update_size(&name);
                (name, info, update_size)
            })
            .collect()
    };

    let mut models: Vec<UnifiedModelInfo> = whisper_models
        .into_iter()
        .map(|(name, info, update_size)| convert_whisper_model(name, info, update_size))
        .collect();

    let parakeet_manager = app.state::<ParakeetManager>();
    use tauri_plugin_store::StoreExt;
    let selected = app
        .store("settings")
        .ok()
        .and_then(|store| store.get("current_model"));
    let parakeet_models = parakeet_manager.list_models_for_selection(
        selected
            .as_ref()
            .and_then(|v| v.as_str())
            .unwrap_or_default(),
    );
    models.extend(parakeet_models.into_iter().map(convert_parakeet_model));

    models.push(crate::tinyasr::manager::model_info(app));
    // Inject cloud providers (e.g., Soniox)
    models.extend(collect_cloud_models(app));

    // Sort with local models first (by size), cloud models afterwards
    models.sort_by(|a, b| {
        let a_key = (a.kind == "cloud", a.size);
        let b_key = (b.kind == "cloud", b.size);
        a_key.cmp(&b_key)
    });

    log::debug!("[GET_MODEL_STATUS] Returning {} models", models.len());

    ModelStatusResponse { models }
}

#[tauri::command]
pub async fn get_parakeet_vocabulary_status(
    app: AppHandle,
    parakeet_manager: State<'_, ParakeetManager>,
) -> Result<ParakeetVocabularyStatusResponse, String> {
    if !cfg!(target_os = "macos") {
        return Ok(ParakeetVocabularyStatusResponse {
            supported: false,
            ready: false,
        });
    }
    match parakeet_manager.status(&app).await {
        Ok(response) => {
            let Some(status) = ParakeetManager::vocabulary_status_from_response(&response) else {
                return Err(format!("Unexpected Parakeet response: {:?}", response));
            };
            Ok(ParakeetVocabularyStatusResponse {
                supported: status.supported,
                ready: status.ready,
            })
        }
        Err(err) => Err(format!("Failed to get Parakeet vocabulary status: {}", err)),
    }
}

fn convert_whisper_model(
    name: String,
    info: ModelInfo,
    update_size: Option<u64>,
) -> UnifiedModelInfo {
    UnifiedModelInfo {
        name,
        display_name: info.display_name.clone(),
        size: info.size,
        url: info.url.clone(),
        sha256: info.sha256.clone(),
        downloaded: info.downloaded,
        speed_score: info.speed_score,
        accuracy_score: info.accuracy_score,
        recommended: info.recommended,
        engine: ModelEngine::Whisper.as_str().to_string(),
        kind: "local".to_string(),
        requires_setup: false,
        underlying_model: None,
        supported_languages: None,
        runtime: None,
        gpu_controls_available: cfg!(target_os = "windows"),
        available_models: None,
        update_size,
        lifecycle: info.lifecycle,
        successor: info.successor,
    }
}

fn convert_parakeet_model(status: ParakeetModelStatus) -> UnifiedModelInfo {
    UnifiedModelInfo {
        name: status.name,
        display_name: status.display_name,
        size: status.size,
        url: status.url,
        sha256: status.sha256,
        downloaded: status.downloaded,
        speed_score: status.speed_score,
        accuracy_score: status.accuracy_score,
        recommended: status.recommended,
        engine: ModelEngine::Parakeet.as_str().to_string(),
        kind: "local".to_string(),
        requires_setup: false,
        underlying_model: None,
        supported_languages: Some(status.supported_languages),
        runtime: Some(status.runtime),
        gpu_controls_available: false,
        available_models: None,
        update_size: status.update_size,
        lifecycle: status.lifecycle,
        successor: status.successor,
    }
}

fn collect_cloud_models(app: &AppHandle) -> Vec<UnifiedModelInfo> {
    crate::cloud_stt::CloudProvider::ALL
        .iter()
        .map(|provider| {
            let has_key =
                secure_store::secure_has(app, provider.key_name()).unwrap_or_else(|err| {
                    log::warn!(
                        "[GET_MODEL_STATUS] Failed to check {} key presence: {}",
                        provider.display_name(),
                        err
                    );
                    false
                });
            UnifiedModelInfo {
                name: provider.id().to_string(),
                display_name: provider.display_name().to_string(),
                size: 0,
                url: String::new(),
                sha256: String::new(),
                downloaded: has_key,
                speed_score: provider.speed_score(),
                accuracy_score: provider.accuracy_score(),
                recommended: matches!(provider, crate::cloud_stt::CloudProvider::Soniox),
                engine: provider.id().to_string(),
                kind: "cloud".to_string(),
                requires_setup: !has_key,
                underlying_model: Some(provider.selected_model(app).id.to_string()),
                supported_languages: None,
                runtime: None,
                gpu_controls_available: false,
                available_models: Some(provider.available_models().to_vec()),
                update_size: None,
                lifecycle: ModelLifecycle::Active,
                successor: None,
            }
        })
        .collect()
}

/// Persist a curated cloud STT API model for one provider without changing
/// `current_model` / `current_model_engine` (those stay as the provider id).
#[tauri::command]
pub async fn set_cloud_stt_model(
    app: AppHandle,
    provider_id: String,
    model_id: String,
) -> Result<(), String> {
    let provider = crate::cloud_stt::CloudProvider::from_id(&provider_id)
        .ok_or_else(|| format!("Unknown cloud STT provider '{}'", provider_id.trim()))?;
    let model = provider.model_by_id(model_id.trim()).ok_or_else(|| {
        format!(
            "Unknown {} model '{}'",
            provider.display_name(),
            model_id.trim()
        )
    })?;

    crate::commands::settings::persist_settings_and_invalidate(
        &app,
        |store| {
            let mut models_by_provider = crate::cloud_stt::stored_models_by_provider(store);
            models_by_provider.insert(provider.id().to_string(), model.id.to_string());
            store.set(
                crate::cloud_stt::CLOUD_STT_MODELS_BY_PROVIDER_KEY,
                serde_json::json!(models_by_provider),
            );
            Ok(())
        },
        |e| format!("Failed to save cloud STT model: {}", e),
    )
    .await?;

    log::info!(
        "Cloud STT model updated: provider={}, model={}",
        provider.id(),
        model.id
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A new Apple Silicon install sees five local rows: the active Whisper
    /// Turbo, three active Parakeet/Cohere rows, and TinyASR.
    #[test]
    fn apple_silicon_new_install_has_five_active_local_rows() {
        let dir = tempfile::tempdir().unwrap();
        let whisper =
            WhisperManager::new_for_platform(dir.path().to_path_buf(), "macos", "aarch64");
        let mut names: Vec<String> = whisper.get_listed_models().into_keys().collect();
        names.extend(
            crate::parakeet::models::catalog_for_platform("macos", "aarch64")
                .into_iter()
                .filter(|model| model.lifecycle.listed(false))
                .map(|model| model.id.to_string()),
        );
        names.push("tinyasr".to_string());
        names.sort();
        assert_eq!(
            names,
            [
                "cohere-transcribe-2-8bit",
                "cohere-transcribe-2-nano-8bit",
                "large-v3-turbo",
                "parakeet-ultra",
                "tinyasr",
            ]
        );
    }
}
