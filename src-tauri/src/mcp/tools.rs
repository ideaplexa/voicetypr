use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use tauri::async_runtime::{Mutex as AsyncMutex, RwLock as AsyncRwLock};
use tauri::{AppHandle, Manager, Runtime};
use tauri_plugin_store::StoreExt;

use super::project_vocab::{extract_project_vocabulary, DEFAULT_MAX_TERMS, HARD_MAX_TERMS};
use super::protocol::ToolExecution;
use crate::audio::recorder::{
    wait_for_readiness, AudioRecorder, CaptureInterrupt, RecordingReadiness,
};
use crate::audio::silence_detector::{EndOfSpeech, SilenceDetectorEvent};
use crate::commands::audio::{
    current_recording_generation, transcribe_upload_audio, CliTranscriptionOptions,
};
use crate::commands::license::check_license_status;
use crate::commands::settings::get_settings;
use crate::parakeet::ParakeetManager;
use crate::whisper::cache::TranscriberCache;
use crate::whisper::manager::WhisperManager;

pub(crate) const STATUS_TOOL: &str = "voicetypr_status";
pub(crate) const TRANSCRIBE_TOOL: &str = "voicetypr_transcribe_file";
pub(crate) const DICTATE_TOOL: &str = "voicetypr_dictate";
pub(crate) const PROJECT_VOCAB_TOOL: &str = "voicetypr_project_vocabulary";
const DEFAULT_DICTATE_SECONDS: u64 = 30;
const MAX_DICTATE_SECONDS: u64 = 120;
const DICTATE_SILENCE_AFTER: Duration = Duration::from_secs(2);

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ValidatedToolCall {
    Status,
    TranscribeFile(TranscribeFileArgs),
    Dictate(DictateArgs),
    ProjectVocabulary(ProjectVocabularyArgs),
}

pub(crate) fn tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": STATUS_TOOL,
            "description": "Report Voicetypr version, selected speech engine/model, local readiness, and whether CLI/MCP dictation is enabled. Never returns API keys or secrets.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }),
        json!({
            "name": TRANSCRIBE_TOOL,
            "description": "Transcribe a local audio file with the selected local speech engine. Raw recognizer output is returned unless apply_writing is true. MCP file transcription is local-only in v1.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Path to a non-empty .wav, .mp3, .m4a, .flac, .ogg, .webm, or .opus audio file."
                    },
                    "language": {
                        "type": "string",
                        "description": "Optional speech language code such as en, bn, or auto."
                    },
                    "apply_writing": {
                        "type": "boolean",
                        "default": false,
                        "description": "Apply Voicetypr's writing pipeline. False returns raw recognizer text."
                    },
                    "packs": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional Voicetypr dictionary pack IDs."
                    },
                    "project_root": {
                        "type": "string",
                        "description": "Optional project directory whose allowlisted manifest vocabulary biases recognition and writing."
                    }
                },
                "required": ["path"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": false,
                "openWorldHint": false
            }
        }),
        json!({
            "name": DICTATE_TOOL,
            "description": "Open the microphone and dictate speech into text. Invoke only when the user explicitly asks to dictate; requires Voicetypr's CLI/MCP dictation setting to be enabled.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "max_seconds": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 120,
                        "default": 30,
                        "description": "Hard recording duration bound in seconds."
                    },
                    "language": {
                        "type": "string",
                        "description": "Optional speech language code such as en, bn, or auto."
                    },
                    "apply_writing": {
                        "type": "boolean",
                        "default": true,
                        "description": "Apply Voicetypr's writing pipeline."
                    },
                    "project_root": {
                        "type": "string",
                        "description": "Optional project directory whose allowlisted manifest vocabulary biases recognition and writing."
                    }
                },
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": true,
                "idempotentHint": false,
                "openWorldHint": true
            }
        }),
        json!({
            "name": PROJECT_VOCAB_TOOL,
            "description": "Extract deduplicated technical vocabulary only from allowlisted project manifests (package.json, Cargo.toml, pyproject.toml, go.mod, and a bounded README.md). Does not read source files, secrets, lockfiles, or arbitrary files.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_root": {
                        "type": "string",
                        "description": "Project directory to inspect."
                    },
                    "max_terms": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 200,
                        "default": 100,
                        "description": "Maximum number of vocabulary terms to return."
                    }
                },
                "required": ["project_root"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }),
    ]
}

pub(crate) fn validate_tool_call(params: &Map<String, Value>) -> Result<ValidatedToolCall, String> {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return Err("tools/call params.name must be a string".to_string());
    };
    let empty = Map::new();
    let arguments = match params.get("arguments") {
        None => &empty,
        Some(Value::Object(arguments)) => arguments,
        Some(_) => return Err("tools/call params.arguments must be an object".to_string()),
    };
    match name {
        STATUS_TOOL => {
            reject_unknown(arguments, &[])?;
            Ok(ValidatedToolCall::Status)
        }
        TRANSCRIBE_TOOL => {
            reject_unknown(
                arguments,
                &["path", "language", "apply_writing", "packs", "project_root"],
            )?;
            let path = required_string(arguments, "path")?;
            let language = optional_string(arguments, "language")?;
            let apply_writing = optional_bool(arguments, "apply_writing")?.unwrap_or(false);
            let packs = optional_string_array(arguments, "packs")?
                .into_iter()
                .map(|pack| validate_pack_id(&pack))
                .collect::<Result<Vec<_>, _>>()?;
            let project_root = optional_string(arguments, "project_root")?;
            Ok(ValidatedToolCall::TranscribeFile(TranscribeFileArgs {
                path,
                language,
                apply_writing,
                packs,
                project_root,
            }))
        }
        DICTATE_TOOL => {
            reject_unknown(
                arguments,
                &["max_seconds", "language", "apply_writing", "project_root"],
            )?;
            let max_seconds =
                optional_integer(arguments, "max_seconds")?.unwrap_or(DEFAULT_DICTATE_SECONDS);
            if !(1..=MAX_DICTATE_SECONDS).contains(&max_seconds) {
                return Err(format!(
                    "max_seconds must be between 1 and {MAX_DICTATE_SECONDS}"
                ));
            }
            Ok(ValidatedToolCall::Dictate(DictateArgs {
                max_seconds,
                language: optional_string(arguments, "language")?,
                apply_writing: optional_bool(arguments, "apply_writing")?.unwrap_or(true),
                project_root: optional_string(arguments, "project_root")?,
            }))
        }
        PROJECT_VOCAB_TOOL => {
            reject_unknown(arguments, &["project_root", "max_terms"])?;
            let max_terms =
                optional_integer(arguments, "max_terms")?.unwrap_or(DEFAULT_MAX_TERMS as u64);
            if max_terms == 0 || max_terms > HARD_MAX_TERMS as u64 {
                return Err(format!("max_terms must be between 1 and {HARD_MAX_TERMS}"));
            }
            Ok(ValidatedToolCall::ProjectVocabulary(
                ProjectVocabularyArgs {
                    project_root: required_string(arguments, "project_root")?,
                    max_terms: max_terms as usize,
                },
            ))
        }
        _ => Err(format!("Unknown tool: {name}")),
    }
}

fn reject_unknown(arguments: &Map<String, Value>, allowed: &[&str]) -> Result<(), String> {
    if let Some(key) = arguments
        .keys()
        .find(|key| !allowed.iter().any(|allowed| allowed == key))
    {
        return Err(format!("Unexpected argument: {key}"));
    }
    Ok(())
}

fn required_string(arguments: &Map<String, Value>, key: &str) -> Result<String, String> {
    let Some(value) = arguments.get(key).and_then(Value::as_str) else {
        return Err(format!("{key} is required and must be a string"));
    };
    non_empty_string(value, key)
}

fn optional_string(arguments: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    match arguments.get(key) {
        None => Ok(None),
        Some(Value::String(value)) => non_empty_string(value, key).map(Some),
        Some(_) => Err(format!("{key} must be a string")),
    }
}

fn non_empty_string(value: &str, key: &str) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() || value.contains('\0') {
        return Err(format!(
            "{key} must be a non-empty string without NUL bytes"
        ));
    }
    Ok(value.to_string())
}

fn optional_bool(arguments: &Map<String, Value>, key: &str) -> Result<Option<bool>, String> {
    match arguments.get(key) {
        None => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(format!("{key} must be a boolean")),
    }
}

fn optional_integer(arguments: &Map<String, Value>, key: &str) -> Result<Option<u64>, String> {
    match arguments.get(key) {
        None => Ok(None),
        Some(value) => value
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("{key} must be an integer")),
    }
}

fn optional_string_array(arguments: &Map<String, Value>, key: &str) -> Result<Vec<String>, String> {
    match arguments.get(key) {
        None => Ok(Vec::new()),
        Some(Value::Array(values)) => values
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .map(str::to_string)
                    .ok_or_else(|| format!("{key} entries must be strings"))
            })
            .collect(),
        Some(_) => Err(format!("{key} must be an array of strings")),
    }
}

fn validate_pack_id(value: &str) -> Result<String, String> {
    crate::cli::parse_cli_dictionary_pack_id(value)
        .map_err(|_| format!("Unknown dictionary pack ID: {value}"))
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
        crate::cli::warm_ai_key_cache(&handle)
            .await
            .map_err(|error| error.to_string())?;
        self.app = Some(app);
        Ok(handle)
    }

    async fn execute(&mut self, call: ValidatedToolCall) -> ToolExecution {
        if let ValidatedToolCall::ProjectVocabulary(args) = call {
            return match extract_project_vocabulary(&args.project_root, args.max_terms) {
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
            Err(message) => return ToolExecution::RuntimeError(message),
        };
        let result = match call {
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
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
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

fn reload_settings_store<R: Runtime>(app: &AppHandle<R>) -> bool {
    let Ok(store) = app.store("settings") else {
        return false;
    };
    let on_disk = app
        .path()
        .app_data_dir()
        .ok()
        .map(|dir| dir.join("settings"))
        .is_some_and(|path| path.exists());
    if on_disk {
        store.reload_ignore_defaults().is_ok()
    } else {
        true
    }
}

async fn status_tool(app: &AppHandle) -> Result<Value, String> {
    let _ = reload_settings_store(app);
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

pub(crate) fn validate_audio_file_path(path: &str) -> Result<PathBuf, String> {
    let path = Path::new(path);
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if !matches!(
        extension.as_str(),
        "wav" | "mp3" | "m4a" | "flac" | "ogg" | "webm" | "opus"
    ) {
        return Err(
            "Unsupported audio file extension; use .wav, .mp3, .m4a, .flac, .ogg, .webm, or .opus"
                .to_string(),
        );
    }
    let canonical = path
        .canonicalize()
        .map_err(|_| "Audio file does not exist or cannot be read".to_string())?;
    let checked = std::fs::symlink_metadata(&canonical)
        .map_err(|_| "Audio file metadata cannot be read".to_string())?;
    if !checked.is_file() {
        return Err("Audio path must be a regular file".to_string());
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options
        .open(&canonical)
        .map_err(|_| "Audio file does not exist or cannot be read".to_string())?;
    let metadata = file
        .metadata()
        .map_err(|_| "Audio file metadata cannot be read".to_string())?;
    if !metadata.is_file() {
        return Err("Audio path must be a regular file".to_string());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.dev() != checked.dev() || metadata.ino() != checked.ino() {
            return Err("Audio file changed during validation".to_string());
        }
    }
    if metadata.len() == 0 {
        return Err("Audio file is empty".to_string());
    }
    Ok(canonical)
}

fn selection_is_cloud(model: &str, engine: Option<&str>) -> bool {
    if let Some(engine) = engine {
        if crate::cloud_stt::CloudProvider::from_id(engine).is_some() {
            return true;
        }
    } else {
        return crate::cloud_stt::CloudProvider::from_id(model).is_some()
            || crate::cloud_stt::CloudProvider::ALL
                .iter()
                .any(|provider| provider.model_by_id(model).is_some());
    }
    false
}

pub(crate) fn ensure_local_file_transcription(
    model: &str,
    engine: Option<&str>,
    remote_selected: bool,
) -> Result<(), String> {
    if remote_selected {
        return Err(
            "MCP file transcription is local-only in v1. Disable remote routing or select a local engine in Voicetypr."
                .to_string(),
        );
    }
    if selection_is_cloud(model, engine) {
        return Err(
            "MCP file transcription is local-only in v1. Select a local Whisper or Parakeet engine in Voicetypr, or use the desktop app for cloud transcription."
                .to_string(),
        );
    }
    Ok(())
}

struct McpWritingContext {
    cli_options: CliTranscriptionOptions,
    overrides: crate::writing::WritingPipelineOverrides,
}

async fn writing_context(
    app: &AppHandle,
    apply_writing: bool,
    packs: &[String],
    project_root: Option<&str>,
) -> Result<Option<McpWritingContext>, String> {
    if !apply_writing && packs.is_empty() && project_root.is_none() {
        return Ok(Some(McpWritingContext {
            cli_options: CliTranscriptionOptions {
                writing_settings: None,
                apply_writing: false,
                force_ai_off: true,
                engine_vocabulary: false,
            },
            overrides: crate::writing::WritingPipelineOverrides {
                settings: None,
                force_ai_off: true,
            },
        }));
    }
    let mut settings =
        crate::writing::load_writing_settings(app).map_err(|error| error.to_string())?;
    if !packs.is_empty() {
        let mut pack_ids = settings.enabled_dictionary_packs.clone();
        pack_ids.extend(packs.iter().cloned());
        settings.enabled_dictionary_packs =
            transcript_text::packs::sanitize_dictionary_pack_ids(&pack_ids);
    }
    if let Some(project_root) = project_root {
        let vocabulary = extract_project_vocabulary(project_root, DEFAULT_MAX_TERMS)?;
        for term in vocabulary.terms {
            let exists = settings
                .custom_words
                .iter()
                .any(|word| word.phrase.trim().eq_ignore_ascii_case(term.trim()));
            if !exists {
                settings.custom_words.push(crate::writing::CustomWord {
                    scope: crate::writing::TermScope::Global,
                    source: crate::writing::TermSource::Imported,
                    phrase: term,
                    spoken_form: None,
                    language: None,
                    enabled: true,
                });
            }
        }
    }
    let cli_options = CliTranscriptionOptions {
        writing_settings: Some(settings.clone()),
        apply_writing,
        force_ai_off: false,
        engine_vocabulary: true,
    };
    let overrides = crate::writing::WritingPipelineOverrides {
        settings: Some(settings),
        force_ai_off: false,
    };
    Ok(Some(McpWritingContext {
        cli_options,
        overrides,
    }))
}

pub(crate) async fn ensure_audio_license(app: &AppHandle) -> Result<(), String> {
    crate::license::trial_clock::observe(app);
    let check = check_license_status(app.clone()).await;
    crate::cli::cli_license_decision(&check).map_err(str::to_string)
}

async fn transcribe_file_tool(app: &AppHandle, args: &TranscribeFileArgs) -> Result<Value, String> {
    let path = validate_audio_file_path(&args.path)?;
    let _ = reload_settings_store(app);
    let settings = get_settings(app.clone()).await?;
    let availability = crate::recognition::recognition_availability_snapshot(app).await;
    let (model, engine) = crate::cli::resolve_cli_model_selection(None, None, &settings)
        .map_err(|error| error.to_string())?;
    ensure_local_file_transcription(&model, engine.as_deref(), availability.remote_selected)?;
    ensure_audio_license(app).await?;
    transcribe_validated_file(
        app,
        &path,
        &model,
        engine,
        args.language.clone(),
        args.apply_writing,
        &args.packs,
        args.project_root.as_deref(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn transcribe_validated_file(
    app: &AppHandle,
    path: &Path,
    model: &str,
    engine: Option<String>,
    language: Option<String>,
    apply_writing: bool,
    packs: &[String],
    project_root: Option<&str>,
) -> Result<Value, String> {
    let writing = writing_context(app, apply_writing, packs, project_root).await?;
    let started = Instant::now();
    let (transcription, _diarized) = transcribe_upload_audio(
        app,
        &path.to_string_lossy(),
        model.to_string(),
        engine,
        language.clone(),
        None,
        None,
        None,
        false,
        None,
        writing.as_ref().map(|context| &context.cli_options),
    )
    .await?;
    let processing_ms = transcription
        .timings
        .processing_duration_ms
        .unwrap_or_else(|| started.elapsed().as_millis() as u64);
    let duration_ms = transcription
        .timings
        .audio_duration_ms
        .unwrap_or(processing_ms);
    let output_language = transcription
        .transcript_language
        .clone()
        .or_else(|| transcription.spoken_language.clone())
        .or(language)
        .unwrap_or_else(|| "auto".to_string());
    let raw_text = transcription.raw_text.clone();
    let mut warnings = Vec::new();
    let mut ai_applied = false;
    let final_text = if apply_writing {
        let writing_result = crate::writing::process_upload_transcription_at(
            app.clone(),
            transcription.clone(),
            current_recording_generation(),
            None,
            writing.as_ref().map(|context| &context.overrides),
        )
        .await
        .map_err(|error| error.user_message())?;
        warnings = writing_result
            .warnings
            .iter()
            .map(|warning| json!({ "code": warning.code, "message": warning.message }))
            .collect();
        ai_applied = writing_result.ai_applied;
        writing_result.final_text
    } else {
        raw_text.clone()
    };
    Ok(json!({
        "text": final_text,
        "raw_text": raw_text,
        "language": output_language,
        "duration_ms": duration_ms,
        "processing_ms": processing_ms,
        "engine": transcription.engine,
        "model": transcription.model,
        "warnings": warnings,
        "writing_applied": apply_writing,
        "ai_applied": ai_applied,
    }))
}

pub(crate) fn cli_dictation_allowed<R: Runtime>(app: &AppHandle<R>) -> bool {
    if !reload_settings_store(app) {
        return false;
    }
    app.store("settings")
        .ok()
        .and_then(|store| store.get("allow_cli_dictation"))
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum McpCaptureEnd {
    Silence,
    NoSpeech,
    MaxDuration,
    Ended,
}

fn wait_for_capture_end(
    events: Option<&std::sync::mpsc::Receiver<SilenceDetectorEvent>>,
    deadline: Instant,
    capture_ended: impl Fn() -> bool,
) -> McpCaptureEnd {
    use std::sync::mpsc::RecvTimeoutError;
    let Some(events) = events else {
        return McpCaptureEnd::Ended;
    };
    loop {
        if Instant::now() >= deadline {
            return McpCaptureEnd::MaxDuration;
        }
        match events.recv_timeout(Duration::from_millis(50)) {
            Ok(SilenceDetectorEvent::TimeoutWithSpeech) => return McpCaptureEnd::Silence,
            Ok(SilenceDetectorEvent::TimeoutNoSpeech) => return McpCaptureEnd::NoSpeech,
            Ok(_) => {}
            Err(RecvTimeoutError::Timeout) if capture_ended() => return McpCaptureEnd::Ended,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return McpCaptureEnd::Ended,
        }
    }
}

struct TemporaryRecording {
    path: PathBuf,
}

impl Drop for TemporaryRecording {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

async fn dictate_tool(app: &AppHandle, args: &DictateArgs) -> Result<Value, String> {
    if !cli_dictation_allowed(app) {
        return Err(
            "CLI/MCP dictation is disabled. Enable CLI dictation in Voicetypr Settings, then invoke voicetypr_dictate again."
                .to_string(),
        );
    }
    ensure_audio_license(app).await?;
    let settings = get_settings(app.clone()).await?;
    let (model, engine) = crate::cli::resolve_cli_model_selection(None, None, &settings)
        .map_err(|error| error.to_string())?;
    let recordings_dir = crate::recording::file_jobs::cli_directory(
        &app.path()
            .app_data_dir()
            .map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    let timestamp = chrono::Utc::now().format("%Y%m%d%H%M%S%3f");
    let uuid_part = uuid::Uuid::new_v4().to_string()[..8].to_string();
    let output_path = recordings_dir.join(format!("mcp-recording-{timestamp}_{uuid_part}.wav"));
    let guard = TemporaryRecording {
        path: output_path.clone(),
    };

    let capture_interrupt = CaptureInterrupt::default();
    let max_duration = Duration::from_secs(args.max_seconds);
    let hard_stop = tauri::async_runtime::spawn({
        let interrupt = capture_interrupt.clone();
        async move {
            tokio::time::sleep(max_duration).await;
            interrupt.interrupt();
        }
    });

    let mut recorder = AudioRecorder::new();
    recorder.set_end_of_speech(Some(EndOfSpeech {
        silence_after: DICTATE_SILENCE_AFTER,
        no_speech_after: max_duration,
    }));
    let readiness_interrupt = capture_interrupt.clone();
    let readiness = recorder
        .start_recording(
            output_path
                .to_str()
                .ok_or_else(|| "Invalid recording path".to_string())?,
            settings.selected_microphone.clone(),
            false,
            0,
            capture_interrupt,
            Arc::new(|| false),
            None,
            Instant::now(),
        )
        .inspect_err(|_| {
            hard_stop.abort();
        })?;
    if let Some(RecordingReadiness::Failed(error)) =
        wait_for_readiness(readiness, &readiness_interrupt).await
    {
        hard_stop.abort();
        let _ = recorder.stop_recording();
        return Err(error);
    }

    let deadline = Instant::now() + max_duration;
    let end = wait_for_capture_end(
        recorder.take_silence_event_receiver().as_ref(),
        deadline,
        || recorder.capture_thread_finished(),
    );
    let capture = match end {
        McpCaptureEnd::Silence | McpCaptureEnd::NoSpeech | McpCaptureEnd::MaxDuration => {
            recorder.stop_recording()
        }
        McpCaptureEnd::Ended => recorder.wait_for_recording_end(),
    };
    hard_stop.abort();
    capture?;
    let metadata = std::fs::metadata(&output_path)
        .map_err(|_| "Recording finished but its audio file is missing".to_string())?;
    if metadata.len() <= 44 {
        return Err("No usable audio was captured".to_string());
    }

    let mut payload = transcribe_validated_file(
        app,
        &output_path,
        &model,
        engine,
        args.language.clone(),
        args.apply_writing,
        &[],
        args.project_root.as_deref(),
    )
    .await?;
    payload["stop_reason"] = json!(match end {
        McpCaptureEnd::Silence => "stopped_after_silence",
        McpCaptureEnd::NoSpeech => "no_speech_timeout",
        McpCaptureEnd::MaxDuration => "max_seconds_reached",
        McpCaptureEnd::Ended => "capture_ended",
    });
    payload["max_seconds"] = json!(args.max_seconds);
    drop(guard);
    Ok(payload)
}
