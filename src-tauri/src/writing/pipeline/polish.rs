use std::time::Instant;

use tauri::{AppHandle, Manager};

use crate::ai::error::{persisted_message, AiProviderError};
use crate::ai::language_intent::present_language;
use crate::commands::settings::FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT;
use crate::transcription::TranscriptionResult;
use crate::writing::{
    compile_context_for_target, format_for_transcription, protected_terms, AiExecutionMetadata,
    AppliedWritingOperation, FormatStageSettings, ProviderContextTarget, WritingError,
    WritingOperationKind, WritingSettings, WritingWarning,
};

use super::config::EffectiveConfig;

pub(super) fn record_output_language_transform_fallback(
    warnings: &mut Vec<WritingWarning>,
    output_language: &mut String,
    transcript_language: Option<&str>,
    code: &str,
    message: String,
) {
    warnings.push(WritingWarning {
        code: code.to_string(),
        message,
    });

    // The text was NOT transformed, so the output stays in the transcript's own
    // language — never the requested target. When the transcript language is
    // known, report it; when the source language is unknown (engine omitted
    // it, remote STT, pre-detection models), fall back to the "same as
    // transcript" sentinel rather than falsely reporting a target language the
    // transform never produced.
    *output_language = match present_language(transcript_language) {
        Some(language) => language.to_string(),
        None => FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT.to_string(),
    };
}

pub(crate) fn smart_formatting_ai_context(
    settings: &WritingSettings,
    transcript_language: Option<&str>,
) -> Option<String> {
    compile_context_for_target(
        settings,
        transcript_language,
        ProviderContextTarget::SmartFormatting,
    )
}

pub(super) struct SmartFormattingRequest<'a> {
    pub(super) indic: Option<transcript_text::scripts::IndicPolishIntent>,
    pub(super) generation: u64,
    pub(super) app: AppHandle,
    pub(super) text: &'a str,
    pub(super) transcript_language: Option<String>,
    pub(super) output_language: &'a mut String,
    pub(super) translation_target: Option<&'a str>,
    pub(super) config: &'a EffectiveConfig,
    pub(super) settings: &'a WritingSettings,
    pub(super) needs_output_language_transform: bool,
    pub(super) local_polish: bool,
    pub(super) tone_app_name: Option<&'a str>,
    pub(super) applied_operations: &'a mut Vec<AppliedWritingOperation>,
    pub(super) warnings: &'a mut Vec<WritingWarning>,
}

#[derive(Debug)]
pub(super) struct SmartFormattingOutcome {
    pub(super) text: String,
    pub(super) error: Option<AiProviderError>,
    pub(super) duration_ms: Option<u64>,
    pub(super) execution: Option<AiExecutionMetadata>,
}

pub(super) async fn run_smart_formatting(
    request: SmartFormattingRequest<'_>,
) -> Result<(String, u64, AiExecutionMetadata), crate::commands::ai::AiPolishAttemptError> {
    crate::local_polish::labs::dispatch(
        request.local_polish,
        request,
        run_local_polish,
        run_configured_polish,
    )
    .await
}

/// Local Light: punctuation and case from the local tagger on format.rs's
/// output (the request text). A failure or a changed word keeps that text.
async fn run_local_polish(
    request: SmartFormattingRequest<'_>,
) -> Result<(String, u64, AiExecutionMetadata), crate::commands::ai::AiPolishAttemptError> {
    use crate::local_polish::{labs::Reason, light};
    let started = Instant::now();
    let language = request.transcript_language.as_deref();
    let protected = protected_terms(request.settings, language);
    let cancel = crate::commands::ai_lifecycle::polish_cancellation();
    let attempt = match request.app.try_state::<light::Light>() {
        Some(light) => {
            light
                .attempt(request.text, language, &protected, &cancel)
                .await
        }
        None => Err(Reason::Unsupported),
    };
    let added_ms = started.elapsed().as_millis() as u64;
    let outcome = attempt
        .as_ref()
        .map_or_else(|reason| reason.code(), |_| "ok");
    log::info!("route=local_light outcome={outcome} added_ms={added_ms}");
    let provider_id = "local-light".to_string();
    let model_id = light::MODEL.to_string();
    let tagged = attempt.map_err(|reason| crate::commands::ai::AiPolishAttemptError {
        error: match reason {
            Reason::Guard(reason) => AiProviderError::OutputGuard(reason),
            Reason::Timeout | Reason::Warming => AiProviderError::Timeout,
            Reason::Denied => AiProviderError::Canceled,
            Reason::Unsupported => AiProviderError::UnsupportedProvider,
            _ => AiProviderError::BadResponse,
        },
        provider_id: provider_id.clone(),
        model_id: model_id.clone(),
    })?;
    if tagged != request.text {
        request.applied_operations.push(AppliedWritingOperation {
            kind: WritingOperationKind::AiCleanup,
            detail: String::new(),
        });
    }
    Ok((
        tagged,
        added_ms,
        AiExecutionMetadata {
            provider_id,
            model_id,
        },
    ))
}

/// Suppress Voicetypr's local filler removal when Gemini native cleanup
/// (`SMART`) is active for this take, matching the mutually exclusive 3-way
/// cleanup selector without overwriting the shared `transcript_remove_fillers`
/// preference for other models. Desktop Gemini takes often store `"gemini"` as
/// `transcription.model`, so resolve the executed model id the same way
/// `executor::route` does before checking `has_native_cleanup`.
pub(super) fn effective_local_remove_fillers(
    engine: &str,
    model: &str,
    selected_gemini_model: impl FnOnce() -> &'static str,
    remove_fillers: bool,
    gemini_native_cleanup: bool,
) -> bool {
    let gemini_cleaned = gemini_native_cleanup && engine == "gemini" && {
        let executed = crate::cloud_stt::CloudProvider::Gemini
            .execution_model_id(model, selected_gemini_model);
        crate::cloud_stt::gemini::has_native_cleanup(executed)
    };
    remove_fillers && !gemini_cleaned
}

/// The format stage with the user's settings, unlogged and unrecorded.
pub(super) fn format_take(
    app: &AppHandle,
    text: &str,
    transcription: &TranscriptionResult,
    language: Option<&str>,
    settings: &WritingSettings,
) -> Option<String> {
    format_for_transcription(
        text,
        transcription,
        language,
        FormatStageSettings {
            paragraphs: crate::commands::settings::read_transcript_paragraphs(app),
            remove_fillers: effective_local_remove_fillers(
                &transcription.engine,
                &transcription.model,
                || {
                    crate::cloud_stt::CloudProvider::Gemini
                        .selected_model(app)
                        .id
                },
                crate::commands::settings::read_transcript_remove_fillers(app),
                crate::commands::settings::read_gemini_native_cleanup(app),
            ),
        },
        &protected_terms(settings, language),
    )
}

/// The shared local formatting stage, as it runs when Polish is off.
pub(super) fn run_format_stage(
    app: &AppHandle,
    text: &str,
    transcription: &TranscriptionResult,
    language: Option<&str>,
    settings: &WritingSettings,
    applied_operations: &mut Vec<AppliedWritingOperation>,
) -> String {
    let format_started = Instant::now();
    let formatted = format_take(app, text, transcription, language, settings);
    log::info!(
        "transcription_stage_timing stage=format duration_ms={} changed={}",
        format_started.elapsed().as_millis(),
        formatted.is_some()
    );
    match formatted {
        Some(text) => {
            applied_operations.push(AppliedWritingOperation {
                kind: WritingOperationKind::FormatTranscript,
                detail: "Formatted transcript".to_string(),
            });
            text
        }
        None => text.to_owned(),
    }
}

async fn run_configured_polish(
    request: SmartFormattingRequest<'_>,
) -> Result<(String, u64, AiExecutionMetadata), crate::commands::ai::AiPolishAttemptError> {
    let options = crate::ai::EnhancementOptions {
        preset: request.config.preset,
    };
    let ai_context =
        smart_formatting_ai_context(request.settings, request.transcript_language.as_deref());
    let destination = request.config.destination_profile();
    let result = crate::commands::ai::polish_text_typed(
        &request.app,
        request.text,
        &options,
        request.translation_target,
        request.transcript_language.as_deref(),
        ai_context.as_deref(),
        destination,
        request.tone_app_name,
        request.needs_output_language_transform,
        request.settings.spoken_punctuation,
        request.indic,
        request.generation,
    )
    .await;
    match result {
        Ok(result) => {
            let crate::ai::contract::AiPolishResult {
                output_text: enhanced,
                provider_id,
                model_id,
                duration_ms,
                ..
            } = result;
            if enhanced.trim().is_empty() {
                return Err(crate::commands::ai::AiPolishAttemptError {
                    error: AiProviderError::BadResponse,
                    provider_id,
                    model_id,
                });
            }

            if enhanced != request.text {
                request.applied_operations.push(AppliedWritingOperation {
                    kind: if request.needs_output_language_transform {
                        WritingOperationKind::Translation
                    } else {
                        WritingOperationKind::AiCleanup
                    },
                    detail: if request.needs_output_language_transform {
                        format!(
                            "Translated/rewrote transcript to {} using {:?}",
                            request.output_language, request.config.preset
                        )
                    } else {
                        format!("Applied {:?} cleanup", request.config.preset)
                    },
                });
            } else if request.needs_output_language_transform {
                record_output_language_transform_fallback(
                    request.warnings,
                    request.output_language,
                    request.transcript_language.as_deref(),
                    "output_language_transform_failed",
                    format!(
                        "AI formatting returned the original transcript; output language remains {}",
                        request
                            .transcript_language
                            .as_deref()
                            .unwrap_or("the transcript language")
                    ),
                );
            }

            Ok((
                enhanced,
                duration_ms,
                AiExecutionMetadata {
                    provider_id,
                    model_id,
                },
            ))
        }
        Err(error) => Err(error),
    }
}

pub(super) fn resolve_smart_formatting_outcome(
    result: Result<(String, u64, AiExecutionMetadata), crate::commands::ai::AiPolishAttemptError>,
    fallback_text: &str,
    needs_output_language_transform: bool,
    _transcript_language: Option<&str>,
    output_language: &str,
    warnings: &mut Vec<WritingWarning>,
) -> Result<SmartFormattingOutcome, WritingError> {
    match result {
        Ok((text, ai_polish_ms, ai_execution)) => Ok(SmartFormattingOutcome {
            text,
            error: None,
            duration_ms: Some(ai_polish_ms),
            execution: Some(ai_execution),
        }),
        Err(error) if needs_output_language_transform => Err(WritingError::TranslationFailed {
            target_language: output_language.to_string(),
            detail: persisted_message(&error.error).into_owned(),
        }),
        Err(error) => {
            warnings.push(WritingWarning {
                code: "ai_formatting_failed".to_string(),
                message: format!(
                    "AI formatting failed ({}); used deterministic text instead",
                    persisted_message(&error.error)
                ),
            });
            let execution = (!error.provider_id.is_empty()).then_some(AiExecutionMetadata {
                provider_id: error.provider_id,
                model_id: error.model_id,
            });

            Ok(SmartFormattingOutcome {
                text: crate::ai::polish::raw_fallback(fallback_text),
                error: Some(error.error),
                duration_ms: None,
                execution,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::effective_local_remove_fillers;

    #[test]
    fn gemini_native_cleanup_suppresses_local_filler_removal_only_for_supported_gemini_takes() {
        let default_gemini = || "gemini-transcribe-1";
        assert!(!effective_local_remove_fillers(
            "gemini",
            "gemini-transcribe-1",
            default_gemini,
            true,
            true
        ));
        assert!(!effective_local_remove_fillers(
            "gemini",
            "gemini",
            default_gemini,
            true,
            true
        ));
        assert!(effective_local_remove_fillers(
            "gemini",
            "gemini",
            || "gemini-2.5-flash",
            true,
            true
        ));
        assert!(effective_local_remove_fillers(
            "gemini",
            "gemini-transcribe-1",
            default_gemini,
            true,
            false
        ));
        assert!(!effective_local_remove_fillers(
            "gemini",
            "gemini-transcribe-1",
            default_gemini,
            false,
            false
        ));
        assert!(effective_local_remove_fillers(
            "openai",
            "gpt-transcribe",
            default_gemini,
            true,
            true
        ));
    }
}
