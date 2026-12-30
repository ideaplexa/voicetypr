mod execution;
mod schema;

use serde_json::{json, Value};
use tauri::async_runtime::{Mutex as AsyncMutex, RwLock as AsyncRwLock};
use tauri::{AppHandle, Manager};

use super::project_vocab::extract_project_vocabulary;
use super::protocol::ToolExecution;
use crate::commands::settings::get_settings;
use crate::parakeet::ParakeetManager;
use crate::whisper::cache::TranscriberCache;
use crate::whisper::manager::WhisperManager;

#[cfg(test)]
pub(crate) use execution::reload_settings_store;
#[cfg(not(test))]
use execution::reload_settings_store;
#[cfg(test)]
pub(super) use execution::{cli_dictation_allowed, polish_tool};
use execution::{dictate_tool, transcribe_file_tool};
pub(crate) use execution::{
    ensure_audio_license, ensure_local_file_transcription, validate_audio_file_path,
};
pub(crate) use schema::{tool_definitions, validate_tool_call};

pub(crate) const SPEAK_TOOL: &str = "voicetypr_speak";
pub(crate) const POLISH_TOOL: &str = "voicetypr_polish";
pub(crate) const STATUS_TOOL: &str = "voicetypr_status";
pub(crate) const TRANSCRIBE_TOOL: &str = "voicetypr_transcribe_file";
pub(crate) const DICTATE_TOOL: &str = "voicetypr_dictate";
pub(crate) const PROJECT_VOCAB_TOOL: &str = "voicetypr_project_vocabulary";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TranscribeFileArgs {
    pub path: String,
    pub language: Option<String>,
    pub apply_writing: bool,
    pub packs: Vec<String>,
    pub project_root: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DictateArgs {
    pub max_seconds: u64,
    pub language: Option<String>,
    pub apply_writing: bool,
    pub project_root: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProjectVocabularyArgs {
    pub project_root: String,
    pub max_terms: usize,
}

// Keep free-form input out of Debug output.
pub(crate) struct PolishArgs {
    text: String,
    app_category: Option<crate::ai::polish_cli::Category>,
    language: Option<String>,
    project_root: Option<String>,
}

pub(crate) enum ValidatedToolCall {
    Speak(crate::speech_out::SpeechRequest),
    Polish(PolishArgs),
    Status,
    TranscribeFile(TranscribeFileArgs),
    Dictate(DictateArgs),
    ProjectVocabulary(ProjectVocabularyArgs),
}

pub(crate) struct ProductionExecutor {
    context: Option<tauri::Context<tauri::Wry>>,
    app: Option<tauri::App<tauri::Wry>>,
}

impl ProductionExecutor {
    pub(crate) fn new(context: tauri::Context<tauri::Wry>) -> Self {
        Self {
            context: Some(context),
            app: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn without_context_for_tests() -> Self {
        Self {
            context: None,
            app: None,
        }
    }

    async fn ensure_app(&mut self) -> Result<AppHandle, String> {
        if let Some(app) = self.app.as_ref() {
            return Ok(app.handle().clone());
        }
        let context = self
            .context
            .take()
            .ok_or_else(|| "MCP app context is unavailable".to_string())?;
        let app = crate::cli::build_cli_app(context)
            .await
            .map_err(|error| error.to_string())?;
        let handle = app.handle().clone();
        let data_dir = handle
            .path()
            .app_data_dir()
            .map_err(|error| error.to_string())?;
        crate::recording::file_jobs::startup(data_dir).await;

        self.app = Some(app);
        Ok(handle)
    }

    async fn execute(&mut self, call: ValidatedToolCall) -> ToolExecution {
        if let ValidatedToolCall::Speak(request) = call {
            return match request.play().await {
                Ok(status) => ToolExecution::Success(json!(status)),
                Err(message) => ToolExecution::RuntimeError(message),
            };
        }

        if let ValidatedToolCall::ProjectVocabulary(args) = call {
            let result = tokio::task::spawn_blocking(move || {
                extract_project_vocabulary(&args.project_root, args.max_terms)
            })
            .await
            .unwrap_or_else(|_| Err("Could not read project vocabulary".into()));
            return match result {
                Ok(vocabulary) => match serde_json::to_value(vocabulary) {
                    Ok(value) => ToolExecution::Success(value),
                    Err(_) => ToolExecution::RuntimeError(
                        "Could not serialize project vocabulary".to_string(),
                    ),
                },
                Err(message) => ToolExecution::RuntimeError(message),
            };
        }

        if let ValidatedToolCall::TranscribeFile(args) = &call {
            if let Err(message) = validate_audio_file_path(&args.path) {
                return ToolExecution::RuntimeError(message);
            }
        }

        let app = match self.ensure_app().await {
            Ok(app) => app,
            Err(_) if matches!(call, ValidatedToolCall::Polish(_)) => {
                return ToolExecution::RuntimeError("Could not initialize Polish".into());
            }
            Err(message) => return ToolExecution::RuntimeError(message),
        };
        let result = match call {
            ValidatedToolCall::Speak(_) => unreachable!("speech returned early"),
            ValidatedToolCall::Polish(args) => {
                execution::polish_tool(&app, args, ensure_audio_license(&app)).await
            }
            ValidatedToolCall::Status => status_tool(&app).await,
            ValidatedToolCall::TranscribeFile(args) => transcribe_file_tool(&app, &args).await,
            ValidatedToolCall::Dictate(args) => dictate_tool(&app, &args).await,
            ValidatedToolCall::ProjectVocabulary(_) => unreachable!("vocabulary returned early"),
        };
        match result {
            Ok(payload) => ToolExecution::Success(payload),
            Err(message) => ToolExecution::RuntimeError(message),
        }
    }

    async fn teardown(&mut self) {
        let Some(app) = self.app.take() else {
            return;
        };
        let handle = app.handle().clone();
        if let Some(cache) = handle.try_state::<AsyncMutex<TranscriberCache>>() {
            cache.lock().await.clear();
        }
        if let Some(manager) = handle.try_state::<ParakeetManager>() {
            manager.shutdown_nano_metal().await;
            manager.shutdown().await;
        }
        drop(app);
    }
}

impl super::protocol::ToolExecutor for ProductionExecutor {
    fn call<'a>(
        &'a mut self,
        call: ValidatedToolCall,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ToolExecution> + 'a>> {
        Box::pin(async move { self.execute(call).await })
    }

    fn shutdown<'a>(&'a mut self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + 'a>> {
        Box::pin(async move { self.teardown().await })
    }

    #[cfg(test)]
    fn app_was_initialized(&self) -> bool {
        self.app.is_some()
    }
}

async fn status_tool(app: &AppHandle) -> Result<Value, String> {
    if !reload_settings_store(app) {
        return Err("Cannot read Voicetypr settings".into());
    }
    let settings = get_settings(app.clone()).await?;
    let availability = crate::recognition::recognition_availability_snapshot(app).await;
    let engine = settings.current_model_engine.as_str();
    let model_downloaded = active_model_downloaded(app, engine, &settings.current_model).await;
    let cloud = crate::cloud_stt::CloudProvider::from_id(engine);
    let local_ready = match engine {
        "whisper" | "parakeet" => model_downloaded.unwrap_or(false),
        _ => false,
    };
    Ok(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "engine": {
            "id": settings.current_model_engine,
            "kind": if cloud.is_some() { "cloud" } else { "local" },
            "cloud_provider": cloud.map(|provider| provider.id()),
            "cloud_ready": availability.cloud_ready,
            "remote_selected": availability.remote_selected,
            "remote_available": availability.remote_available,
        },
        "model": {
            "id": settings.current_model,
            "downloaded": model_downloaded,
        },
        "speech_language": settings.speech_language,
        "allow_cli_dictation": settings.allow_cli_dictation,
        "local_transcription_ready": local_ready,
        "availability": {
            "whisper_available": availability.whisper_available,
            "parakeet_available": availability.parakeet_available,
            "cloud_selected": availability.cloud_selected,
            "cloud_ready": availability.cloud_ready,
            "remote_selected": availability.remote_selected,
            "remote_available": availability.remote_available,
        }
    }))
}

async fn active_model_downloaded(app: &AppHandle, engine: &str, model: &str) -> Option<bool> {
    if model.is_empty() {
        return None;
    }
    match engine {
        "whisper" => {
            let manager = app.try_state::<AsyncRwLock<WhisperManager>>()?;
            let manager = manager.read().await;
            Some(
                manager
                    .get_models_status()
                    .get(model)
                    .is_some_and(|info| info.downloaded),
            )
        }
        "parakeet" => {
            let manager = app.try_state::<ParakeetManager>()?;
            Some(
                manager
                    .list_models()
                    .iter()
                    .any(|status| status.name == model && status.downloaded),
            )
        }
        _ => None,
    }
}
