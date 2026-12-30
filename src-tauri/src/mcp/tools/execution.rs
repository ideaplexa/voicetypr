use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tauri::{AppHandle, Manager, Runtime};
use tauri_plugin_store::StoreExt;

use super::super::project_vocab::{extract_project_vocabulary, DEFAULT_MAX_TERMS};
use super::{DictateArgs, TranscribeFileArgs};
use crate::audio::recorder::{
    wait_for_readiness, AudioRecorder, CaptureInterrupt, RecordingReadiness,
};
use crate::audio::silence_detector::{EndOfSpeech, SilenceDetectorEvent};
use crate::commands::audio::{
    current_recording_generation, transcribe_upload_audio, CliTranscriptionOptions,
};
use crate::commands::license::check_license_status;
use crate::commands::settings::get_settings;

const DICTATE_SILENCE_AFTER: Duration = Duration::from_secs(2);

pub(crate) fn reload_settings_store<R: Runtime>(app: &AppHandle<R>) -> bool {
    let Ok(store) = app.store_builder("settings").disable_auto_save().build() else {
        return false;
    };
    let reloaded = match store.reload_ignore_defaults() {
        Ok(()) => true,
        Err(tauri_plugin_store::Error::Io(error))
            if error.kind() == std::io::ErrorKind::NotFound =>
        {
            // Discard any previously registered auto-saving instance. Clearing
            // that instance in place could write over a concurrent desktop reset.
            app.store_builder("settings")
                .create_new()
                .disable_auto_save()
                .build()
                .is_ok()
        }
        Err(_) => false,
    };
    if reloaded {
        if let Some(app_state) = app.try_state::<crate::AppState>() {
            app_state.writing_settings_cache.invalidate();
        }
    }
    reloaded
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
        add_project_terms(&mut settings, project_terms(project_root.to_owned()).await?);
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

fn add_project_terms(settings: &mut crate::writing::WritingSettings, terms: Vec<String>) {
    for term in terms {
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

async fn project_terms(root: String) -> Result<Vec<String>, String> {
    tokio::task::spawn_blocking(move || {
        extract_project_vocabulary(&root, DEFAULT_MAX_TERMS).map(|v| v.terms)
    })
    .await
    .map_err(|_| "Could not read project vocabulary")?
}

/// Run after all slow pre-dispatch work. The desktop writes settings and
/// credentials separately, so reject a route change during the secure read.
async fn refresh_polish_dispatch<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    let app = app.clone();
    tokio::task::spawn_blocking(move || {
        let reload = || {
            if !reload_settings_store(&app) {
                return Err("Cannot read Polish settings".to_string());
            }
            crate::commands::ai::mcp_polish_route(&app)
        };
        let route = reload()?;
        if let Some(selected) = &route {
            crate::commands::ai::refresh_mcp_credentials(&app, &selected.provider)?;
            if reload()? != route {
                return Err("Polish settings changed. Please retry.".into());
            }
        }
        Ok(())
    })
    .await
    .map_err(|_| "Cannot refresh Polish credentials")?
}

pub(in crate::mcp) async fn polish_tool<R: Runtime>(
    app: &AppHandle<R>,
    args: super::PolishArgs,
    license: impl std::future::Future<Output = Result<(), String>>,
) -> Result<Value, String> {
    license.await?;
    let terms = match args.project_root {
        Some(root) => project_terms(root).await?,
        None => Vec::new(),
    };
    let options = crate::ai::polish_cli::PolishArgs {
        app_category: args.app_category,
        language: args.language,
        ..Default::default()
    };
    refresh_polish_dispatch(app).await?;
    let result = crate::ai::polish_cli::polish_text(app, &args.text, &options, |settings| {
        add_project_terms(settings, terms)
    })
    .await
    .map_err(|_| "Could not run Polish. Check your Polish settings.")?;
    Ok(json!({
        "text": result.output,
        "changed": result.output != args.text,
        "outcome": result.outcome,
        "provider": result.provider,
        "model": result.model,
    }))
}

pub(crate) async fn ensure_audio_license(app: &AppHandle) -> Result<(), String> {
    crate::license::trial_clock::observe(app);
    let check = check_license_status(app.clone()).await;
    crate::cli::cli_license_decision(&check).map_err(str::to_string)
}

pub(super) async fn transcribe_file_tool(
    app: &AppHandle,
    args: &TranscribeFileArgs,
) -> Result<Value, String> {
    let path = validate_audio_file_path(&args.path)?;
    if !reload_settings_store(app) {
        return Err("Cannot read transcription settings".into());
    }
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
        refresh_polish_dispatch(app).await?;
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

pub(super) async fn dictate_tool(app: &AppHandle, args: &DictateArgs) -> Result<Value, String> {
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
