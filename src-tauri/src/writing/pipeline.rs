use std::time::Instant;

use active_win_pos_rs::get_active_window;
use tauri::{AppHandle, Manager};
use tauri_plugin_store::StoreExt;

use crate::ai::error::{persisted_message, AiProviderError};
use crate::ai::language_intent::{present_language, TranslationIntent};
use crate::ai::prompts::EnhancementPreset;
use crate::commands::settings::{
    normalize_final_text_language, normalize_transcription_task,
    FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
};
use crate::recording::take::TakeId;
use crate::transcription::{TranscriptionResult, TranscriptionTask};
use crate::whisper::languages::is_language_supported;

use super::{
    apply_final_restoration_guard, apply_library_rules, apply_spoken_punctuation, category_label,
    category_prompt_hint, classify, compile_context_for_target, format_for_transcription,
    load_writing_settings, protected_terms, sanitize_transcript, sanitize_writing_settings,
    should_run_format_stage, AiExecutionMetadata, AppCategory, AppFormattingRule,
    AppliedWritingOperation, ContextHint, FormatStageSettings, ProviderContextTarget, WritingError,
    WritingOperationKind, WritingProfile, WritingResult, WritingSettings, WritingStageTimings,
    WritingWarning,
};

fn enabled_app_rules(settings: &WritingSettings) -> impl Iterator<Item = &AppFormattingRule> {
    settings
        .app_formatting_rules
        .iter()
        .filter(|rule| rule.enabled && !rule.app_name.trim().is_empty())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PipelineAiState {
    pub stored_ai_enabled: bool,
    pub has_model_and_key: bool,
    /// Legacy input. It cannot authorize Polish.
    pub builtin_polish: bool,
    /// Standalone Local Light availability for same-language Clean Dictation.
    /// It never authorizes a configured provider, another rewrite preset, or a
    /// language transform.
    pub local_light_ready: bool,
}

impl PipelineAiState {
    #[cfg(test)]
    fn from_validated_ai_enabled(ai_enabled: bool) -> Self {
        Self {
            stored_ai_enabled: ai_enabled,
            has_model_and_key: true,
            builtin_polish: false,
            local_light_ready: false,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct WritingPipelineOverrides {
    pub settings: Option<WritingSettings>,
    pub force_ai_off: bool,
}

fn apply_pipeline_overrides(
    inputs: &mut PipelineConfigInputs,
    overrides: Option<&WritingPipelineOverrides>,
) {
    if overrides.is_some_and(|overrides| overrides.force_ai_off) {
        inputs.ai_state.stored_ai_enabled = false;
        inputs.ai_state.has_model_and_key = false;
        inputs.ai_state.builtin_polish = false;
        inputs.ai_state.local_light_ready = false;
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveConfig {
    pub preset: EnhancementPreset,
    pub final_text_language: String,
    pub ai_effective: bool,
    /// Always false while hosted Polish is unavailable.
    pub builtin_polish: bool,
    /// Local Light can satisfy this config's Clean Dictation take without a
    /// provider. It is never evidence that cloud or CLI Polish can run.
    pub local_light_ready: bool,
    pub category_hint: Option<AppCategory>,
    pub polish_destination: Option<super::PolishDestination>,
    pub(crate) physical_category_hint: Option<AppCategory>,
    pub(crate) site_pending: bool,
}

impl EffectiveConfig {
    pub(crate) fn prompt_guidance(&self) -> Option<String> {
        let category = match (self.category_hint?, self.polish_destination) {
            (AppCategory::Terminal, Some(super::PolishDestination::AgentPrompt)) => {
                AppCategory::AiApps
            }
            (category, _) => category,
        };
        let hint = category_prompt_hint(category)?;
        Some(format!(
            "You are dictating into a {} context. {hint}",
            category_label(category)
        ))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AiFormattingOutcome {
    Disabled,
    ModeSkipped,
    LiteralPreserved,
    Applied,
    Unchanged,
    Fallback,
}

impl AiFormattingOutcome {
    fn as_log_value(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::ModeSkipped => "mode_skipped",
            Self::LiteralPreserved => "literal_preserved",
            Self::Applied => "applied",
            Self::Unchanged => "unchanged",
            Self::Fallback => "fallback",
        }
    }
}

fn preset_log_value(preset: EnhancementPreset) -> &'static str {
    match preset {
        EnhancementPreset::PersonalDictation => "personal_dictation",
        EnhancementPreset::CleanDictation => "clean_dictation",
        EnhancementPreset::Writing => "writing",
        EnhancementPreset::Notes => "notes",
        EnhancementPreset::Message => "message",
        EnhancementPreset::Code => "code",
    }
}

fn classify_ai_formatting_outcome(
    ai_enabled: bool,
    preset: EnhancementPreset,
    literal_locked: bool,
    ai_applied: bool,
    needs_output_language_transform: bool,
    ai_failed: bool,
) -> AiFormattingOutcome {
    if !ai_enabled {
        AiFormattingOutcome::Disabled
    } else if preset == EnhancementPreset::PersonalDictation {
        AiFormattingOutcome::ModeSkipped
    } else if literal_locked {
        AiFormattingOutcome::LiteralPreserved
    } else if ai_failed || (needs_output_language_transform && !ai_applied) {
        AiFormattingOutcome::Fallback
    } else if ai_applied {
        AiFormattingOutcome::Applied
    } else {
        AiFormattingOutcome::Unchanged
    }
}

fn log_ai_formatting_decision(
    ai_enabled: bool,
    preset: EnhancementPreset,
    attempted: bool,
    outcome: AiFormattingOutcome,
) {
    log::info!(
        "AI_FORMATTING_DECISION | enabled={}, mode={}, attempted={}, outcome={}",
        ai_enabled,
        preset_log_value(preset),
        attempted,
        outcome.as_log_value()
    );
}

pub(super) struct PipelineConfigInputs {
    pub(super) global_preset: EnhancementPreset,
    pub(super) final_text_language: String,
    pub(super) ai_state: PipelineAiState,
}

pub(crate) fn matching_app_formatting_rule<'a>(
    settings: &'a WritingSettings,
    active_app: Option<&ContextHint>,
) -> Option<&'a AppFormattingRule> {
    let app_name = active_app?.app_name.as_deref()?.trim();
    if app_name.is_empty() {
        return None;
    }

    let normalized_app_name = app_name.to_ascii_lowercase();
    enabled_app_rules(settings).find(|rule| {
        let rule_app_name = rule.app_name.trim().to_ascii_lowercase();
        normalized_app_name.contains(&rule_app_name)
    })
}

fn matching_app_formatting_preset(
    settings: &WritingSettings,
    active_app: Option<&ContextHint>,
) -> Option<EnhancementPreset> {
    matching_app_formatting_rule(settings, active_app).map(|rule| rule.preset)
}

pub(crate) fn has_matching_app_formatting_rule(
    settings: &WritingSettings,
    active_app: Option<&ContextHint>,
) -> bool {
    matching_app_formatting_preset(settings, active_app).is_some()
}

pub fn resolve_pipeline_config(
    settings: &WritingSettings,
    global_preset: EnhancementPreset,
    final_text_language: impl Into<String>,
    active_app: Option<&ContextHint>,
    ai_state: PipelineAiState,
) -> EffectiveConfig {
    resolve_pipeline_config_with_destination(
        settings,
        global_preset,
        final_text_language,
        active_app,
        super::browser_site::BrowserDestinationState::default(),
        ai_state,
    )
}

fn resolve_pipeline_config_with_destination(
    settings: &WritingSettings,
    global_preset: EnhancementPreset,
    final_text_language: impl Into<String>,
    active_app: Option<&ContextHint>,
    browser: super::browser_site::BrowserDestinationState,
    ai_state: PipelineAiState,
) -> EffectiveConfig {
    let ai_effective = ai_state.stored_ai_enabled && ai_state.has_model_and_key;
    let final_text_language = final_text_language.into();
    let local_light_ready =
        ai_state.local_light_ready && final_text_language == FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT;
    let preset_available = |preset: EnhancementPreset| {
        ai_effective
            || !preset.requires_ai_formatting()
            || (local_light_ready && preset == EnhancementPreset::CleanDictation)
    };
    let matched_rule = matching_app_formatting_preset(settings, active_app);
    // Explicit per-app rule wins: suppress the auto category nudge based on
    // the raw rule match, not the AI-filtered preset, so a matching rule still
    // wins (and suppresses the nudge) even when AI is unavailable.
    let has_matching_rule = matched_rule.is_some();
    let physical_category_hint = if has_matching_rule {
        None
    } else {
        active_app.map(classify)
    };
    let category_hint =
        super::browser_site::resolve_polish_category(has_matching_rule, active_app, browser);
    let site_pending = !has_matching_rule && browser.site_pending;
    let app_preset = matched_rule.filter(|preset| preset_available(*preset));
    let mut preset = app_preset.unwrap_or(global_preset);

    if preset.requires_ai_formatting() && !preset_available(preset) {
        preset = EnhancementPreset::PersonalDictation;
    }

    let final_text_language = if preset == EnhancementPreset::PersonalDictation {
        FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT.to_string()
    } else {
        final_text_language
    };
    EffectiveConfig {
        preset,
        final_text_language,
        ai_effective,
        builtin_polish: false,
        local_light_ready: local_light_ready && preset == EnhancementPreset::CleanDictation,
        category_hint,
        polish_destination: active_app
            .filter(|_| category_hint == Some(AppCategory::Terminal))
            .and_then(|hint| hint.polish_destination),
        physical_category_hint,
        site_pending,
    }
}

/// Whether the user's AI switch is enabled.
pub(crate) fn polish_enabled(app: &AppHandle) -> Result<bool, String> {
    let state = read_pipeline_config_inputs(app)?.ai_state;
    Ok(state.stored_ai_enabled)
}

fn read_pipeline_config_inputs(app: &AppHandle) -> Result<PipelineConfigInputs, String> {
    let store = app.store("settings").map_err(|e| e.to_string())?;
    let ai_enabled = store
        .get("ai_enabled")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let has_model_and_key = crate::commands::ai::has_ai_model_and_key(app)?;
    let builtin_polish = crate::ai::builtin::active(app, has_model_and_key);
    let local_light_ready = crate::local_polish::light::standalone_ready(app, has_model_and_key);
    let stored_options = store.get("enhancement_options");
    let options = crate::ai::prompts::enhancement_options_for_availability(
        stored_options.as_ref(),
        ai_enabled || builtin_polish,
        local_light_ready,
    )?;
    let global_preset = options.preset;
    let legacy_translate_to_english = store
        .get("translate_to_english")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let stored_transcription_task = store
        .get("transcription_task")
        .and_then(|v| v.as_str().map(|s| s.to_string()));
    let transcription_task = normalize_transcription_task(
        stored_transcription_task.as_deref(),
        legacy_translate_to_english,
    );
    let stored_final_text_language = store
        .get("final_text_language")
        .and_then(|v| v.as_str().map(|s| s.to_string()));
    let final_text_language =
        normalize_final_text_language(stored_final_text_language.as_deref(), &transcription_task);
    let ai_state = PipelineAiState {
        stored_ai_enabled: ai_enabled,
        has_model_and_key,
        builtin_polish,
        local_light_ready,
    };

    Ok(PipelineConfigInputs {
        global_preset,
        final_text_language,
        ai_state,
    })
}

/// Which app a take is for: the app pinned on its queue record at start, read
/// without consuming it. A take whose pin never landed (the lookup was busy or
/// failed, or Secure Input was on) is for the app in front, where its text
/// lands, except while focus is away at an older take's field (a return,
/// MOI-1486): the app in front is then that take's, so this one has none.
/// Its stop decision, Polishing state, writing style, Polish and Enter
/// all ask here, so they cannot disagree; Enter passes no app in front, so it
/// only ever submits in the app the take started in.
pub(crate) fn take_app(
    take: TakeId,
    in_front: impl FnOnce() -> Option<ContextHint>,
) -> Option<ContextHint> {
    // A headless take (`dictate take`) is for no app and never reads the front one.
    if crate::recording::headless::is(take.generation()) {
        return None;
    }
    crate::recording::queue::hint(take.generation())
        .or_else(|| crate::insertion::return_to_field::unless_returning(in_front).flatten())
}

/// The app a job belongs to: a take's [`take_app`]. A file, CLI or History job
/// has none and never asks what is in front.
fn job_app(
    take: Option<TakeId>,
    in_front: impl FnOnce() -> Option<ContextHint>,
) -> Option<ContextHint> {
    take.and_then(|take| take_app(take, in_front))
}

fn browser_destination_for_job(
    take: Option<TakeId>,
) -> super::browser_site::BrowserDestinationState {
    match take {
        Some(take) if !crate::recording::headless::is(take.generation()) => {
            crate::recording::queue::browser_destination_state(take.generation())
        }
        _ => super::browser_site::BrowserDestinationState::default(),
    }
}

/// A job's app and the writing config it shapes.
pub(super) fn app_and_config(
    take: Option<TakeId>,
    in_front: impl FnOnce() -> Option<ContextHint>,
    settings: &WritingSettings,
    inputs: PipelineConfigInputs,
) -> (Option<ContextHint>, EffectiveConfig) {
    let app = job_app(take, in_front);
    let browser = browser_destination_for_job(take);
    let config = resolve_pipeline_config_with_destination(
        settings,
        inputs.global_preset,
        inputs.final_text_language,
        app.as_ref(),
        browser,
        inputs.ai_state,
    );
    (app, config)
}

pub(super) fn config_for_job(
    take: Option<TakeId>,
    in_front: impl FnOnce() -> Option<ContextHint>,
    settings: &WritingSettings,
    inputs: PipelineConfigInputs,
) -> EffectiveConfig {
    app_and_config(take, in_front, settings, inputs).1
}

/// The writing config for a take (shaped by its start app) or a file job (no app).
pub fn job_pipeline_config(
    app: &AppHandle,
    take: Option<TakeId>,
) -> Result<EffectiveConfig, String> {
    let settings = load_writing_settings(app)?;
    let inputs = read_pipeline_config_inputs(app)?;
    Ok(config_for_job(
        take,
        capture_active_app_context,
        &settings,
        inputs,
    ))
}

pub(crate) fn job_pipeline_config_with_overrides(
    app: &AppHandle,
    take: Option<TakeId>,
    overrides: &WritingPipelineOverrides,
) -> Result<EffectiveConfig, String> {
    let settings = match overrides.settings.clone() {
        Some(settings) => sanitize_writing_settings(settings),
        None => load_writing_settings(app)?,
    };
    let mut inputs = read_pipeline_config_inputs(app)?;
    apply_pipeline_overrides(&mut inputs, Some(overrides));
    Ok(config_for_job(
        take,
        capture_active_app_context,
        &settings,
        inputs,
    ))
}

impl EffectiveConfig {
    /// Personal Dictation keeps the speaker's words, so it never asks the engine to translate.
    pub fn personal_dictation(&self) -> bool {
        self.preset == EnhancementPreset::PersonalDictation
    }

    /// Whether Polish will run, which the pill shows as "enhancing".
    pub fn polishes(&self) -> bool {
        self.preset.requires_ai_formatting() && (self.ai_effective || self.local_light_ready)
    }
}

/// Supported base code, optionally followed by an ISO region (two letters or three digits).
pub(super) fn supported_language_base(value: &str) -> Option<String> {
    let lowercase = value.trim().to_ascii_lowercase();
    let mut parts = lowercase.split(['-', '_']);
    let base = parts.next()?;
    if !is_language_supported(base) {
        return None;
    }
    if let Some(region) = parts.next() {
        let valid_region = (region.len() == 2
            && region.bytes().all(|byte| byte.is_ascii_alphabetic()))
            || (region.len() == 3 && region.bytes().all(|byte| byte.is_ascii_digit()));
        if !valid_region || parts.next().is_some() {
            return None;
        }
    }
    Some(base.to_string())
}

pub(crate) fn normalize_language_scope(value: Option<&str>) -> Option<String> {
    value.and_then(|value| {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return None;
        }
        // Preserve legacy invalid scopes instead of reinterpreting them.
        Some(supported_language_base(trimmed).unwrap_or_else(|| value.to_string()))
    })
}

fn resolve_output_language(
    profile: &WritingProfile,
    transcription: &TranscriptionResult,
) -> String {
    present_language(Some(&profile.final_text_language))
        .map(str::to_string)
        .or_else(|| effective_transcript_language(transcription))
        .unwrap_or_else(|| FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT.to_string())
}

pub(crate) fn effective_transcript_language(transcription: &TranscriptionResult) -> Option<String> {
    present_language(transcription.transcript_language.as_deref())
        .map(str::to_string)
        .or_else(|| {
            transcription
                .task
                .fallback_transcript_language(present_language(
                    transcription.spoken_language.as_deref(),
                ))
        })
}

pub(crate) fn language_scope_matches(
    scope: Option<&str>,
    transcript_language: Option<&str>,
) -> bool {
    match scope {
        Some(scope) => supported_language_base(scope).is_some_and(|base| {
            transcript_language
                .and_then(supported_language_base)
                .as_deref()
                == Some(base.as_str())
        }),
        None => true,
    }
}

/// Capture the destination app for every desktop transcription. App identity is
/// local history metadata and may drive explicit App Rules; AI availability only
/// controls whether the derived coarse category is added to a Polish prompt.
pub fn capture_active_app_context() -> Option<ContextHint> {
    capture_app_with_pid().map(|(_, mut hint)| {
        hint.window_title = None;
        hint
    })
}

pub(crate) fn capture_app_with_pid() -> Option<(u64, ContextHint)> {
    if keytrigger::backend::secure_input_enabled() {
        return None;
    }
    let window = get_active_window().ok()?;
    if window.app_name.trim().is_empty() || keytrigger::backend::secure_input_enabled() {
        return None;
    }

    Some((
        window.process_id,
        ContextHint {
            app_name: Some(window.app_name),
            window_title: if window.title.trim().is_empty() {
                None
            } else {
                Some(window.title)
            },
            process_path: Some(window.process_path.to_string_lossy().to_string()),
            ..Default::default()
        },
    ))
}
fn record_output_language_transform_fallback(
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

struct SmartFormattingRequest<'a> {
    indic: Option<transcript_text::scripts::IndicPolishIntent>,
    generation: u64,
    app: AppHandle,
    text: &'a str,
    transcript_language: Option<String>,
    output_language: &'a mut String,
    translation_target: Option<&'a str>,
    config: &'a EffectiveConfig,
    settings: &'a WritingSettings,
    needs_output_language_transform: bool,
    local_polish: bool,
    tone_app_name: Option<&'a str>,
    applied_operations: &'a mut Vec<AppliedWritingOperation>,
    warnings: &'a mut Vec<WritingWarning>,
}

#[derive(Debug)]
struct SmartFormattingOutcome {
    text: String,
    error: Option<AiProviderError>,
    duration_ms: Option<u64>,
    execution: Option<AiExecutionMetadata>,
}

async fn run_smart_formatting(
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

/// The shared local formatting stage, as it runs when Polish is off.
fn run_format_stage(
    app: &AppHandle,
    text: &str,
    transcription: &TranscriptionResult,
    language: Option<&str>,
    settings: &WritingSettings,
    applied_operations: &mut Vec<AppliedWritingOperation>,
) -> String {
    let format_started = Instant::now();
    let formatted = format_for_transcription(
        text,
        transcription,
        language,
        FormatStageSettings {
            paragraphs: crate::commands::settings::read_transcript_paragraphs(app),
            remove_fillers: crate::commands::settings::read_transcript_remove_fillers(app),
            editing_commands: settings.editing_commands,
            spoken_punctuation: settings.spoken_punctuation,
        },
        &protected_terms(settings, language),
    );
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
    let app_category_hint = request.config.prompt_guidance();
    let result = crate::commands::ai::polish_text_typed(
        &request.app,
        request.text,
        &options,
        request.translation_target,
        request.transcript_language.as_deref(),
        ai_context.as_deref(),
        app_category_hint.as_deref(),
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

fn resolve_smart_formatting_outcome(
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

fn desktop_local_route(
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
        None => super::vocabulary_scope::load(&app, take.map(|t| t.generation()))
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
    let own = super::indic::own_provider(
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
            indic: super::indic::intent(&settings, &output_language, own),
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
        super::indic::Delivery {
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
    let usage_hits =
        if desktop_dictation && !crate::recording::headless::is(generation) && !ai_polish_failed {
            super::vocabulary_usage::hits(
                &super::vocabulary_scope::resolve(&settings, transcript_language.as_deref()),
                &final_text,
            )
        } else {
            vec![]
        };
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
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::prompts::EnhancementPreset;
    use crate::transcription::{TranscriptionJob, TranscriptionSource, TranscriptionTask};

    #[test]
    fn translation_fixtures_reach_the_production_prompt_without_invented_language() {
        for case in crate::ai::translation_fixtures::fixtures() {
            let mut transcription = make_result(
                case.input,
                case.language,
                case.language,
                TranscriptionTask::Transcribe,
            );
            transcription.engine = case.engine.into();
            let profile = WritingProfile {
                mode: EnhancementPreset::CleanDictation,
                final_text_language: case
                    .target
                    .unwrap_or(FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT)
                    .into(),
            };
            let source = effective_transcript_language(&transcription);
            let intent =
                TranslationIntent::resolve(source.as_deref(), Some(&profile.final_text_language));
            assert_eq!(
                intent, case.expected,
                "{} {} {}",
                case.id, case.engine, case.flags
            );
            let output_language = resolve_output_language(&profile, &transcription);
            if source.is_none() && present_language(case.target).is_none() {
                assert_eq!(
                    output_language, FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
                    "{}",
                    case.id
                );
            }
            let prompt = crate::ai::polish::assemble_prompt(
                &crate::ai::EnhancementOptions {
                    preset: profile.mode,
                },
                intent.target(),
                source.as_deref(),
                None,
                None,
                false,
            );
            assert_eq!(
                prompt.contains("translate it into"),
                intent.target().is_some(),
                "{}",
                case.id
            );
            if source.is_none() && intent == TranslationIntent::Preserve {
                assert!(!prompt.contains("English"), "{}", case.id);
            }
        }
        for language in ["", " \t "] {
            let transcription = make_result(
                "Bonjour.",
                Some("fr-CA"),
                Some(language),
                TranscriptionTask::Transcribe,
            );
            assert_eq!(
                effective_transcript_language(&transcription).as_deref(),
                Some("fr-CA")
            );
            let mut output_language = "fr".to_string();
            record_output_language_transform_fallback(
                &mut Vec::new(),
                &mut output_language,
                Some(language),
                "fixture",
                "fixture".into(),
            );
            assert_eq!(output_language, FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT);
        }
    }

    #[test]
    fn dictionary_scopes_match_regional_transcripts_by_base() {
        for language in ["de", "de-AT", "de-CH", "de_DE", " DE-at "] {
            assert_eq!(
                normalize_language_scope(Some(language)).as_deref(),
                Some("de")
            );
            assert!(language_scope_matches(Some("de"), Some(language)));
            assert!(language_scope_matches(Some("de-AT"), Some(language)));
            assert!(!language_scope_matches(Some("en"), Some(language)));
        }
        assert!(language_scope_matches(Some("en"), Some("en-GB")));
        assert!(language_scope_matches(Some("es"), Some("es-419")));
        assert!(language_scope_matches(None, None));
        assert!(!language_scope_matches(Some("de"), None));
        assert!(!language_scope_matches(Some("invalid"), Some("invalid")));
        for value in [
            "d",
            "auto",
            "de-",
            "de-AT-extra",
            "de_AT_extra",
            "de-A",
            "de-1234",
            "de-äö",
            "en-1A",
            "zz-US",
            "zh-Hant",
        ] {
            assert!(supported_language_base(value).is_none(), "{value}");
        }
    }

    fn make_result(
        raw_text: &str,
        spoken_language: Option<&str>,
        transcript_language: Option<&str>,
        task: TranscriptionTask,
    ) -> TranscriptionResult {
        let job = TranscriptionJob {
            source: TranscriptionSource::DesktopRecording,
            engine: "whisper".to_string(),
            model: "base".to_string(),
            spoken_language: spoken_language.map(str::to_string),
            task,
        };
        TranscriptionResult::new(&job, raw_text.to_string())
            .with_transcript_language(transcript_language.map(str::to_string))
    }
    fn attempt_error(error: AiProviderError) -> crate::commands::ai::AiPolishAttemptError {
        crate::commands::ai::AiPolishAttemptError {
            error,
            provider_id: "openai".to_string(),
            model_id: "gpt-6-luna".to_string(),
        }
    }

    // AppHandle here uses the native Wry runtime, so a MockRuntime handle cannot
    // call process_transcription. Exercise its real deterministic stages in order.
    fn deterministic_output(transcription: &TranscriptionResult) -> String {
        let settings = WritingSettings::default();
        let cleaned = sanitize_transcript(
            &transcription.raw_text,
            transcription.whisper_style_hint_sent,
        );
        let library = apply_library_rules(
            &cleaned,
            &settings,
            transcription.transcript_language.as_deref(),
            &mut Vec::new(),
        );
        let formatted = format_for_transcription(
            &library.text,
            transcription,
            transcription.transcript_language.as_deref(),
            FormatStageSettings {
                paragraphs: true,
                remove_fillers: true,
                ..FormatStageSettings::default()
            },
            &protected_terms(&settings, transcription.transcript_language.as_deref()),
        );
        let text = formatted.unwrap_or(library.text);
        apply_final_restoration_guard(&text, &library.provenance, library.literal_locked, false).0
    }

    fn english_result(text: &str) -> TranscriptionResult {
        make_result(text, Some("en"), Some("en"), TranscriptionTask::Transcribe)
    }

    fn settings_store(
        dir: &std::path::Path,
    ) -> (
        tauri::App<tauri::test::MockRuntime>,
        std::sync::Arc<tauri_plugin_store::Store<tauri::test::MockRuntime>>,
    ) {
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let store = tauri_plugin_store::StoreBuilder::new(app.handle(), dir.join("settings"))
            .build()
            .unwrap();
        (app, store)
    }

    fn format_with_fillers(text: &str, remove_fillers: bool) -> String {
        let take = english_result(text);
        format_for_transcription(
            text,
            &take,
            Some("en"),
            FormatStageSettings {
                paragraphs: true,
                remove_fillers,
                ..FormatStageSettings::default()
            },
            &[],
        )
        .unwrap_or_else(|| text.to_string())
    }

    #[test]
    fn fresh_install_removes_english_fillers() {
        let dir = tempfile::tempdir().unwrap();
        let (_app, store) = settings_store(dir.path());
        let remove_fillers = crate::commands::settings::transcript_remove_fillers(&store);
        assert!(remove_fillers);
        assert_eq!(
            format_with_fillers("um so we we need the report by friday", remove_fillers),
            "So we need the report by friday"
        );
    }

    #[test]
    fn stored_false_is_respected_after_default_flip() {
        let dir = tempfile::tempdir().unwrap();
        let (_app, store) = settings_store(dir.path());
        store.set("transcript_remove_fillers", serde_json::json!(false));
        store.save().unwrap();
        drop(store);
        let (_app, reopened) = settings_store(dir.path());
        let remove_fillers = crate::commands::settings::transcript_remove_fillers(&reopened);
        assert!(!remove_fillers);
        assert_eq!(
            format_with_fillers("um so we we need the report by friday", remove_fillers),
            "Um so we we need the report by friday"
        );
    }

    #[test]
    fn guard_reject_returns_formatted_take() {
        let library = "um so we we need the report by friday";
        let formatted = format_with_fillers(library, true);
        assert_ne!(formatted, library);
        let outcome = resolve_smart_formatting_outcome(
            Err(attempt_error(AiProviderError::OutputGuard(
                crate::ai::output_guard::OutputGuardReason::ChangedContent,
            ))),
            &formatted,
            false,
            Some("en"),
            "en",
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(outcome.text, "So we need the report by friday");
        assert!(matches!(
            outcome.error,
            Some(AiProviderError::OutputGuard(_))
        ));
    }

    #[test]
    fn beta5_residual_grammatical_in_doubles_survive_pipeline_stages() {
        for input in [
            "Come in in the morning.",
            "Log in in settings.",
            "Plug it in in the kitchen.",
        ] {
            assert_eq!(deterministic_output(&english_result(input)), input);
        }
    }

    #[test]
    fn beta5_residual_cutoffs_require_prose_restart_boundaries() {
        for (input, expected) in [
            ("Compare A- A+ grades.", "Compare A- A+ grades."),
            (
                "Keep a- /abc and b- b_ tokens.",
                "Keep a- /abc and b- b_ tokens.",
            ),
            ("I- I think th- the plan works.", "I think the plan works."),
        ] {
            assert_eq!(deterministic_output(&english_result(input)), expected);
        }
    }

    #[test]
    fn beta5_residual_filler_units_keep_unicode_quantities() {
        for input in [
            "Use a 10 um filter.",
            "Use a ½ mm shim.",
            "Use a ٢ um filter.",
            "Use mm ½ and um ٢ units.",
            "Use a 10 mm bolt.",
        ] {
            assert_eq!(deterministic_output(&english_result(input)), input);
        }
        assert_eq!(
            deterministic_output(&english_result("Um, I um need a filter.")),
            "I need a filter."
        );
    }

    #[test]
    fn beta5_residual_fenced_code_is_verbatim_between_formatted_prose() {
        let input = "before  code .\n  ```sh  \necho i\n  um  the the .  \n```\nthen  i go .";
        let expected = "Before code.\n  ```sh  \necho i\n  um  the the .  \n```\nthen I go.";
        assert_eq!(deterministic_output(&english_result(input)), expected);
        let unclosed = "before .\n````sh\necho  i\n```\necho  i";
        let expected = "Before.\n````sh\necho  i\n```\necho  i";
        assert_eq!(deterministic_output(&english_result(unclosed)), expected);
    }

    #[test]
    fn beta5_residual_hint_sentence_without_prompt_provenance_is_speech() {
        let text = format!("{} Send it now.", super::super::WHISPER_STYLE_HINT);
        for engine in [
            "parakeet", "soniox", "deepgram", "openai", "groq", "cohere", "gemini", "muse",
            "remote", "whisper",
        ] {
            let mut transcription = english_result(&text);
            transcription.engine = engine.to_string();
            assert_eq!(
                deterministic_output(&transcription),
                text,
                "engine: {engine}"
            );
        }
        let mut echoed = english_result(&text);
        echoed.whisper_style_hint_sent = true;
        assert_eq!(deterministic_output(&echoed), "Send it now.");
    }

    #[test]
    fn cli_error_content_stays_out_of_warnings_and_translation_details() {
        let cli_error = AiProviderError::AgentCli("failed: CANARY-TRANSCRIPT-123".to_string());
        let mut warnings = Vec::new();
        let outcome = resolve_smart_formatting_outcome(
            Err(attempt_error(cli_error.clone())),
            "library text",
            false,
            Some("en"),
            "en",
            &mut warnings,
        )
        .unwrap();
        assert_eq!(outcome.error, Some(cli_error.clone()));
        assert_eq!(
            warnings[0].message,
            "AI formatting failed (agent CLI error); used deterministic text instead"
        );
        assert!(!serde_json::to_string(&warnings)
            .unwrap()
            .contains("CANARY-TRANSCRIPT-123"));

        let error = resolve_smart_formatting_outcome(
            Err(attempt_error(cli_error)),
            "library text",
            true,
            Some("en"),
            "fr",
            &mut Vec::new(),
        )
        .unwrap_err();
        assert!(!error.to_string().contains("CANARY-TRANSCRIPT-123"));
        let WritingError::TranslationFailed { detail, .. } = error else {
            panic!("expected translation failure");
        };
        assert_eq!(detail, "agent CLI error");
    }

    #[test]
    fn test_resolve_smart_formatting_outcome_preserves_success() {
        let mut warnings = Vec::new();
        let output_language = "en".to_string();
        let execution = AiExecutionMetadata {
            provider_id: "provider".to_string(),
            model_id: "model".to_string(),
        };
        let outcome = resolve_smart_formatting_outcome(
            Ok(("formatted".to_string(), 123, execution.clone())),
            "library",
            false,
            None,
            &output_language,
            &mut warnings,
        )
        .unwrap();

        assert_eq!(outcome.text, "formatted");
        assert_eq!(outcome.error, None);
        assert_eq!(outcome.duration_ms, Some(123));
        assert_eq!(outcome.execution, Some(execution));
        assert!(warnings.is_empty());
    }

    #[test]
    fn test_resolve_smart_formatting_outcome_falls_back_when_translation_required() {
        let mut warnings = Vec::new();
        let output_language = "fr".to_string();
        let error = resolve_smart_formatting_outcome(
            Err(attempt_error(AiProviderError::Network)),
            "library",
            true,
            Some("en"),
            &output_language,
            &mut warnings,
        )
        .unwrap_err();

        match error {
            WritingError::TranslationFailed {
                target_language,
                detail,
            } => {
                assert_eq!(target_language, "fr");
                assert_eq!(detail, "network error");
            }
            WritingError::OutputLanguageRequiresAi | WritingError::Config(_) => {
                panic!("expected translation failure")
            }
        }
        assert_eq!(output_language, "fr");
        assert!(warnings.is_empty());
    }

    #[test]
    fn test_resolve_smart_formatting_outcome_falls_back_without_translation() {
        let mut warnings = Vec::new();
        let output_language = "en".to_string();
        let outcome = resolve_smart_formatting_outcome(
            Err(attempt_error(AiProviderError::Timeout)),
            "library text",
            false,
            None,
            &output_language,
            &mut warnings,
        )
        .unwrap();

        assert_eq!(outcome.text, "library text");
        assert_eq!(outcome.error, Some(AiProviderError::Timeout));
        assert_eq!(outcome.duration_ms, None);
        assert_eq!(
            outcome.execution,
            Some(AiExecutionMetadata {
                provider_id: "openai".to_string(),
                model_id: "gpt-6-luna".to_string(),
            })
        );
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].code, "ai_formatting_failed");
        assert!(warnings[0].message.contains("timed out"));
    }

    #[test]
    fn test_app_rule_message_overrides_global_personal_for_effective_mode() {
        let settings = WritingSettings {
            app_formatting_rules: vec![AppFormattingRule {
                delivery_mode: crate::writing::AppDeliveryMode::Text,
                app_name: "slack".to_string(),
                preset: EnhancementPreset::Message,
                enabled: true,
                press_enter: false,
            }],
            ..WritingSettings::default()
        };
        let active_app = ContextHint {
            app_name: Some("Slack Desktop".to_string()),
            ..Default::default()
        };
        let global_preset = EnhancementPreset::PersonalDictation;
        let effective = resolve_pipeline_config(
            &settings,
            global_preset,
            FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
            Some(&active_app),
            PipelineAiState::from_validated_ai_enabled(true),
        );

        assert_eq!(effective.preset, EnhancementPreset::Message);
        assert!(effective.preset.requires_ai_formatting());
    }

    #[test]
    fn legacy_builtin_flag_cannot_enable_polish_or_translation() {
        let effective = resolve_pipeline_config(
            &WritingSettings::default(),
            EnhancementPreset::CleanDictation,
            "de",
            None,
            PipelineAiState {
                stored_ai_enabled: false,
                has_model_and_key: false,
                builtin_polish: true,
                local_light_ready: false,
            },
        );
        assert!(!effective.ai_effective);
        assert!(!effective.builtin_polish);
        assert!(!effective.polishes());
        assert_eq!(effective.preset, EnhancementPreset::PersonalDictation);
        assert_eq!(
            effective.final_text_language,
            FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT
        );
    }

    #[test]
    fn own_provider_wins_over_built_in_polish() {
        let effective = resolve_pipeline_config(
            &WritingSettings::default(),
            EnhancementPreset::Writing,
            "de",
            None,
            PipelineAiState {
                stored_ai_enabled: true,
                has_model_and_key: true,
                builtin_polish: true,
                local_light_ready: false,
            },
        );
        assert!(effective.ai_effective);
        assert!(!effective.builtin_polish);
        assert_eq!(effective.final_text_language, "de");
    }

    #[test]
    fn writing_pipeline_overrides_force_every_polish_path_off() {
        let mut inputs = PipelineConfigInputs {
            global_preset: EnhancementPreset::Writing,
            final_text_language: "de".to_string(),
            ai_state: PipelineAiState {
                stored_ai_enabled: true,
                has_model_and_key: true,
                builtin_polish: true,
                local_light_ready: false,
            },
        };
        let overrides = WritingPipelineOverrides {
            settings: None,
            force_ai_off: true,
        };
        apply_pipeline_overrides(&mut inputs, Some(&overrides));
        assert!(!inputs.ai_state.stored_ai_enabled);
        assert!(!inputs.ai_state.has_model_and_key);
        assert!(!inputs.ai_state.builtin_polish);

        let effective = resolve_pipeline_config(
            &WritingSettings::default(),
            inputs.global_preset,
            inputs.final_text_language,
            None,
            inputs.ai_state,
        );
        assert!(!effective.ai_effective);
        assert!(!effective.builtin_polish);
        assert_eq!(effective.preset, EnhancementPreset::PersonalDictation);
        assert_eq!(
            effective.final_text_language,
            FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT
        );
    }

    #[test]
    fn without_built_in_polish_or_a_provider_the_engine_text_is_kept() {
        let effective = resolve_pipeline_config(
            &WritingSettings::default(),
            EnhancementPreset::CleanDictation,
            FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
            None,
            PipelineAiState {
                stored_ai_enabled: false,
                has_model_and_key: false,
                builtin_polish: false,
                local_light_ready: false,
            },
        );
        assert!(!effective.ai_effective);
        assert_eq!(effective.preset, EnhancementPreset::PersonalDictation);
    }

    #[test]
    fn local_light_preserves_only_same_language_clean_dictation() {
        let state = PipelineAiState {
            stored_ai_enabled: false,
            has_model_and_key: false,
            builtin_polish: false,
            local_light_ready: true,
        };
        let effective = resolve_pipeline_config(
            &WritingSettings::default(),
            EnhancementPreset::CleanDictation,
            FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
            None,
            state,
        );
        assert!(!effective.ai_effective);
        assert!(!effective.builtin_polish);
        assert!(effective.local_light_ready);
        assert!(effective.polishes());
        assert_eq!(effective.preset, EnhancementPreset::CleanDictation);
        assert!(crate::local_polish::labs::local_selected(
            crate::local_polish::labs::Selection {
                flag: true,
                desktop: true,
                byok: effective.ai_effective,
                installed: effective.local_light_ready,
                preset: effective.preset,
                translate: false,
                keep_words: false,
            }
        ));

        for (preset, language) in [
            (
                EnhancementPreset::Writing,
                FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
            ),
            (EnhancementPreset::CleanDictation, "de"),
        ] {
            let effective =
                resolve_pipeline_config(&WritingSettings::default(), preset, language, None, state);
            assert_eq!(effective.preset, EnhancementPreset::PersonalDictation);
            assert!(!effective.local_light_ready);
            assert!(!effective.polishes());
        }
    }

    #[test]
    fn standalone_local_light_never_dispatches_for_explicit_personal_dictation() {
        let effective = resolve_pipeline_config(
            &WritingSettings::default(),
            EnhancementPreset::PersonalDictation,
            FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
            None,
            PipelineAiState {
                stored_ai_enabled: false,
                has_model_and_key: false,
                builtin_polish: false,
                local_light_ready: true,
            },
        );
        assert_eq!(effective.preset, EnhancementPreset::PersonalDictation);
        assert!(!effective.local_light_ready);
        assert!(!effective.polishes());
        assert!(!crate::local_polish::labs::local_selected(
            crate::local_polish::labs::Selection {
                flag: true,
                desktop: true,
                byok: effective.ai_effective,
                installed: true,
                preset: effective.preset,
                translate: false,
                keep_words: false,
            }
        ));
    }

    #[test]
    #[serial_test::serial(headless_arm)]
    fn desktop_local_route_excludes_headless_dictation_takes() {
        let armed = crate::recording::headless::arm(crate::recording::headless::Spec {
            feed: crate::audio::file_feed::FileFeed::new(Vec::new()),
            engine: None,
            model: None,
            stall_ms: None,
            faults: crate::recording::headless::Faults::default(),
            persist: false,
        })
        .unwrap();
        let generation = u64::MAX - 41;
        crate::recording::headless::bind(generation);
        assert!(crate::recording::headless::is(generation));
        assert!(!desktop_local_route(
            true,
            Some(TakeId::new(generation)),
            TranscriptionSource::DesktopRecording,
            generation,
        ));
        assert!(desktop_local_route(
            true,
            Some(TakeId::new(generation + 1)),
            TranscriptionSource::DesktopRecording,
            generation + 1,
        ));
        assert!(!desktop_local_route(
            true,
            None,
            TranscriptionSource::DesktopRecording,
            generation + 1,
        ));
        assert!(!desktop_local_route(
            true,
            Some(TakeId::new(generation + 1)),
            TranscriptionSource::AudioFile,
            generation + 1,
        ));
        crate::recording::headless::finish(generation);
        drop(armed);
    }

    #[test]
    fn ai_formatting_outcome_explains_each_decision_path() {
        assert_eq!(
            classify_ai_formatting_outcome(
                false,
                EnhancementPreset::PersonalDictation,
                false,
                false,
                false,
                false,
            ),
            AiFormattingOutcome::Disabled
        );
        assert_eq!(
            classify_ai_formatting_outcome(
                true,
                EnhancementPreset::PersonalDictation,
                false,
                false,
                false,
                false,
            ),
            AiFormattingOutcome::ModeSkipped
        );
        assert_eq!(
            classify_ai_formatting_outcome(
                true,
                EnhancementPreset::CleanDictation,
                true,
                false,
                false,
                false,
            ),
            AiFormattingOutcome::LiteralPreserved
        );
        assert_eq!(
            classify_ai_formatting_outcome(
                true,
                EnhancementPreset::CleanDictation,
                false,
                true,
                false,
                false,
            ),
            AiFormattingOutcome::Applied
        );
        assert_eq!(
            classify_ai_formatting_outcome(
                true,
                EnhancementPreset::CleanDictation,
                false,
                false,
                false,
                false,
            ),
            AiFormattingOutcome::Unchanged
        );
        assert_eq!(
            classify_ai_formatting_outcome(
                true,
                EnhancementPreset::CleanDictation,
                false,
                false,
                false,
                true,
            ),
            AiFormattingOutcome::Fallback
        );
        assert_eq!(
            classify_ai_formatting_outcome(
                true,
                EnhancementPreset::CleanDictation,
                false,
                false,
                true,
                false,
            ),
            AiFormattingOutcome::Fallback
        );
    }

    #[test]
    fn test_resolve_output_language_prefers_transcript_language() {
        let profile = WritingProfile {
            mode: EnhancementPreset::CleanDictation,
            final_text_language: FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT.to_string(),
        };
        let transcription = make_result(
            "hola mundo",
            Some("es"),
            Some("es"),
            TranscriptionTask::Transcribe,
        );

        assert_eq!(resolve_output_language(&profile, &transcription), "es");
    }

    #[test]
    fn test_output_language_transform_fallback_restores_transcript_language() {
        let mut warnings = Vec::new();
        let mut output_language = "fr".to_string();

        record_output_language_transform_fallback(
            &mut warnings,
            &mut output_language,
            Some("es"),
            "output_language_transform_failed",
            "AI formatting returned original text".to_string(),
        );

        assert_eq!(output_language, "es");
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].code, "output_language_transform_failed");
    }

    #[test]
    fn test_output_language_transform_fallback_unknown_transcript_language() {
        // Providers that omit transcript language still set an explicit target,
        // so `needs_output_language_transform` is true. When the transform does
        // not happen (AI returned unchanged text, or a snippet was preserved
        // literally) the requested target must NOT be reported: the output is
        // still in the (unknown) transcript language, represented by the
        // "same as transcript" sentinel. Regression for history/CLI reporting
        // the wrong language.
        let mut warnings = Vec::new();
        let mut output_language = "fr".to_string();

        record_output_language_transform_fallback(
            &mut warnings,
            &mut output_language,
            None,
            "snippet_literal_preserved",
            "Snippet preserved literally; output language was not transformed".to_string(),
        );

        assert_eq!(output_language, FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT);
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].code, "snippet_literal_preserved");
    }

    #[test]
    fn test_resolve_output_language_falls_back_to_task_language() {
        let profile = WritingProfile {
            mode: EnhancementPreset::CleanDictation,
            final_text_language: FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT.to_string(),
        };
        let transcription = make_result(
            "hello world",
            Some("es"),
            None,
            TranscriptionTask::TranslateToEnglish,
        );

        assert_eq!(resolve_output_language(&profile, &transcription), "en");
    }

    #[test]
    fn test_app_formatting_rules_match_first_enabled_rule_and_skip_ai_when_disabled() {
        let settings = WritingSettings {
            app_formatting_rules: vec![
                AppFormattingRule {
                    delivery_mode: crate::writing::AppDeliveryMode::Text,
                    app_name: "slack".to_string(),
                    preset: EnhancementPreset::Message,
                    enabled: true,
                    press_enter: false,
                },
                AppFormattingRule {
                    delivery_mode: crate::writing::AppDeliveryMode::Text,
                    app_name: "slack".to_string(),
                    preset: EnhancementPreset::PersonalDictation,
                    enabled: true,
                    press_enter: false,
                },
            ],
            ..WritingSettings::default()
        };
        let active_app = ContextHint {
            app_name: Some("Slack Desktop".to_string()),
            ..Default::default()
        };

        assert_eq!(
            resolve_pipeline_config(
                &settings,
                EnhancementPreset::PersonalDictation,
                FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
                Some(&active_app),
                PipelineAiState::from_validated_ai_enabled(true),
            )
            .preset,
            EnhancementPreset::Message
        );
        assert_eq!(
            resolve_pipeline_config(
                &settings,
                EnhancementPreset::Message,
                FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
                Some(&active_app),
                PipelineAiState::from_validated_ai_enabled(false),
            )
            .preset,
            EnhancementPreset::PersonalDictation
        );
    }

    #[test]
    fn test_app_formatting_rules_use_case_insensitive_substring_match() {
        let settings = WritingSettings {
            app_formatting_rules: vec![AppFormattingRule {
                delivery_mode: crate::writing::AppDeliveryMode::Text,
                app_name: "cursor".to_string(),
                preset: EnhancementPreset::Code,
                enabled: true,
                press_enter: false,
            }],
            ..WritingSettings::default()
        };
        let active_app = ContextHint {
            app_name: Some("Cursor IDE".to_string()),
            ..Default::default()
        };

        assert_eq!(
            resolve_pipeline_config(
                &settings,
                EnhancementPreset::PersonalDictation,
                FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
                Some(&active_app),
                PipelineAiState::from_validated_ai_enabled(true),
            )
            .preset,
            EnhancementPreset::Code
        );
    }

    #[test]
    fn test_app_formatting_rules_skip_disabled_rules() {
        let settings = WritingSettings {
            app_formatting_rules: vec![
                AppFormattingRule {
                    delivery_mode: crate::writing::AppDeliveryMode::Text,
                    app_name: "slack".to_string(),
                    preset: EnhancementPreset::Message,
                    enabled: false,
                    press_enter: false,
                },
                AppFormattingRule {
                    delivery_mode: crate::writing::AppDeliveryMode::Text,
                    app_name: "mail".to_string(),
                    preset: EnhancementPreset::Writing,
                    enabled: true,
                    press_enter: false,
                },
            ],
            ..WritingSettings::default()
        };
        let active_app = ContextHint {
            app_name: Some("Slack Desktop".to_string()),
            ..Default::default()
        };

        assert_eq!(
            resolve_pipeline_config(
                &settings,
                EnhancementPreset::CleanDictation,
                FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
                Some(&active_app),
                PipelineAiState::from_validated_ai_enabled(true),
            )
            .preset,
            EnhancementPreset::CleanDictation
        );
    }

    #[test]
    fn test_resolve_pipeline_config_ai_disabled_is_personal_dictation() {
        let settings = WritingSettings {
            app_formatting_rules: vec![AppFormattingRule {
                delivery_mode: crate::writing::AppDeliveryMode::Text,
                app_name: "slack".to_string(),
                preset: EnhancementPreset::Message,
                enabled: true,
                press_enter: false,
            }],
            ..WritingSettings::default()
        };
        let active_app = ContextHint {
            app_name: Some("Slack Desktop".to_string()),
            ..Default::default()
        };

        assert_eq!(
            resolve_pipeline_config(
                &settings,
                EnhancementPreset::Message,
                "fr",
                Some(&active_app),
                PipelineAiState::from_validated_ai_enabled(false),
            )
            .preset,
            EnhancementPreset::PersonalDictation
        );
    }

    #[test]
    fn test_resolve_pipeline_config_app_rule_personal_dictation() {
        let settings = WritingSettings {
            app_formatting_rules: vec![AppFormattingRule {
                delivery_mode: crate::writing::AppDeliveryMode::Text,
                app_name: "notes".to_string(),
                preset: EnhancementPreset::PersonalDictation,
                enabled: true,
                press_enter: false,
            }],
            ..WritingSettings::default()
        };
        let active_app = ContextHint {
            app_name: Some("Apple Notes".to_string()),
            ..Default::default()
        };

        assert_eq!(
            resolve_pipeline_config(
                &settings,
                EnhancementPreset::Message,
                "fr",
                Some(&active_app),
                PipelineAiState::from_validated_ai_enabled(true),
            )
            .preset,
            EnhancementPreset::PersonalDictation
        );
    }

    #[test]
    fn test_resolve_pipeline_config_app_rule_message_overrides_global_personal() {
        let settings = WritingSettings {
            app_formatting_rules: vec![AppFormattingRule {
                delivery_mode: crate::writing::AppDeliveryMode::Text,
                app_name: "slack".to_string(),
                preset: EnhancementPreset::Message,
                enabled: true,
                press_enter: false,
            }],
            ..WritingSettings::default()
        };
        let active_app = ContextHint {
            app_name: Some("Slack Desktop".to_string()),
            ..Default::default()
        };

        assert_eq!(
            resolve_pipeline_config(
                &settings,
                EnhancementPreset::PersonalDictation,
                "fr",
                Some(&active_app),
                PipelineAiState::from_validated_ai_enabled(true),
            )
            .preset,
            EnhancementPreset::Message
        );
        assert_ne!(
            resolve_pipeline_config(
                &settings,
                EnhancementPreset::PersonalDictation,
                "fr",
                Some(&active_app),
                PipelineAiState::from_validated_ai_enabled(true),
            )
            .preset,
            EnhancementPreset::PersonalDictation
        );
    }

    #[test]
    fn test_resolve_pipeline_config_falls_back_to_global_without_active_app() {
        let settings = WritingSettings {
            app_formatting_rules: vec![AppFormattingRule {
                delivery_mode: crate::writing::AppDeliveryMode::Text,
                app_name: "slack".to_string(),
                preset: EnhancementPreset::Message,
                enabled: true,
                press_enter: false,
            }],
            ..WritingSettings::default()
        };

        assert_eq!(
            resolve_pipeline_config(
                &settings,
                EnhancementPreset::PersonalDictation,
                "fr",
                None,
                PipelineAiState::from_validated_ai_enabled(true),
            )
            .preset,
            EnhancementPreset::PersonalDictation
        );
    }
    #[test]
    fn test_category_hint_none_when_explicit_app_rule_matches() {
        let settings = WritingSettings {
            app_formatting_rules: vec![AppFormattingRule {
                delivery_mode: crate::writing::AppDeliveryMode::Text,
                app_name: "slack".to_string(),
                preset: EnhancementPreset::Message,
                enabled: true,
                press_enter: false,
            }],
            ..WritingSettings::default()
        };
        let active_app = ContextHint {
            app_name: Some("Slack Desktop".to_string()),
            ..Default::default()
        };
        let effective = resolve_pipeline_config(
            &settings,
            EnhancementPreset::PersonalDictation,
            FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
            Some(&active_app),
            PipelineAiState::from_validated_ai_enabled(true),
        );
        assert_eq!(effective.preset, EnhancementPreset::Message);
        assert_eq!(
            effective.category_hint, None,
            "explicit rule must suppress category hint"
        );
    }

    #[test]
    fn test_category_hint_none_when_explicit_rule_matches_without_ai() {
        // FIX 1 regression: suppression must key off the raw rule match, not
        // the AI-filtered preset. With AI unavailable the rule's preset is
        // filtered out, but an explicit rule still suppresses the nudge.
        let settings = WritingSettings {
            app_formatting_rules: vec![AppFormattingRule {
                delivery_mode: crate::writing::AppDeliveryMode::Text,
                app_name: "slack".to_string(),
                preset: EnhancementPreset::Message,
                enabled: true,
                press_enter: false,
            }],
            ..WritingSettings::default()
        };
        let active_app = ContextHint {
            app_name: Some("Slack Desktop".to_string()),
            ..Default::default()
        };
        let effective = resolve_pipeline_config(
            &settings,
            EnhancementPreset::PersonalDictation,
            FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
            Some(&active_app),
            PipelineAiState::from_validated_ai_enabled(false),
        );
        assert!(
            !effective.ai_effective,
            "AI must be ineffective in this scenario"
        );
        assert_eq!(
            effective.preset,
            EnhancementPreset::PersonalDictation,
            "AI-requiring rule preset falls back to global when AI unavailable"
        );
        assert_eq!(
            effective.category_hint, None,
            "explicit rule must suppress category hint even when AI unavailable"
        );
    }

    #[test]
    fn test_category_hint_is_resolved_without_ai_when_app_context_exists() {
        let settings = WritingSettings::default();
        let active_app = ContextHint {
            app_name: Some("Slack Desktop".to_string()),
            ..Default::default()
        };
        let effective = resolve_pipeline_config(
            &settings,
            EnhancementPreset::PersonalDictation,
            FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
            Some(&active_app),
            PipelineAiState::from_validated_ai_enabled(false),
        );
        assert_eq!(effective.preset, EnhancementPreset::PersonalDictation);
        assert_eq!(
            effective.category_hint,
            Some(crate::writing::AppCategory::Chat)
        );
    }

    #[test]
    fn test_category_hint_none_when_no_active_app() {
        let settings = WritingSettings::default();
        let effective = resolve_pipeline_config(
            &settings,
            EnhancementPreset::CleanDictation,
            FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
            None,
            PipelineAiState::from_validated_ai_enabled(true),
        );
        assert_eq!(effective.category_hint, None);
    }

    #[test]
    fn a_file_job_has_no_destination_app_and_reads_no_pin() {
        assert_eq!(
            job_app(None, || panic!("a file job must not read any app")),
            None
        );
    }

    #[test]
    fn a_take_uses_the_app_pinned_at_its_start() {
        let _lifecycle = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let slack = ContextHint {
            app_name: Some("Slack".into()),
            ..ContextHint::default()
        };
        let take = crate::recording::queue::test_take();
        crate::recording::queue::set_hint(take.generation(), slack.clone());
        let found = job_app(Some(take), || {
            panic!("a pinned take must not read the app in front")
        });
        assert_eq!(found, Some(slack));
    }

    mod take_app {
        use super::*;

        fn hint(name: &str) -> ContextHint {
            ContextHint {
                app_name: Some(name.into()),
                ..ContextHint::default()
            }
        }

        fn rule(app: &str, preset: EnhancementPreset) -> AppFormattingRule {
            AppFormattingRule {
                delivery_mode: crate::writing::AppDeliveryMode::Text,
                app_name: app.into(),
                preset,
                enabled: true,
                press_enter: false,
            }
        }

        /// `test_take` advances the global recording generation, which lifecycle tests assert on.
        fn lifecycle() -> std::sync::MutexGuard<'static, ()> {
            crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
                .lock()
                .unwrap_or_else(|e| e.into_inner())
        }

        /// A take whose queue record holds `app` as its start app.
        fn started_in(app: &str) -> TakeId {
            let take = crate::recording::queue::test_take();
            crate::recording::queue::set_hint(take.generation(), hint(app));
            take
        }

        fn inputs(global_preset: EnhancementPreset) -> PipelineConfigInputs {
            PipelineConfigInputs {
                global_preset,
                final_text_language: FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT.into(),
                ai_state: PipelineAiState::from_validated_ai_enabled(true),
            }
        }

        /// The take's config while `in_front` is the app in front at decision time.
        fn decided(
            take: Option<TakeId>,
            in_front: &str,
            settings: &WritingSettings,
            global: EnhancementPreset,
        ) -> EffectiveConfig {
            let in_front = hint(in_front);
            config_for_job(take, || Some(in_front), settings, inputs(global))
        }

        #[test]
        fn transcribe_or_translate_at_stop_follows_the_start_app_not_the_one_in_front() {
            let _lifecycle = lifecycle();
            let settings = WritingSettings {
                app_formatting_rules: vec![rule("slack", EnhancementPreset::PersonalDictation)],
                ..WritingSettings::default()
            };
            let global = EnhancementPreset::Writing;
            assert!(
                decided(Some(started_in("Slack")), "Notes", &settings, global).personal_dictation()
            );
            assert!(
                !decided(Some(started_in("Notes")), "Slack", &settings, global)
                    .personal_dictation()
            );
        }

        #[test]
        fn the_enhancing_state_follows_the_start_app_not_the_one_in_front() {
            let _lifecycle = lifecycle();
            let settings = WritingSettings {
                app_formatting_rules: vec![rule("slack", EnhancementPreset::PersonalDictation)],
                ..WritingSettings::default()
            };
            let global = EnhancementPreset::Writing;
            assert!(!decided(Some(started_in("Slack")), "Notes", &settings, global).polishes());
            assert!(decided(Some(started_in("Notes")), "Slack", &settings, global).polishes());
        }

        #[test]
        fn the_polish_prefetch_prompt_follows_the_start_app_not_the_one_in_front() {
            let _lifecycle = lifecycle();
            let settings = WritingSettings::default();
            let global = EnhancementPreset::CleanDictation;
            let config = decided(Some(started_in("Slack")), "Cursor", &settings, global);
            assert_eq!(config.category_hint, Some(classify(&hint("Slack"))));
            assert_ne!(config.category_hint, Some(classify(&hint("Cursor"))));
        }

        #[test]
        fn a_take_whose_pin_never_landed_reads_the_app_in_front_as_before() {
            let _lifecycle = lifecycle();
            let settings = WritingSettings {
                app_formatting_rules: vec![rule("slack", EnhancementPreset::PersonalDictation)],
                ..WritingSettings::default()
            };
            let unpinned = crate::recording::queue::test_take();
            let config = decided(
                Some(unpinned),
                "Slack",
                &settings,
                EnhancementPreset::Writing,
            );
            assert!(config.personal_dictation());
        }

        #[test]
        fn a_file_job_has_no_app_and_never_asks_what_is_in_front() {
            let settings = WritingSettings {
                app_formatting_rules: vec![rule("slack", EnhancementPreset::PersonalDictation)],
                ..WritingSettings::default()
            };
            let config = config_for_job(
                None,
                || panic!("a file job must not read the app in front"),
                &settings,
                inputs(EnhancementPreset::Writing),
            );
            assert!(!config.personal_dictation());
            assert_eq!(config.category_hint, None);
        }

        #[test]
        fn a_take_with_no_pin_is_written_in_the_style_of_the_app_in_front() {
            let _lifecycle = lifecycle();
            let settings = WritingSettings {
                app_formatting_rules: vec![rule("slack", EnhancementPreset::PersonalDictation)],
                ..WritingSettings::default()
            };
            let unpinned = crate::recording::queue::test_take();
            let (app, config) = app_and_config(
                Some(unpinned),
                || Some(hint("Slack")),
                &settings,
                inputs(EnhancementPreset::Writing),
            );
            assert_eq!(app, Some(hint("Slack")));
            assert_eq!(config.preset, EnhancementPreset::PersonalDictation);
        }

        #[test]
        fn a_take_with_a_pin_never_reads_the_app_in_front() {
            let _lifecycle = lifecycle();
            let settings = WritingSettings {
                app_formatting_rules: vec![rule("slack", EnhancementPreset::PersonalDictation)],
                ..WritingSettings::default()
            };
            let take = started_in("Slack");
            // Every writing run of a take (one per speaker) gets its start app.
            for _ in 0..2 {
                let (app, config) = app_and_config(
                    Some(take),
                    || panic!("a pinned take must not read the app in front"),
                    &settings,
                    inputs(EnhancementPreset::Writing),
                );
                assert_eq!(app, Some(hint("Slack")));
                assert_eq!(config.preset, EnhancementPreset::PersonalDictation);
            }
        }

        #[test]
        fn reading_the_start_app_leaves_it_for_the_take_s_writing() {
            let _lifecycle = lifecycle();
            let take = started_in("Slack");
            assert_eq!(job_app(Some(take), || None), Some(hint("Slack")));
            assert_eq!(
                crate::recording::queue::take_hint(take.generation()),
                Some(hint("Slack"))
            );
        }
    }
}
