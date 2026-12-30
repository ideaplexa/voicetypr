//! Island problem events and recovery policies. Never serialize provider errors.
use crate::commands::audio::{RecordingLicenseState, TranscriptionFailure};
use crate::transcription::{engines::ActiveEngineSelection, error::TranscriptionErrorCode};
use crate::AppState;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryKind {
    Unknown,
    CloudFailed,
    NetworkOffline,
    ModelMissing,
    RemoteOffline,
    /// Real non-zero input arrived, but no speech was heard with high confidence.
    NoSpeech,
    /// The mic sent only digital zeroes: perhaps it is muted or disconnected.
    NoAudio,
    Integrity,
    MicDroppedEmpty,
    /// The local engine ran out of time (often a cold load); the same model can retry.
    EngineTimedOut,
    /// The local engine failed for another reason; the same model can retry.
    EngineFailed,
    /// The cloud provider rejected the API key; fixing the key lets it retry.
    KeyRejected,
    /// Audio stopped reaching the disk partway through the take: only what
    /// was written before is kept, and only an explicit retry transcribes it.
    Incomplete,
}
impl RecoveryKind {
    pub fn ttl_ms(self) -> u64 {
        if matches!(self, Self::NoSpeech | Self::NoAudio) {
            30_000
        } else {
            600_000
        }
    }
    /// Whether "save failed recordings" keeps this kind on disk for days. A
    /// take that heard nothing is not a failure, so it stays temporary.
    pub fn saved_with_failed_recordings(self) -> bool {
        !matches!(self, Self::NoSpeech | Self::NoAudio | Self::MicDroppedEmpty)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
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
    DiskFull,
    MicPermissionDenied,
    MicMissing,
    MicBusy,
    /// The microphone would not start, for a reason the recorder did not name.
    MicFailed,
    AccessibilityOff,
    StartingUp,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, Serialize)]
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
    /// Polish, where the note for AI apps is turned on and edited.
    OpenAgentNote,
}
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PolishReason {
    Timeout,
    RateLimited,
    Network,
    Guard,
    /// The polished text changed a number, a negation, the language or what was said.
    ChangedNumber,
    ChangedNegation,
    ChangedLanguage,
    ChangedContent,
    /// Polish never ran: the take has too many words without a sentence end
    /// for the built-in model.
    LongUnpunctuated,
    Error,
}
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Note {
    CommandMode {
        reason: crate::command_mode::Reason,
    },
    MicDropped {
        captured_ms: u64,
    },
    MicSilent,
    MicSilentLive,
    StorageFailed,
    /// The disk filled mid-take and the take stopped there. `captured_ms` is
    /// how much of it is readable (0: nothing reached the disk); `None` when
    /// its audio is kept for a retry but could not be read yet.
    DiskFull {
        captured_ms: Option<u64>,
    },
    /// Writing the audio failed for another reason mid-take; the same
    /// `captured_ms` as [`Note::DiskFull`].
    WriteFailed {
        captured_ms: Option<u64>,
    },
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
    /// A local agent CLI needs sign-in or an update. `command` is Voicetypr's
    /// static curated command hint, never subprocess output, so the pill may
    /// show it and copy it on request.
    PolishCliCommand {
        /// True: sign-in required; false: CLI update required.
        auth: bool,
        command: &'static str,
    },
    /// "Delete that" did nothing, and why.
    CommandSkipped {
        reason: crate::insertion::voice_keys::SkipReason,
    },
    /// The text was pasted but the app's Enter after pasting was not pressed, and why.
    SendSkipped {
        reason: crate::insertion::send::SendSkipped,
    },
    /// The first good paste into an AI app offers the note for AI apps, once.
    AgentNoteOffer,
    /// The mic changed mid-take before any voice reached it: nothing was
    /// lost, the next take already uses the new mic.
    MicSwitched,
    /// macOS is compiling Parakeet for the Neural Engine; the take waits and is kept.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    ParakeetPreparing,
}
/// The `dictation-note` wire shape. Only `crate::outcome` sends it.
#[derive(Clone, Serialize)]
pub(crate) struct NoteEvent {
    pub(crate) generation: u64,
    #[serde(flatten)]
    pub(crate) note: Note,
}
/// Enumerated withdrawal, scoped to the take. Never contains capture context.
pub fn withdraw_live_mic_silent(app: &AppHandle, generation: u64) {
    crate::commands::pill_feedback::withdraw_live_mic_silent(app, generation);
}
/// The pill note for a Polish failure. CLI sign-in/update errors carry their
/// static curated command so the card can offer to copy it; everything else
/// stays a content-free reason.
pub fn polish_note(error: &crate::ai::error::AiProviderError) -> Note {
    use crate::ai::error::AiProviderError;
    match error {
        AiProviderError::CliAuthRequired(command) => Note::PolishCliCommand {
            auth: true,
            command,
        },
        AiProviderError::CliOutdated(command) => Note::PolishCliCommand {
            auth: false,
            command,
        },
        _ => Note::PolishSkipped {
            reason: polish_reason(error),
        },
    }
}

pub fn polish_reason(error: &crate::ai::error::AiProviderError) -> PolishReason {
    use crate::ai::{error::AiProviderError, output_guard::OutputGuardReason};
    match error {
        AiProviderError::Timeout => PolishReason::Timeout,
        AiProviderError::RateLimited => PolishReason::RateLimited,
        AiProviderError::Network | AiProviderError::ServiceUnavailable => PolishReason::Network,
        AiProviderError::OutputGuard(reason) => match reason {
            OutputGuardReason::ChangedNumber => PolishReason::ChangedNumber,
            OutputGuardReason::ChangedNegation => PolishReason::ChangedNegation,
            OutputGuardReason::ChangedLanguage => PolishReason::ChangedLanguage,
            OutputGuardReason::ChangedContent | OutputGuardReason::ChangedSentences => {
                PolishReason::ChangedContent
            }
            OutputGuardReason::LongUnpunctuated => PolishReason::LongUnpunctuated,
            OutputGuardReason::MetaReply | OutputGuardReason::Answered => PolishReason::Guard,
        },
        _ => PolishReason::Error,
    }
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
        IslandAction::OpenMicSettings => {
            crate::commands::permissions::open_microphone_settings(None)
        }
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

#[derive(Clone, Copy)]
pub(crate) struct CaptureRecovery {
    pub(crate) kind: RecoveryKind,
    pub(crate) source_changed: bool,
}

impl From<RecoveryKind> for CaptureRecovery {
    fn from(kind: RecoveryKind) -> Self {
        Self {
            kind,
            source_changed: false,
        }
    }
}

#[cfg(test)]
pub fn recovery_for_failure(
    failure: &TranscriptionFailure,
    selection: &ActiveEngineSelection,
) -> Option<RecoveryKind> {
    capture_recovery_for_failure(failure, selection).map(|recovery| recovery.kind)
}

pub(crate) fn capture_recovery_for_failure(
    failure: &TranscriptionFailure,
    selection: &ActiveEngineSelection,
) -> Option<CaptureRecovery> {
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
            return Some(RecoveryKind::NoSpeech.into());
        }
    }
    if !failure.is_retryable_failure() {
        return None;
    }
    let kind = match failure {
        TranscriptionFailure::Remote(_) => RecoveryKind::RemoteOffline,
        TranscriptionFailure::Local {
            code: None,
            message,
        } if matches!(selection, ActiveEngineSelection::Remote { .. })
            && message == super::origin::REFUSED =>
        {
            return Some(CaptureRecovery {
                kind: RecoveryKind::RemoteOffline,
                source_changed: true,
            });
        }
        TranscriptionFailure::Local {
            code: Some(TranscriptionErrorCode::EngineUnavailable),
            message,
        } if matches!(selection, ActiveEngineSelection::Cloud { .. })
            && matches!(
                message.as_str(),
                super::origin::REFUSED | crate::commands::audio::route::CLOUD_CHANGED
            ) =>
        {
            return Some(CaptureRecovery {
                kind: RecoveryKind::CloudFailed,
                source_changed: true,
            });
        }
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
        TranscriptionFailure::Local {
            code: Some(TranscriptionErrorCode::Unauthorized),
            ..
        } => RecoveryKind::KeyRejected,
        _ if matches!(selection, ActiveEngineSelection::Cloud { .. }) => RecoveryKind::CloudFailed,
        TranscriptionFailure::Local {
            code: Some(TranscriptionErrorCode::Timeout),
            ..
        } => RecoveryKind::EngineTimedOut,
        _ => RecoveryKind::EngineFailed,
    };
    Some(kind.into())
}

pub async fn validate_recording_license(app: &AppHandle) -> Result<(), crate::outcome::Told> {
    use crate::outcome::{fail_now, Outcome, Refusal};
    // Wait only while startup is checking. Never bypass invalid/expired licenses.
    crate::license::trial_clock::observe(app);
    let app_state = app.state::<AppState>();
    let license_state =
        crate::license::recording_readiness::wait_for_recording_license(&app_state.license_cache)
            .await;

    match license_state {
        RecordingLicenseState::CheckFailed => {
            log::warn!("Recording blocked: license check failed; recovery required");
            Err(fail_now(
                app,
                Outcome::Refused(Refusal::LicenseCheckFailed),
                "License check failed. Open License and retry, or re-enter your existing license key to activate it again.",
            ))
        }
        RecordingLicenseState::VerificationRequired => {
            log::warn!("Recording blocked: offline license verification window has ended");
            Err(fail_now(
                app,
                Outcome::Refused(Refusal::LicenseVerifyRequired),
                "License verification required to record",
            ))
        }
        RecordingLicenseState::Blocked => {
            log::warn!("Recording blocked: no active license or trial");
            let trial_not_started = matches!(
                &*app_state.license_cache.read().await,
                crate::commands::license::RuntimeLicenseCache::Ready(cached)
                    if cached.status.status == crate::license::LicenseState::None
            );
            Err(fail_now(
                app,
                Outcome::Refused(if trial_not_started {
                    Refusal::TrialNotStarted
                } else {
                    Refusal::TrialEnded
                }),
                "License required to record",
            ))
        }
        RecordingLicenseState::Ready => Ok(()),
        RecordingLicenseState::Loading => {
            log::warn!("Recording blocked: license cache not initialized yet");
            Err(fail_now(
                app,
                Outcome::Refused(Refusal::LicenseLoading),
                "License status is still loading. Please try again in a moment.",
            ))
        }
    }
}

#[cfg(test)]
#[path = "island_tests.rs"]
mod tests;
