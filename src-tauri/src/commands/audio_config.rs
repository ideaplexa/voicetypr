//! Recording configuration cache and validation, recorder state, input-device queries,
//! and current-state responses.
use super::*;

/// Cached recording configuration to avoid repeated store access during transcription flow
/// Cache is invalidated when settings change via update hooks
#[derive(Clone, Debug)]
pub struct RecordingConfig {
    pub show_pill_widget: bool,
    pub pill_indicator_mode: String, // "never", "always", or "when_recording"
    pub ai_enabled: bool,
    pub ai_provider: String,
    pub ai_model: String,
    pub current_model: String,
    pub current_engine: String,
    /// Every language the user declared, speech_language first.
    pub spoken_languages: Vec<String>,
    /// Active Auto-Router v2 retry is opt-in; false evaluates shadow-only.
    pub auto_router_v2_reroute_enabled: bool,
    /// The language the source is asked for (see `language` for why).
    pub speech_language: String,
    /// The user's language against the active source.
    pub language: crate::menu::languages::LanguageResolution,
    pub transcription_task: String,
    pub final_text_language: String,
    pub show_recording_status: bool,
    pub selected_microphone: Option<String>,
    pub auto_paste_transcription: bool,
    // Internal cache metadata
    pub(super) loaded_at: Instant,
}

impl RecordingConfig {
    /// Maximum age of cache before considering it stale (5 minutes)
    const MAX_CACHE_AGE: std::time::Duration = std::time::Duration::from_secs(5 * 60);

    /// Load all recording-relevant settings from store in one operation
    pub async fn load_from_store<R: Runtime>(app: &AppHandle<R>) -> Result<Self, String> {
        let store = app.store("settings").map_err(|e| e.to_string())?;

        let show_pill_widget = store
            .get("show_pill_widget")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let stored_mode = store
            .get("pill_indicator_mode")
            .and_then(|v| v.as_str().map(|s| s.to_string()));
        let legacy_show = store.get("show_pill_indicator").and_then(|v| v.as_bool());
        let pill_indicator_mode = resolve_pill_indicator_mode(
            stored_mode.clone(),
            legacy_show,
            Settings::default().pill_indicator_mode,
        );
        log::debug!(
            "pill_visibility: recording config loaded show_pill_widget={} pill_indicator_mode='{}' stored={:?} legacy_show={:?}",
            show_pill_widget,
            pill_indicator_mode,
            stored_mode,
            legacy_show
        );

        let legacy_speech_language = store
            .get("language")
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or_else(|| Settings::default().speech_language.clone());
        let legacy_translate_to_english = store
            .get("translate_to_english")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let speech_language = store
            .get("speech_language")
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or(legacy_speech_language);
        let ai_enabled = store
            .get("ai_enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let stored_transcription_task = store
            .get("transcription_task")
            .and_then(|v| v.as_str().map(|s| s.to_string()));
        // The chosen output language stays saved while Polish is off, but nothing
        // translates then, so live words must not be held back for it.
        let transcription_task = if ai_enabled {
            normalize_transcription_task(
                stored_transcription_task.as_deref(),
                legacy_translate_to_english,
            )
        } else {
            TRANSCRIPTION_TASK_TRANSCRIBE.to_string()
        };
        let stored_final_text_language = store
            .get("final_text_language")
            .and_then(|v| v.as_str().map(|s| s.to_string()));
        let final_text_language = normalize_final_text_language(
            stored_final_text_language.as_deref().filter(|_| ai_enabled),
            &transcription_task,
        );

        let config = Self {
            show_pill_widget,
            pill_indicator_mode,
            ai_enabled,
            ai_provider: store
                .get("ai_provider")
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .unwrap_or_default(),
            ai_model: store
                .get("ai_model")
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .unwrap_or_else(|| "".to_string()),
            current_model: store
                .get("current_model")
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .unwrap_or_else(|| "".to_string()),
            current_engine: store
                .get("current_model_engine")
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .unwrap_or_else(|| "whisper".to_string()),
            language: crate::menu::languages::LanguageResolution::Honoured {
                language: speech_language.clone(),
            },
            spoken_languages: store
                .get("spoken_languages")
                .and_then(|value| serde_json::from_value::<Vec<String>>(value).ok())
                .filter(|spoken| !spoken.is_empty())
                .map(|spoken| {
                    crate::commands::settings::normalize_spoken_languages(spoken, &speech_language)
                })
                .unwrap_or_else(|| vec![speech_language.clone()]),
            auto_router_v2_reroute_enabled: store
                .get("auto_router_v2_reroute_enabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            speech_language,
            transcription_task,
            final_text_language,
            show_recording_status: store
                .get("show_recording_status")
                .and_then(|v| v.as_bool())
                .unwrap_or(true),
            selected_microphone: store
                .get("selected_microphone")
                .and_then(|v| v.as_str().map(|s| s.to_string())),
            auto_paste_transcription: store
                .get("auto_paste_transcription")
                .and_then(|v| v.as_bool())
                .unwrap_or_else(|| Settings::default().auto_paste_transcription),
            loaded_at: Instant::now(),
        };
        let mut config = config;
        config.language = crate::commands::speech_language::resolve_for_active_source(
            app,
            &config.current_engine,
            &config.current_model,
            &config.speech_language,
        )
        .await;
        if let Some(used) = config.language.used() {
            config.speech_language = used.to_string();
        }
        Ok(config)
    }

    /// Check if this cache entry is still fresh
    pub fn is_fresh(&self) -> bool {
        self.loaded_at.elapsed() < Self::MAX_CACHE_AGE
    }
}

// Implement UnwindSafe traits for panic testing compatibility
impl UnwindSafe for RecordingConfig {}
impl RefUnwindSafe for RecordingConfig {}

/// Helper function to invalidate recording config cache when settings change
pub async fn invalidate_recording_config_cache<R: Runtime>(app: &AppHandle<R>) {
    crate::commands::ai_lifecycle::invalidate();
    let app_state = app.state::<AppState>();
    app_state.writing_settings_cache.invalidate();
    let mut cache = app_state.recording_config_cache.write().await;
    app_state
        .config_revision
        .fetch_add(1, AtomicOrdering::Release);
    *cache = None;
    log::debug!("Recording config cache invalidated due to settings change");
}

/// Helper function to get cached recording config or load from store
pub async fn get_recording_config<R: Runtime>(
    app: &AppHandle<R>,
) -> Result<RecordingConfig, String> {
    let app_state = app.state::<AppState>();

    // Try to get from cache first
    let revision = app_state.config_revision.load(AtomicOrdering::Acquire);
    {
        let cache = app_state.recording_config_cache.read().await;
        if let Some(config) = cache.as_ref() {
            if config.is_fresh() {
                log::debug!(
                    "Using cached recording config (age: {:?})",
                    config.loaded_at.elapsed()
                );
                return Ok(config.clone());
            } else {
                log::debug!("Recording config cache is stale, will reload");
            }
        }
    }

    // Cache miss or stale - load from store
    let config = RecordingConfig::load_from_store(app).await?;

    // Update cache
    {
        let mut cache = app_state.recording_config_cache.write().await;
        if revision != app_state.config_revision.load(AtomicOrdering::Acquire) {
            return Ok(config);
        }
        *cache = Some(config.clone());
        log::debug!("Recording config cached successfully");
    }

    Ok(config)
}

// Global audio recorder state
pub struct RecorderState(pub Mutex<AudioRecorder>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecordingLicenseState {
    Ready,
    Loading,
    CheckFailed,
    Blocked,
    VerificationRequired,
}

pub(crate) fn recording_license_state(
    cache: &crate::commands::license::RuntimeLicenseCache,
) -> RecordingLicenseState {
    use crate::commands::license::RuntimeLicenseCache;
    match cache {
        RuntimeLicenseCache::Ready(cached)
            if cached
                .status
                .verification_window_expired(chrono::Utc::now()) =>
        {
            RecordingLicenseState::VerificationRequired
        }
        RuntimeLicenseCache::Ready(cached)
            if matches!(
                cached.status.status,
                LicenseState::Expired | LicenseState::None
            ) =>
        {
            RecordingLicenseState::Blocked
        }
        RuntimeLicenseCache::Ready(cached) => {
            use crate::license::trial_clock::{trial_clock, TrialClock};
            match trial_clock(&cached.status) {
                TrialClock::Valid => RecordingLicenseState::Ready,
                TrialClock::Expired => RecordingLicenseState::Blocked,
                TrialClock::CheckRequired => RecordingLicenseState::CheckFailed,
            }
        }
        RuntimeLicenseCache::Loading => RecordingLicenseState::Loading,
        RuntimeLicenseCache::Failed => RecordingLicenseState::CheckFailed,
    }
}
/// Pre-recording validation using the readiness state
pub(in crate::commands) async fn validate_recording_requirements(
    app: &AppHandle,
) -> Result<(), crate::outcome::Told> {
    // The licence answers first, so a press before any trial always gets the
    // trial ask, engine or not; the engine is checked once dictation is allowed.
    validate_recording_license(app).await?;
    let validate_start = std::time::Instant::now();
    log::debug!("⏱️ [VALIDATE] starting recognition_availability_snapshot");
    let availability = crate::recognition_availability_snapshot(app).await;
    log::debug!(
        "⏱️ [VALIDATE] recognition_availability_snapshot complete (+{}ms)",
        validate_start.elapsed().as_millis()
    );

    crate::recognition::validate_selected_model(app, &availability).await?;

    if !availability.any_available()
        || (availability.remote_selected && !availability.remote_available)
    {
        log::error!("No usable speech recognition engines are ready");
        let remote_unavailable = availability.remote_selected && !availability.remote_available;
        let cloud_key_missing = availability.cloud_selected && !availability.cloud_ready;
        let error_text = if remote_unavailable {
            "Selected remote unavailable. Reconnect or choose another source."
        } else if cloud_key_missing {
            "Cloud transcription key missing"
        } else {
            "No speech recognition sources available. Please configure a source first."
        };
        // Keep the user in the target app; the island offers setup.
        return Err(crate::outcome::fail_now(
            app,
            crate::outcome::Outcome::Refused(crate::outcome::Refusal::NoSource {
                remote_unavailable,
                cloud_key_missing,
            }),
            error_text,
        ));
    }

    // Again after the readiness awaits, so a trial that ended meanwhile still stops this start.
    validate_recording_license(app).await
}

/// Get available audio input devices.
/// Returns empty list if onboarding not completed (to avoid triggering permission prompt).
#[tauri::command]
pub async fn get_audio_devices(app: AppHandle) -> Result<Vec<String>, String> {
    // Check onboarding status - don't enumerate devices until onboarding is complete
    // This prevents early mic permission prompts from CPAL's input_devices() enumeration
    let onboarding_done = {
        use tauri_plugin_store::StoreExt;
        app.store("settings")
            .ok()
            .and_then(|store| store.get("onboarding_completed").and_then(|v| v.as_bool()))
            .unwrap_or(false)
    };

    if !onboarding_done {
        log::debug!("get_audio_devices: onboarding not complete, returning empty list");
        return Ok(Vec::new());
    }

    Ok(AudioRecorder::get_devices())
}

/// Get the current default audio input device.
/// Returns error if onboarding not completed (to avoid triggering permission prompt).
#[tauri::command]
pub async fn get_current_audio_device(app: AppHandle) -> Result<String, String> {
    // Check onboarding status - don't access devices until onboarding is complete
    // This prevents early mic permission prompts from CPAL's default_input_device() access
    let onboarding_done = {
        use tauri_plugin_store::StoreExt;
        app.store("settings")
            .ok()
            .and_then(|store| store.get("onboarding_completed").and_then(|v| v.as_bool()))
            .unwrap_or(false)
    };

    if !onboarding_done {
        log::debug!("get_current_audio_device: onboarding not complete, returning error");
        return Err("Onboarding not completed".to_string());
    }

    AudioRecorder::default_input_device_name()
        .ok_or_else(|| "No default input device found".to_string())
}

#[derive(serde::Serialize)]
pub struct RecordingStateResponse {
    state: String,
    error: Option<String>,
    generation: u64,
}

#[tauri::command]
pub fn get_current_recording_state(app: AppHandle) -> RecordingStateResponse {
    let app_state = app.state::<AppState>();
    let current_state = app_state.get_current_state();

    RecordingStateResponse {
        state: match current_state {
            RecordingState::Idle => "idle",
            RecordingState::Starting => "starting",
            RecordingState::Recording => "recording",
            RecordingState::Stopping => "stopping",
            RecordingState::Transcribing => "transcribing",
            RecordingState::Error => "error",
        }
        .to_string(),
        error: None,
        generation: current_recording_generation(),
    }
}
