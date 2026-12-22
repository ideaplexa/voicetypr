use std::time::Instant;

use tauri::AppHandle;

use crate::ai::language_intent::TranslationIntent;
use crate::ai::prompts::EnhancementPreset;
use crate::recording::take::TakeId;
use crate::transcription::{TranscriptionResult, TranscriptionTask};
use crate::writing::{
    apply_final_restoration_guard, apply_library_rules, apply_spoken_punctuation,
    sanitize_transcript, sanitize_writing_settings, should_run_format_stage,
    AppliedWritingOperation, WritingError, WritingOperationKind, WritingProfile, WritingResult,
    WritingStageTimings,
};

use super::config::{
    app_and_config, apply_pipeline_overrides, capture_active_app_context,
    effective_transcript_language, read_pipeline_config_inputs, resolve_output_language,
    WritingPipelineOverrides,
};
use super::polish::{
    record_output_language_transform_fallback, resolve_smart_formatting_outcome, run_format_stage,
    run_smart_formatting, SmartFormattingRequest,
};
use super::telemetry::{
    classify_ai_formatting_outcome, log_ai_formatting_decision, AiFormattingOutcome,
};

pub async fn process_transcription(
    app: AppHandle,
    transcription: TranscriptionResult,
) -> Result<WritingResult, WritingError> {
    process_transcription_with_options(app, transcription, 0, None, false, false, None).await
}

pub async fn process_transcription_with_overrides(
    app: AppHandle,
    transcription: TranscriptionResult,
    overrides: WritingPipelineOverrides,
) -> Result<WritingResult, WritingError> {
    process_transcription_with_options(app, transcription, 0, None, false, false, Some(&overrides))
        .await
}

pub async fn process_transcription_at(
    app: AppHandle,
    transcription: TranscriptionResult,
    generation: u64,
    desktop_dictation: bool,
) -> Result<WritingResult, WritingError> {
    let take = (generation != 0).then(|| TakeId::new(generation));
    process_transcription_with_options(
        app,
        transcription,
        generation,
        take,
        false,
        desktop_dictation,
        None,
    )
    .await
}

/// A file job. Only a kept retry is a take; any other upload never reads a
/// take's pinned app.
pub(crate) async fn process_upload_transcription_at(
    app: AppHandle,
    transcription: TranscriptionResult,
    generation: u64,
    take: Option<TakeId>,
    overrides: Option<&WritingPipelineOverrides>,
) -> Result<WritingResult, WritingError> {
    process_transcription_with_options(
        app,
        transcription,
        generation,
        take,
        false,
        false,
        overrides,
    )
    .await
}

pub(crate) async fn process_diarized_transcription_at(
    app: AppHandle,
    transcription: TranscriptionResult,
    generation: u64,
    take: Option<TakeId>,
    overrides: Option<&WritingPipelineOverrides>,
) -> Result<WritingResult, WritingError> {
    process_transcription_with_options(app, transcription, generation, take, true, false, overrides)
        .await
}

pub(super) fn desktop_local_route(
    desktop_dictation: bool,
    take: Option<TakeId>,
    source: crate::transcription::TranscriptionSource,
    generation: u64,
) -> bool {
    desktop_dictation
        && take.is_some()
        && source == crate::transcription::TranscriptionSource::DesktopRecording
        && !crate::recording::headless::is(generation)
}

async fn process_transcription_with_options(
    app: AppHandle,
    transcription: TranscriptionResult,
    generation: u64,
    take: Option<TakeId>,
    preserve_speakers: bool,
    desktop_dictation: bool,
    overrides: Option<&WritingPipelineOverrides>,
) -> Result<WritingResult, WritingError> {
    let settings = match overrides.and_then(|overrides| overrides.settings.clone()) {
        Some(settings) => sanitize_writing_settings(settings),
        None => crate::writing::vocabulary_scope::load(&app, take.map(|t| t.generation()))
            .map_err(WritingError::Config)?,
    };
    let mut inputs = read_pipeline_config_inputs(&app).map_err(WritingError::Config)?;
    apply_pipeline_overrides(&mut inputs, overrides);
    let desktop_local_route =
        desktop_local_route(desktop_dictation, take, transcription.source, generation);
    inputs.ai_state.local_light_ready = inputs.ai_state.local_light_ready && desktop_local_route;
    let ai_enabled = inputs.ai_state.stored_ai_enabled;
    let task_translates = transcription.task == TranscriptionTask::TranslateToEnglish;
    let (mut active_app, pipeline_config) =
        app_and_config(take, capture_active_app_context, &settings, inputs);
    // Stamp resolved physical category for transparency (history badge).
    if let Some(hint) = &mut active_app {
        hint.category = pipeline_config.physical_category_hint;
        hint.polish_destination = pipeline_config.polish_destination;
    }
    let transcript_language = effective_transcript_language(&transcription);
    let output_profile = WritingProfile {
        mode: pipeline_config.preset,
        final_text_language: pipeline_config.final_text_language.clone(),
    };
    let mut output_language = resolve_output_language(&output_profile, &transcription);
    let mut applied_operations = Vec::new();
    let mut warnings = Vec::new();
    let deterministic_start = Instant::now();
    let cleaned_text = sanitize_transcript(
        &transcription.raw_text,
        transcription.whisper_style_hint_sent,
    );
    if cleaned_text.as_ref() != transcription.raw_text {
        applied_operations.push(AppliedWritingOperation {
            kind: WritingOperationKind::TranscriptCleanup,
            detail: "Applied transcript cleanup".to_string(),
        });
    }
    let spoken_punctuation_text = settings
        .spoken_punctuation
        .then(|| apply_spoken_punctuation(cleaned_text.as_ref(), transcript_language.as_deref()))
        .flatten();
    if spoken_punctuation_text.is_some() {
        applied_operations.push(AppliedWritingOperation {
            kind: WritingOperationKind::VoiceCommand,
            detail: "Applied spoken punctuation".to_string(),
        });
    }
    let library_result = apply_library_rules(
        spoken_punctuation_text
            .as_deref()
            .unwrap_or(cleaned_text.as_ref()),
        &settings,
        transcript_language.as_deref(),
        &mut applied_operations,
    );
    let deterministic_ms = deterministic_start
        .elapsed()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64;
    log::info!(
        "transcription_stage_timing stage=deterministic duration_ms={}",
        deterministic_ms
    );

    // When the transcript language is known, a transform is needed iff it differs
    // from the configured output language. When it is unknown (engine omitted it,
    // remote STT, pre-detection models) we cannot confirm the transcript already
    // matches the target, so honor "fail truthfully": treat a transform as needed
    // when the user configured an explicit output language (triggering the
    // OutputLanguageRequiresAi guard or an AI run). In "same as transcript" mode
    // the user has not requested a language change, so an unknown source language
    // is left untouched (pass-through) rather than forcing a spurious error.
    let translation_intent = TranslationIntent::resolve(
        transcript_language.as_deref(),
        Some(&pipeline_config.final_text_language),
    );
    let needs_output_language_transform = translation_intent.target().is_some();
    if preserve_speakers && needs_output_language_transform {
        record_output_language_transform_fallback(
            &mut warnings,
            &mut output_language,
            transcript_language.as_deref(),
            "diarized_translation_skipped",
            "Speaker labels preserved; output language was not transformed".to_string(),
        );
    }
    let needs_output_language_transform = needs_output_language_transform && !preserve_speakers;

    let local_polish = !preserve_speakers
        && !library_result.literal_locked
        && crate::local_polish::labs::local_selected(crate::local_polish::labs::Selection {
            flag: crate::local_polish::labs::flag_on(&app),
            desktop: desktop_local_route,
            byok: pipeline_config.ai_effective,
            installed: pipeline_config.local_light_ready,
            preset: pipeline_config.preset,
            translate: task_translates || needs_output_language_transform,
            keep_words: crate::ai::keep_words::read(&app),
        });
    let can_run_ai_formatting = !preserve_speakers
        && (pipeline_config.ai_effective || local_polish)
        && pipeline_config.preset != EnhancementPreset::PersonalDictation;

    if needs_output_language_transform && !can_run_ai_formatting && !library_result.literal_locked {
        log_ai_formatting_decision(
            ai_enabled,
            pipeline_config.preset,
            false,
            classify_ai_formatting_outcome(
                ai_enabled,
                pipeline_config.preset,
                library_result.literal_locked,
                false,
                needs_output_language_transform,
                false,
            ),
        );
        return Err(WritingError::OutputLanguageRequiresAi);
    }

    if pipeline_config.preset.requires_ai_formatting()
        && !preserve_speakers
        && !pipeline_config.ai_effective
        && !local_polish
        && !library_result.literal_locked
    {
        log_ai_formatting_decision(
            ai_enabled,
            pipeline_config.preset,
            false,
            classify_ai_formatting_outcome(
                ai_enabled,
                pipeline_config.preset,
                library_result.literal_locked,
                false,
                needs_output_language_transform,
                false,
            ),
        );
        return Err(WritingError::Config(
            "This app rule requires Polish. Turn Polish on or choose Polish Off for this app."
                .into(),
        ));
    }

    let should_run_ai = can_run_ai_formatting && !library_result.literal_locked;
    let own = crate::writing::indic::own_provider(
        should_run_ai,
        pipeline_config.builtin_polish,
        local_polish,
        needs_output_language_transform,
    );
    let mut ai_error = None;
    let mut ai_polish_failed = false;
    let mut ai_polish_ms = None;
    let mut ai_execution = None;
    // Cloud prompts keep their existing input. Save the same deterministic
    // formatting a Polish-off take would get, without changing History operations.
    let mut deterministic = None;
    let mut light_input = None;
    let final_text = if library_result.literal_locked {
        if needs_output_language_transform {
            record_output_language_transform_fallback(
                &mut warnings,
                &mut output_language,
                transcript_language.as_deref(),
                "snippet_literal_preserved",
                "Snippet preserved literally; output language was not transformed".to_string(),
            );
        }
        library_result.text.clone()
    } else if should_run_ai {
        let mut format_operations = Vec::new();
        let formatted = run_format_stage(
            &app,
            &library_result.text,
            &transcription,
            transcript_language.as_deref(),
            &settings,
            &mut format_operations,
        );
        deterministic = Some(formatted);
        if local_polish {
            applied_operations.append(&mut format_operations);
            light_input = deterministic.as_deref();
        }
        let ai_polish_started = std::time::Instant::now();
        let polish_input = light_input.unwrap_or(&library_result.text);
        let smart_formatting = run_smart_formatting(SmartFormattingRequest {
            indic: crate::writing::indic::intent(&settings, &output_language, own),
            generation,
            app: app.clone(),
            text: polish_input,
            transcript_language: transcript_language.clone(),
            output_language: &mut output_language,
            translation_target: translation_intent.target(),
            config: &pipeline_config,
            settings: &settings,
            needs_output_language_transform,
            local_polish,
            tone_app_name: active_app
                .as_ref()
                .and_then(|hint| hint.app_name.as_deref())
                .filter(|_| {
                    desktop_dictation
                        && take.is_some()
                        && !crate::recording::headless::is(generation)
                }),
            applied_operations: &mut applied_operations,
            warnings: &mut warnings,
        })
        .await;
        let attempted_ai_polish_ms = ai_polish_started.elapsed().as_millis() as u64;
        // A rejected or failed Polish delivers what the take gets with Polish
        // off: the shared format stage, not the bare engine text. Local Light
        // already ran it: its request text is that take.
        let format_fallback =
            if smart_formatting.is_err() && !needs_output_language_transform && !local_polish {
                deterministic.as_deref()
            } else {
                None
            };
        let outcome = match resolve_smart_formatting_outcome(
            smart_formatting,
            format_fallback.unwrap_or(polish_input),
            needs_output_language_transform,
            transcript_language.as_deref(),
            &output_language,
            &mut warnings,
        ) {
            Ok(outcome) => outcome,
            Err(error) => {
                log::info!(
                    "transcription_stage_timing stage=ai_polish duration_ms={} outcome=failed",
                    attempted_ai_polish_ms
                );
                log_ai_formatting_decision(
                    ai_enabled,
                    pipeline_config.preset,
                    true,
                    AiFormattingOutcome::Fallback,
                );
                return Err(error);
            }
        };
        let ai_failed = outcome.error.is_some();
        ai_polish_failed = ai_failed;
        if ai_failed && format_fallback.is_some() {
            applied_operations.append(&mut format_operations);
        }
        ai_error = outcome.error;
        ai_polish_ms = outcome.duration_ms.or(Some(attempted_ai_polish_ms));
        ai_execution = outcome.execution;
        if let Some(duration_ms) = ai_polish_ms {
            log::info!(
                "transcription_stage_timing stage=ai_polish duration_ms={} outcome={}",
                duration_ms,
                if ai_failed { "failed" } else { "succeeded" }
            );
        }
        outcome.text
    } else {
        // Polish is not rewriting this take: the shared local formatting stage
        // is the only thing between the engine text and the paste.
        debug_assert!(should_run_format_stage(
            library_result.literal_locked,
            should_run_ai
        ));
        run_format_stage(
            &app,
            &library_result.text,
            &transcription,
            transcript_language.as_deref(),
            &settings,
            &mut applied_operations,
        )
    };

    let (mut final_text, guard_operations) = apply_final_restoration_guard(
        &final_text,
        &library_result.provenance,
        library_result.literal_locked,
        needs_output_language_transform,
    );
    applied_operations.extend(guard_operations);
    let ai_applied = should_run_ai
        && !ai_polish_failed
        && final_text != light_input.unwrap_or(&library_result.text);
    if !library_result.literal_locked {
        crate::writing::indic::Delivery {
            code: &output_language,
            settings: &settings,
            recognized: (ai_applied && !needs_output_language_transform)
                .then_some(library_result.text.as_str()),
            attempted: own,
            failed: ai_polish_failed,
        }
        .apply(&mut final_text, &mut applied_operations, &mut warnings);
    }
    let ai_outcome = classify_ai_formatting_outcome(
        ai_enabled,
        pipeline_config.preset,
        library_result.literal_locked,
        ai_applied,
        needs_output_language_transform,
        ai_polish_failed,
    );
    log_ai_formatting_decision(
        ai_enabled,
        pipeline_config.preset,
        should_run_ai,
        ai_outcome,
    );

    let pre_polish_text =
        deterministic.filter(|text| ai_applied && !text.trim().is_empty() && *text != final_text);
    let usage_hits = if desktop_dictation
        && !crate::recording::headless::is(generation)
        && !ai_polish_failed
    {
        crate::writing::vocabulary_usage::hits(
            &crate::writing::vocabulary_scope::resolve(&settings, transcript_language.as_deref()),
            &final_text,
        )
    } else {
        vec![]
    };
    let polish_fallback_reason = ai_error
        .as_ref()
        .map(crate::ai::polish::fallback_reason_code)
        .map(str::to_string);
    Ok(WritingResult {
        usage_hits,
        pre_polish_text,
        raw_text: transcription.raw_text.clone(),
        polish_enabled: ai_enabled,
        ai_applied,
        final_text,
        output_language,
        mode: pipeline_config.preset,
        applied_operations,
        warnings,
        context_hint: active_app,
        stage_timings: WritingStageTimings {
            deterministic_ms,
            ai_polish_ms,
            insertion_ms: None,
        },
        ai_execution,
        ai_error,
        polish_fallback_reason,
    })
}
