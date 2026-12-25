//! Transcription outcome shaping: failure classification, writing/history metadata,
//! AI failure presentation, prompt context, and polish analytics.
use super::*;

/// Closed-vocabulary engine label for failure-event tags (plan 060).
pub(super) fn engine_kind_label(selection: &ActiveEngineSelection) -> &'static str {
    match selection {
        ActiveEngineSelection::Whisper { .. } => "whisper",
        ActiveEngineSelection::Parakeet { .. } => "parakeet",
        ActiveEngineSelection::Cloud { provider, .. } => provider.id(),
        ActiveEngineSelection::Remote { .. } => "remote",
    }
}

/// Model name for failure-event tags; empty for engines without one
/// (remote servers carry user-chosen names — never sent).
pub(super) fn engine_model_label(selection: &ActiveEngineSelection) -> String {
    match selection {
        ActiveEngineSelection::Whisper { model_name, .. }
        | ActiveEngineSelection::Parakeet { model_name, .. }
        | ActiveEngineSelection::Cloud { model_name, .. } => model_name.clone(),
        ActiveEngineSelection::Remote { .. } => String::new(),
    }
}

/// The failure's own message, for local classification only. Never sent.
pub(super) fn transcription_failure_message(failure: &TranscriptionFailure) -> &str {
    match failure {
        TranscriptionFailure::Local { message, .. } => message,
        TranscriptionFailure::Remote(_) => "",
    }
}

/// Closed failure-class vocabulary driving `flow.transcription.failed.*`
/// event names. Executor failures retain their typed code; legacy desktop
/// failures still use the string marker fallback.
pub(super) fn transcription_failure_class(failure: &TranscriptionFailure) -> String {
    let class = match failure {
        TranscriptionFailure::Local {
            code: Some(code), ..
        } => match code {
            TranscriptionErrorCode::Timeout => "timeout",
            TranscriptionErrorCode::StorageLimitExceeded => "cloud_storage_limit",
            TranscriptionErrorCode::TransportFailed => "transport",
            TranscriptionErrorCode::Unauthorized => "auth",
            TranscriptionErrorCode::ModelUnavailable
            | TranscriptionErrorCode::EngineUnavailable => "model_unavailable",
            _ => "engine_failed",
        },
        TranscriptionFailure::Local {
            message,
            code: None,
        } => {
            let lower = message.to_ascii_lowercase();
            if lower.contains("timed out") {
                "timeout"
            } else if lower.contains("storage limit") {
                "cloud_storage_limit"
            } else if lower.contains("could not reach")
                || lower.contains("rate limit")
                || lower.contains("network")
            {
                "transport"
            } else if lower.contains("invalid api key") || lower.contains("authentication") {
                "auth"
            } else if lower.contains("model") {
                "model_unavailable"
            } else {
                "engine_failed"
            }
        }
        TranscriptionFailure::Remote(err) => match err {
            RemoteClientError::IdentityChanged { .. }
            | RemoteClientError::AuthFailed { .. }
            | RemoteClientError::HostLicense { .. } => "remote_auth",
            RemoteClientError::Timeout { .. } => "remote_timeout",
            RemoteClientError::ConnectFailed { .. } => "remote_connect",
            RemoteClientError::HttpStatus { .. } => "remote_http",
            RemoteClientError::ResponseDecode { .. } | RemoteClientError::ResponseSchema { .. } => {
                "remote_response"
            }
            RemoteClientError::RequestBuild { .. } | RemoteClientError::JoinFailed { .. } => {
                "remote_internal"
            }
        },
    };
    class.to_string()
}

#[derive(Debug, Clone)]
pub(crate) enum TranscriptionFailure {
    Local {
        message: String,
        code: Option<TranscriptionErrorCode>,
    },
    Remote(RemoteClientError),
}

impl TranscriptionFailure {
    pub(super) fn local(message: String) -> Self {
        Self::Local {
            message,
            code: None,
        }
    }

    pub(super) fn is_cancelled(&self) -> bool {
        match self {
            Self::Local { message, code } => {
                matches!(code, Some(TranscriptionErrorCode::Cancelled))
                    || message.contains("cancelled")
                    || message.contains("Cancelled")
            }
            Self::Remote(_) => false,
        }
    }

    pub(super) fn message(&self) -> String {
        match self {
            Self::Local { message, .. } => message.clone(),
            Self::Remote(error) => error.to_string(),
        }
    }

    pub(super) fn error_kind(&self) -> &'static str {
        match self {
            Self::Local { .. } => "local",
            Self::Remote(error) => remote_client_error_kind(error),
        }
    }

    pub(super) fn server_error_body(&self) -> Option<&str> {
        match self {
            Self::Local { .. } => None,
            Self::Remote(error) => error.server_error_body(),
        }
    }

    /// Whether a failed attempt's recording should be preserved for retry: genuine
    /// engine/network failures, not user cancellation or a too-short clip.
    pub(crate) fn is_retryable_failure(&self) -> bool {
        match self {
            Self::Remote(_) => true,
            Self::Local { message, .. } => !self.is_cancelled() && !message.contains("too short"),
        }
    }
}

fn remote_client_error_kind(error: &RemoteClientError) -> &'static str {
    match error {
        RemoteClientError::IdentityChanged { .. } => "remote_identity_changed",
        RemoteClientError::AuthFailed { .. } => "remote_auth_failed",
        RemoteClientError::HostLicense { .. } => "remote_host_license",
        RemoteClientError::Timeout { .. } => "remote_timeout",
        RemoteClientError::ConnectFailed { .. } => "remote_connect_failed",
        RemoteClientError::HttpStatus { .. } => "remote_http_status",
        RemoteClientError::ResponseDecode { .. } => "remote_response_decode",
        RemoteClientError::ResponseSchema { .. } => "remote_response_schema",
        RemoteClientError::RequestBuild { .. } => "remote_request_build",
        RemoteClientError::JoinFailed { .. } => "remote_join_failed",
    }
}

pub(crate) fn build_failed_transcription_row(
    failure: &TranscriptionFailure,
    model: &str,
    recording_file: &str,
) -> serde_json::Value {
    serde_json::json!({
        "text": "Transcription failed - re-transcribe after resolving the issue",
        "model": model,
        "timestamp": chrono::Utc::now().to_rfc3339(),
        "recording_file": recording_file,
        "status": "failed",
        "error_kind": failure.error_kind(),
        "error_detail": failure.message(),
        "error_body": failure.server_error_body(),
        "can_retry_from_history": true,
    })
}

pub(crate) fn build_transcription_job(
    source: TranscriptionSource,
    engine: impl Into<String>,
    model: impl Into<String>,
    spoken_language: Option<String>,
    translate_to_english: bool,
) -> TranscriptionJob {
    TranscriptionJob::from_legacy_settings(
        source,
        engine,
        model,
        spoken_language,
        translate_to_english,
    )
}

/// Map the executor's typed [`crate::transcription::error::TranscriptionError`] back onto the desktop's
/// `TranscriptionFailure`, preserving the existing failure dispatch (cancel /
/// timeout / generic). Translation failures never reach here — they are a
/// writing-stage outcome, not a transcription failure.
pub(crate) fn desktop_failure_from_transcription_error(
    error: crate::transcription::error::TranscriptionError,
) -> TranscriptionFailure {
    let message = match error.code {
        TranscriptionErrorCode::Cancelled => "Transcription cancelled".to_string(),
        TranscriptionErrorCode::Timeout => "Transcription timed out".to_string(),
        _ => match error.detail {
            Some(detail) if !detail.is_empty() => format!("{}: {}", error.user_message, detail),
            _ => error.user_message,
        },
    };
    TranscriptionFailure::Local {
        message,
        code: Some(error.code),
    }
}

pub(crate) fn is_non_speech_transcript(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "" | "[blank_audio]"
            | "[sound]"
            | "[music]"
            | "[noise]"
            | "[inaudible]"
            | "(silence)"
            | "(music)"
            | "(noise)"
    )
}

pub(super) fn build_writing_history_metadata(
    transcription: &TranscriptionResult,
    writing: Option<&crate::writing::WritingResult>,
) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    map.insert(
        "source".into(),
        serde_json::to_value(transcription.source).unwrap_or(serde_json::Value::Null),
    );
    map.insert("engine".into(), transcription.engine.clone().into());
    if let Some(v) = transcription.timings.audio_duration_ms {
        map.insert("audio_duration_ms".into(), v.into());
    }
    if let Some(v) = transcription.timings.processing_duration_ms {
        map.insert("processing_duration_ms".into(), v.into());
    }
    if let Some(v) = transcription.timings.spans_ms.as_ref() {
        map.insert("timings_ms".into(), v.clone());
    }
    map.insert("diarized".into(), transcription.words.is_some().into());
    if let Some(wr) = writing {
        map.insert(
            "mode".into(),
            serde_json::to_value(wr.mode).unwrap_or(serde_json::Value::Null),
        );
        map.insert("output_language".into(), wr.output_language.clone().into());
        map.insert(
            "transcript_language".into(),
            serde_json::json!(transcription.transcript_language),
        );
        map.insert(
            "spoken_language".into(),
            serde_json::json!(transcription.spoken_language),
        );
        map.insert("ai_applied".into(), wr.ai_applied.into());
        map.insert(
            "applied_operations".into(),
            serde_json::to_value(&wr.applied_operations)
                .unwrap_or(serde_json::Value::Array(vec![])),
        );
        map.insert(
            "warnings".into(),
            serde_json::to_value(&wr.warnings).unwrap_or(serde_json::Value::Array(vec![])),
        );
        map.insert(
            "context_hint".into(),
            serde_json::to_value(&wr.context_hint).unwrap_or(serde_json::Value::Null),
        );
        map.insert(
            "stage_timings".into(),
            serde_json::to_value(&wr.stage_timings).unwrap_or(serde_json::Value::Null),
        );
        if wr.ai_applied && wr.raw_text != wr.final_text {
            map.insert("original_text".into(), wr.raw_text.clone().into());
        } else if let Some(text) = wr.pre_edit_text.as_ref().filter(|t| **t != wr.final_text) {
            // Never `original_text`: that key marks a polished take.
            map.insert("pre_edit_text".into(), text.clone().into());
        }
        if !wr.ai_applied {
            if let Some(reason) = wr
                .polish_fallback_reason
                .as_deref()
                .filter(|reason| !reason.is_empty())
            {
                map.insert("polish_fallback_reason".into(), reason.into());
            }
        }
        if let Some(execution) = wr.ai_execution.as_ref() {
            if !execution.provider_id.is_empty() {
                map.insert("ai_provider".into(), execution.provider_id.clone().into());
            }
            if !execution.model_id.is_empty() {
                map.insert("ai_model".into(), execution.model_id.clone().into());
            }
        }
    }
    serde_json::Value::Object(map)
}

pub(super) fn record_insertion_timing(metadata: &mut Option<serde_json::Value>, insertion_ms: u64) {
    let Some(serde_json::Value::Object(map)) = metadata.as_mut() else {
        return;
    };
    let stage_timings = map
        .entry("stage_timings".to_string())
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    if let serde_json::Value::Object(stage_map) = stage_timings {
        stage_map.insert("insertion_ms".to_string(), insertion_ms.into());
    }
}

/// Metadata marking a history row whose required AI translation failed: the saved
/// `text` is the raw, untranslated transcript (kept so the user does not lose
/// their words). The frontend surfaces this as a "translation failed" badge so the
/// untranslated row is not mistaken for a successful translation.
pub(crate) fn build_translation_failed_history_metadata(
    target_language: &str,
) -> serde_json::Value {
    serde_json::json!({
        "translation_failed": true,
        "target_language": target_language,
    })
}
pub(super) fn ai_failure_category(error: &AiProviderError) -> &'static str {
    crate::ai::polish::fallback_reason_code(error)
}

#[cfg(test)]
pub(super) fn ai_failure_notice(error: &AiProviderError) -> &'static str {
    match error {
        AiProviderError::MissingApiKey => "AI key missing — check Settings",
        AiProviderError::InvalidApiKey => "AI key invalid — check Settings",
        AiProviderError::InvalidModel => "AI model unavailable",
        AiProviderError::UnsupportedProvider => "AI provider not supported",
        AiProviderError::Timeout => "AI service timed out",
        AiProviderError::Canceled => "AI formatting cancelled",
        AiProviderError::RateLimited => "AI rate limited",
        AiProviderError::ServiceUnavailable => "AI service unavailable",
        AiProviderError::Network => "Couldn't reach the AI service",
        AiProviderError::BadResponse => "AI service error",
        AiProviderError::Internal => "AI formatting failed",
        AiProviderError::OutputGuard(_) => "Polish skipped — raw text pasted",
        AiProviderError::CliAuthRequired(_) => "Polish sign-in required",
        AiProviderError::CliOutdated(_) => "CLI update required",
        AiProviderError::AgentCli(_) => "Polish failed",
    }
}

pub(super) fn ai_failure_payload(error: &AiProviderError) -> serde_json::Value {
    serde_json::json!({
        "category": ai_failure_category(error),
        "message": user_facing_message(error),
    })
}

pub(super) fn is_ai_auth_error(error: &AiProviderError) -> bool {
    matches!(
        error,
        AiProviderError::MissingApiKey
            | AiProviderError::InvalidApiKey
            | AiProviderError::CliAuthRequired(_)
    )
}

/// Auth notices are static curated strings. The CLI variant carries only
/// Voicetypr's static login command hint, never subprocess output.
pub(super) fn ai_auth_error_message(error: &AiProviderError) -> String {
    match error {
        AiProviderError::CliAuthRequired(_) => user_facing_message(error).into_owned(),
        _ => "Please check your AI API key in settings.".to_string(),
    }
}

pub(super) fn emit_enhancing_failed(app: &AppHandle, error: &AiProviderError) {
    if app.webview_windows().is_empty() {
        return;
    }
    let _ = app.emit("enhancing-failed", ai_failure_payload(error));
}

pub(super) fn notify_ai_polish_failure(app: &AppHandle, error: &AiProviderError) {
    emit_enhancing_failed(app, error);
    crate::outcome::present(
        app,
        crate::outcome::Scope::take(current_recording_generation()),
        crate::outcome::Outcome::Note(island::polish_note(error)),
    );

    if is_ai_auth_error(error) {
        let _ = emit_to_window(
            app,
            "main",
            "ai-enhancement-auth-error",
            ai_auth_error_message(error),
        );
    }
}

pub(super) fn plan_desktop_writing_success(
    transcription: &TranscriptionResult,
    writing_result: &crate::writing::WritingResult,
) -> DesktopWritingSuccessPlan {
    DesktopWritingSuccessPlan {
        final_text: writing_result.final_text.clone(),
        writing_metadata: Some(build_writing_history_metadata(
            transcription,
            Some(writing_result),
        )),
        should_deliver: true,
        save_history_entries: 1,
    }
}

pub(super) fn resolve_transcription_task_for_audio(
    uses_personal_dictation: bool,
    legacy_translate_to_english: bool,
    stored_transcription_task: Option<&str>,
) -> Result<String, String> {
    if uses_personal_dictation {
        Ok(TRANSCRIPTION_TASK_TRANSCRIBE.to_string())
    } else {
        Ok(normalize_transcription_task(
            stored_transcription_task,
            legacy_translate_to_english,
        ))
    }
}

pub fn compile_remote_request_context(
    app: &tauri::AppHandle,
    transcript_language: Option<&str>,
) -> Option<String> {
    let settings = crate::writing::vocabulary_scope::load(app, None).ok()?;
    crate::writing::compile_context_for_target(
        &settings,
        transcript_language,
        crate::writing::ProviderContextTarget::WhisperInitialPrompt,
    )
}

pub(crate) fn compile_whisper_initial_prompt(
    app: &AppHandle,
    language: Option<&str>,
) -> Option<String> {
    crate::writing::with_whisper_style_hint(
        compile_remote_request_context(app, language),
        language,
        crate::writing::ProviderContextTarget::WhisperInitialPrompt
            .capabilities()
            .max_bytes,
    )
}

pub(super) fn classify_polish_outcome(
    polish_enabled: bool,
    ai_failed: bool,
    ai_applied: bool,
    preset: crate::ai::prompts::EnhancementPreset,
    ai_execution_recorded: bool,
) -> crate::product_analytics::PolishOutcome {
    if !polish_enabled {
        crate::product_analytics::PolishOutcome::Disabled
    } else if ai_failed {
        crate::product_analytics::PolishOutcome::Fallback
    } else if ai_applied {
        crate::product_analytics::PolishOutcome::Applied
    } else if preset == crate::ai::prompts::EnhancementPreset::PersonalDictation
        || !ai_execution_recorded
    {
        crate::product_analytics::PolishOutcome::Skipped
    } else {
        crate::product_analytics::PolishOutcome::Unchanged
    }
}

#[cfg(test)]
mod failure_class_tests {
    use super::*;

    #[test]
    fn typed_failure_class_is_independent_of_display_text_and_detail() {
        use crate::transcription::error::TranscriptionError;
        for (code, class) in [
            (TranscriptionErrorCode::Unauthorized, "auth"),
            (TranscriptionErrorCode::TransportFailed, "transport"),
            (
                TranscriptionErrorCode::StorageLimitExceeded,
                "cloud_storage_limit",
            ),
            (
                TranscriptionErrorCode::ModelUnavailable,
                "model_unavailable",
            ),
            (
                TranscriptionErrorCode::EngineUnavailable,
                "model_unavailable",
            ),
            (TranscriptionErrorCode::Timeout, "timeout"),
            (TranscriptionErrorCode::EngineFailed, "engine_failed"),
        ] {
            let error = TranscriptionError::new(
                code,
                TranscriptionSource::DesktopRecording,
                "Display copy changed",
            )
            .with_detail("network model authentication timed out");
            let failure = desktop_failure_from_transcription_error(error);
            assert_eq!(transcription_failure_class(&failure), class);
        }
    }

    #[test]
    fn typed_failure_keeps_desktop_cancellation_and_history_messages() {
        use crate::transcription::error::TranscriptionError;
        for (code, message, retryable) in [
            (
                TranscriptionErrorCode::Cancelled,
                "Transcription cancelled",
                false,
            ),
            (
                TranscriptionErrorCode::Timeout,
                "Transcription timed out",
                true,
            ),
            (
                TranscriptionErrorCode::Unauthorized,
                "Display copy: provider detail",
                true,
            ),
        ] {
            let failure = desktop_failure_from_transcription_error(
                TranscriptionError::new(
                    code,
                    TranscriptionSource::DesktopRecording,
                    "Display copy",
                )
                .with_detail("provider detail"),
            );
            assert_eq!(failure.message(), message);
            assert_eq!(failure.is_retryable_failure(), retryable);
            assert_eq!(failure.error_kind(), "local");
        }
    }

    #[test]
    fn typed_cancellation_does_not_depend_on_message_matching() {
        let failure = TranscriptionFailure::Local {
            message: "engine stopped".into(),
            code: Some(TranscriptionErrorCode::Cancelled),
        };
        assert!(failure.is_cancelled());
        assert!(!failure.is_retryable_failure());
    }

    #[test]
    fn legacy_failures_keep_string_classification() {
        assert_eq!(
            transcription_failure_class(&TranscriptionFailure::local(
                "Transcription timed out".into()
            )),
            "timeout"
        );
        assert_eq!(
            transcription_failure_class(&TranscriptionFailure::local("network error".into())),
            "transport"
        );
    }
}
#[cfg(test)]
#[path = "audio_outcomes_auth_tests.rs"]
mod auth_tests;
