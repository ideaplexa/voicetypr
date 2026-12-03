//! Island problem events and recovery policies. Never serialize provider errors.
use crate::commands::audio::{
    current_recording_generation, RecordingLicenseState, TranscriptionFailure,
};
use crate::transcription::{engines::ActiveEngineSelection, error::TranscriptionErrorCode};
use crate::AppState;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, Runtime};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryKind {
    Unknown,
    CloudFailed,
    NetworkOffline,
    ModelMissing,
    RemoteOffline,
    NoSpeech,
    Integrity,
    MicDroppedEmpty,
}
impl RecoveryKind {
    pub fn ttl_ms(self) -> u64 {
        if self == Self::NoSpeech {
            30_000
        } else {
            600_000
        }
    }
}
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockedKind {
    LicenseCheckFailed,
    LicenseVerifyRequired,
    TrialEnded,
    TrialNotStarted,
    NoEngine,
    CloudKeyMissing,
    CloudKeyRejected,
    SonioxStorageFull,
    MicPermissionDenied,
    MicMissing,
    MicBusy,
    AccessibilityOff,
    StartingUp,
}
#[derive(Clone, Copy, Debug, serde::Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IslandAction {
    RecheckLicense,
    OpenSettings,
    OpenLicense,
    OpenModels,
    OpenCloudKeys,
    OpenStorage,
    OpenMicSettings,
    ChooseMic,
    OpenAccessibility,
}
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PolishReason {
    Timeout,
    RateLimited,
    Network,
    Guard,
    Error,
}
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Note {
    MicDropped {
        captured_ms: u64,
    },
    MicSilent,
    MicSilentLive,
    StorageFailed,
    TranslateFailed,
    ModelFallback {
        engine_short: String,
        alt_engine_short: String,
    },
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))] // Windows Vulkan path only.
    GpuFallback {
        engine_short: String,
    },
    PolishSkipped {
        reason: PolishReason,
    },
    /// "Delete that" did nothing, and why.
    CommandSkipped {
        reason: crate::insertion::voice_keys::SkipReason,
    },
}
#[derive(Clone, Serialize)]
struct NoteEvent {
    generation: u64,
    #[serde(flatten)]
    note: Note,
}
#[derive(Clone, Serialize)]
struct BlockedEvent {
    generation: u64,
    kind: BlockedKind,
    action: IslandAction,
}
/// Enumerated withdrawal, scoped to the take. Never contains capture context.
pub fn withdraw_live_mic_silent(app: &AppHandle, generation: u64) {
    crate::commands::pill_feedback::withdraw_live_mic_silent(app, generation);
}
pub fn note(app: &AppHandle, generation: u64, note: Note) {
    if matches!(&note, Note::MicDropped { .. }) {
        crate::telemetry::capture_error(
            "audio_device_failed",
            crate::telemetry::ErrorContext {
                generation: Some(generation),
                ..Default::default()
            },
        );
    }
    if !crate::commands::audio::recording_generation_is_stale(generation) {
        if let Some(kind) = serde_json::to_value(&note)
            .ok()
            .and_then(|v| v.get("kind").and_then(|v| v.as_str()).map(str::to_owned))
        {
            crate::observability::emit(
                "island_state",
                vec![("state", kind.into())],
                Some(generation),
            );
        }
        crate::commands::pill_feedback::send(
            app,
            "dictation-note",
            serde_json::to_value(NoteEvent { generation, note }).unwrap(),
        );
    }
}
pub fn blocked(app: &AppHandle, generation: u64, kind: BlockedKind, action: IslandAction) {
    if !crate::commands::audio::recording_generation_is_stale(generation) {
        crate::observability::emit(
            "dictation_blocked",
            vec![("kind", serde_json::to_value(kind).unwrap())],
            Some(generation),
        );
        crate::menu::runtime::blocked(app, kind, action);
        crate::commands::pill_feedback::cancel_terminal_hide(generation);
        crate::commands::pill_feedback::send(
            app,
            "dictation-blocked",
            serde_json::to_value(BlockedEvent {
                generation,
                kind,
                action,
            })
            .unwrap(),
        );
    }
}
pub fn mic_blocked(app: &AppHandle, generation: u64, error: &str) {
    crate::telemetry::capture_error("audio_device_failed", crate::telemetry::current_context());
    let error = error.to_ascii_lowercase();
    let (kind, action) = if error.contains("permission") || error.contains("access") {
        (
            BlockedKind::MicPermissionDenied,
            IslandAction::OpenMicSettings,
        )
    } else if error.contains("busy") || error.contains("in use") {
        (BlockedKind::MicBusy, IslandAction::ChooseMic)
    } else {
        (BlockedKind::MicMissing, IslandAction::ChooseMic)
    };
    blocked(app, generation, kind, action);
}
pub fn polish_reason(error: &crate::ai::error::AiProviderError) -> PolishReason {
    use crate::ai::error::AiProviderError;
    match error {
        AiProviderError::Timeout => PolishReason::Timeout,
        AiProviderError::RateLimited => PolishReason::RateLimited,
        AiProviderError::Network | AiProviderError::ServiceUnavailable => PolishReason::Network,
        _ => PolishReason::Error,
    }
}
pub fn too_short<R: Runtime>(app: &AppHandle<R>, generation: u64, hold: bool) {
    crate::observability::emit(
        "island_state",
        vec![("state", "recording_too_short".into())],
        Some(generation),
    );
    crate::commands::pill_feedback::send(
        app,
        "recording-too-short",
        serde_json::json!({"generation":generation,"mode":if hold {"hold"} else {"toggle"}}),
    );
}

/// User-initiated navigation is the only place recovery may activate a window.
#[tauri::command]
pub async fn island_action(app: AppHandle, action: IslandAction) -> Result<(), String> {
    island_action_from(app, action, "island").await
}
pub(crate) async fn island_action_from(
    app: AppHandle,
    action: IslandAction,
    source: &str,
) -> Result<(), String> {
    if !matches!(action, IslandAction::OpenSettings) {
        crate::observability::action(
            serde_json::to_value(action)
                .unwrap()
                .as_str()
                .unwrap_or("open_settings"),
            source,
        );
    }
    let result = island_action_inner(app, action, source).await;
    if result.is_err() {
        crate::telemetry::capture_error(
            "island_action_failed",
            crate::telemetry::current_context(),
        );
    }
    result
}
async fn island_action_inner(
    app: AppHandle,
    action: IslandAction,
    source: &str,
) -> Result<(), String> {
    match action {
        IslandAction::OpenSettings => {
            Box::pin(crate::menu::actions::run_from(app, "nav_settings", source)).await
        }
        IslandAction::RecheckLicense => {
            crate::commands::license::revalidate_license(app.clone()).await?;
            crate::menu::runtime::clear_blocked();
            crate::menu::runtime::refresh(&app);
            Ok(())
        }
        IslandAction::OpenMicSettings => crate::commands::permissions::open_microphone_settings(),
        IslandAction::OpenAccessibility => {
            crate::commands::permissions::open_accessibility_settings()
        }
        _ => {
            // The pill's Open carries the same pre-trial kind as the refusal, so the app answers alike.
            let trial_not_started = matches!(action, IslandAction::OpenLicense)
                && matches!(
                    &*app.state::<AppState>().license_cache.read().await,
                    crate::commands::license::RuntimeLicenseCache::Ready(cached)
                        if cached.status.status == crate::license::LicenseState::None
                );
            match action {
                IslandAction::OpenLicense => app.emit_to(
                    "main",
                    "license-required",
                    serde_json::json!({
                        "action": "restore",
                        "kind": if trial_not_started { "trial_not_started" } else { "trial_ended" }
                    }),
                ),
                IslandAction::OpenStorage => app.emit_to(
                    "main",
                    "soniox-storage-limit",
                    serde_json::json!({"autoHealed":false}),
                ),
                _ => app.emit_to("main", "island-navigate", action),
            }
            .map_err(|_| "Could not open settings".to_string())?;
            crate::commands::window::focus_main_window(app).await
        }
    }
}

// Internal delivery plan: deliberately not serializable or emitted.
#[derive(Debug)]
pub(crate) struct DesktopWritingSuccessPlan {
    pub(crate) final_text: String,
    pub(crate) writing_metadata: Option<serde_json::Value>,
    pub(crate) should_deliver: bool,
    pub(crate) save_history_entries: usize,
}

pub(crate) fn plan_translation_failure(
    transcription: &crate::transcription::TranscriptionResult,
    target_language: &str,
) -> DesktopWritingSuccessPlan {
    DesktopWritingSuccessPlan {
        final_text: transcription.raw_text.clone(),
        writing_metadata: Some(
            crate::commands::audio::build_translation_failed_history_metadata(target_language),
        ),
        should_deliver: true,
        save_history_entries: 1,
    }
}

pub fn polish_was_guarded(result: &crate::writing::WritingResult) -> bool {
    result.polish_enabled
        && result.mode != crate::ai::prompts::EnhancementPreset::PersonalDictation
        && (result.stage_timings.ai_polish_ms.is_none()
            || result
                .applied_operations
                .iter()
                .any(|op| op.kind == crate::writing::WritingOperationKind::FinalGuard))
}

pub fn emit_visible_main<S: serde::Serialize + Clone>(
    app: &AppHandle,
    event: &str,
    payload: S,
) -> Result<(), tauri::Error> {
    if app
        .get_webview_window("main")
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false)
    {
        app.emit_to("main", event, payload)
    } else {
        Ok(())
    }
}

pub fn recovery_for_failure(
    failure: &TranscriptionFailure,
    selection: &ActiveEngineSelection,
) -> Option<RecoveryKind> {
    if matches!(
        failure,
        TranscriptionFailure::Local {
            code: Some(TranscriptionErrorCode::Cancelled),
            ..
        }
    ) {
        return None;
    }
    if let TranscriptionFailure::Local { message, .. } = failure {
        if message.contains("too short") {
            return Some(RecoveryKind::NoSpeech);
        }
    }
    if !failure.is_retryable_failure() {
        return None;
    }
    Some(match failure {
        TranscriptionFailure::Remote(_) => RecoveryKind::RemoteOffline,
        TranscriptionFailure::Local {
            code: Some(TranscriptionErrorCode::TransportFailed),
            ..
        } => RecoveryKind::NetworkOffline,
        TranscriptionFailure::Local {
            code:
                Some(
                    TranscriptionErrorCode::ModelUnavailable
                    | TranscriptionErrorCode::EngineUnavailable,
                ),
            ..
        } => RecoveryKind::ModelMissing,
        _ if matches!(selection, ActiveEngineSelection::Cloud { .. }) => RecoveryKind::CloudFailed,
        _ => RecoveryKind::Integrity,
    })
}

pub async fn validate_recording_license(app: &AppHandle) -> Result<(), String> {
    // Wait only while startup is checking. Never bypass invalid/expired licenses.
    crate::license::trial_clock::observe(app);
    let app_state = app.state::<AppState>();
    let license_state =
        crate::license::recording_readiness::wait_for_recording_license(&app_state.license_cache)
            .await;

    match license_state {
        RecordingLicenseState::CheckFailed => {
            log::warn!("Recording blocked: license check failed; recovery required");
            let message = "License check failed. Open License and retry, or re-enter your existing license key to activate it again.";
            blocked(
                app,
                current_recording_generation(),
                BlockedKind::LicenseCheckFailed,
                IslandAction::RecheckLicense,
            );
            let _ = emit_visible_main(
                app,
                "license-required",
                serde_json::json!({
                    "title": "License Check Failed",
                    "message": message,
                    "action": "restore"
                }),
            );
            return Err(message.to_string());
        }
        RecordingLicenseState::VerificationRequired => {
            log::warn!("Recording blocked: offline license verification window has ended");
            blocked(
                app,
                current_recording_generation(),
                BlockedKind::LicenseVerifyRequired,
                IslandAction::RecheckLicense,
            );
            let _ = emit_visible_main(
                app,
                "license-required",
                serde_json::json!({
                    "title": "License Verification Required",
                    "message": "Connect to the internet and revalidate your license to continue recording.",
                    "action": "revalidate"
                }),
            );
            return Err("License verification required to record".to_string());
        }
        RecordingLicenseState::Blocked => {
            log::warn!("Recording blocked: no active license or trial");
            let trial_not_started = matches!(
                &*app_state.license_cache.read().await,
                crate::commands::license::RuntimeLicenseCache::Ready(cached)
                    if cached.status.status == crate::license::LicenseState::None
            );
            let (kind, title, message) = if trial_not_started {
                (
                    BlockedKind::TrialNotStarted,
                    "Start your free trial",
                    "Start your free trial here to dictate. If you already purchased a license, enter your key instead.",
                )
            } else {
                (
                    BlockedKind::TrialEnded,
                    "License Required",
                    "No active license or trial was found. If you already purchased a license, re-enter your existing key here to activate it again.",
                )
            };

            blocked(
                app,
                current_recording_generation(),
                kind,
                IslandAction::OpenLicense,
            );

            let _ = emit_visible_main(
                app,
                "license-required",
                serde_json::json!({
                    "title": title,
                    "message": message,
                    "action": "restore",
                    "kind": if trial_not_started { "trial_not_started" } else { "trial_ended" }
                }),
            );
            return Err("License required to record".to_string());
        }
        RecordingLicenseState::Ready => {}
        RecordingLicenseState::Loading => {
            log::warn!("Recording blocked: license cache not initialized yet");
            blocked(
                app,
                current_recording_generation(),
                BlockedKind::StartingUp,
                IslandAction::RecheckLicense,
            );
            return Err(
                "License status is still loading. Please try again in a moment.".to_string(),
            );
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dictation_paths_never_focus_the_dashboard() {
        for source in [
            include_str!("../commands/audio.rs"),
            include_str!("../cloud_stt/soniox.rs"),
        ] {
            assert!(!source.contains("focus_main_window"));
        }
    }
    #[test]
    fn polish_failures_and_all_note_shapes_use_closed_codes() {
        use crate::ai::error::AiProviderError;
        for (error, reason) in [
            (AiProviderError::Timeout, "timeout"),
            (AiProviderError::RateLimited, "rate_limited"),
            (AiProviderError::Network, "network"),
            (AiProviderError::BadResponse, "error"),
        ] {
            assert_eq!(serde_json::to_value(polish_reason(&error)).unwrap(), reason);
        }
        for note in [
            Note::MicSilent,
            Note::StorageFailed,
            Note::TranslateFailed,
            Note::ModelFallback {
                engine_short: "Whisper Large".into(),
                alt_engine_short: "Whisper Tiny".into(),
            },
            Note::GpuFallback {
                engine_short: "Whisper".into(),
            },
            Note::PolishSkipped {
                reason: PolishReason::Guard,
            },
            Note::CommandSkipped {
                reason: crate::insertion::voice_keys::SkipReason::TypedSince,
            },
        ] {
            let value = serde_json::to_value(NoteEvent {
                generation: 42,
                note,
            })
            .unwrap();
            assert!(value.as_object().unwrap().keys().all(|key| matches!(
                key.as_str(),
                "generation" | "kind" | "reason" | "engine_short" | "alt_engine_short"
            )));
        }
    }

    #[test]
    fn note_payload_is_closed_and_content_free() {
        let value = serde_json::to_value(NoteEvent {
            generation: 42,
            note: Note::MicDropped { captured_ms: 1000 },
        })
        .unwrap();
        assert_eq!(
            value,
            serde_json::json!({"generation":42,"kind":"mic_dropped","captured_ms":1000})
        );
        assert_eq!(
            serde_json::to_value(PolishReason::RateLimited).unwrap(),
            "rate_limited"
        );
    }
}
