use active_win_pos_rs::get_active_window;
use tauri::AppHandle;
use tauri_plugin_store::StoreExt;

use crate::ai::language_intent::present_language;
use crate::ai::prompts::EnhancementPreset;
use crate::commands::settings::{
    normalize_final_text_language, normalize_transcription_task,
    FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
};
use crate::recording::take::TakeId;
use crate::transcription::TranscriptionResult;
use crate::whisper::languages::is_language_supported;
use crate::writing::app_category::UNKNOWN_TERMINAL_HINT;
use crate::writing::app_rules::overrides_destination;
use crate::writing::{
    category_label, category_prompt_hint, classify, load_writing_settings,
    sanitize_writing_settings, AppCategory, AppFormattingRule, ContextHint, PolishDestination,
    WritingProfile, WritingSettings,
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
    pub(super) fn from_validated_ai_enabled(ai_enabled: bool) -> Self {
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

pub(super) fn apply_pipeline_overrides(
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
    pub polish_destination: Option<PolishDestination>,
    pub(crate) physical_category_hint: Option<AppCategory>,
    pub(crate) site_pending: bool,
}

impl EffectiveConfig {
    pub(crate) fn prompt_guidance(&self) -> Option<String> {
        let category = match (self.category_hint?, self.polish_destination) {
            (AppCategory::Terminal, Some(PolishDestination::AgentPrompt)) => AppCategory::AiApps,
            (category, _) => category,
        };
        let hint = match (category, self.polish_destination) {
            (AppCategory::Terminal, None) => UNKNOWN_TERMINAL_HINT,
            _ => category_prompt_hint(category)?,
        };
        Some(format!(
            "You are dictating into a {} context. {hint}",
            category_label(category)
        ))
    }
}

pub(in crate::writing) struct PipelineConfigInputs {
    pub(in crate::writing) global_preset: EnhancementPreset,
    pub(in crate::writing) final_text_language: String,
    pub(in crate::writing) ai_state: PipelineAiState,
}

pub(crate) fn matching_app_formatting_rule<'a>(
    settings: &'a WritingSettings,
    active_app: Option<&ContextHint>,
) -> Option<&'a AppFormattingRule> {
    let active_app = active_app?;
    crate::writing::app_rules::strongest_rule(enabled_app_rules(settings), active_app)
        .map(|(rule, _)| rule)
}

fn matching_app_formatting_preset(
    settings: &WritingSettings,
    active_app: Option<&ContextHint>,
) -> Option<EnhancementPreset> {
    matching_app_formatting_rule(settings, active_app).map(|rule| rule.preset)
}

/// Whether the matching rule's style replaces the automatic guidance, which
/// makes looking up the browser's site for Polish pointless.
pub(crate) fn has_matching_app_formatting_rule(
    settings: &WritingSettings,
    active_app: Option<&ContextHint>,
) -> bool {
    matching_app_formatting_preset(settings, active_app).is_some_and(overrides_destination)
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
        crate::writing::browser_site::BrowserDestinationState::default(),
        ai_state,
    )
}

fn resolve_pipeline_config_with_destination(
    settings: &WritingSettings,
    global_preset: EnhancementPreset,
    final_text_language: impl Into<String>,
    active_app: Option<&ContextHint>,
    browser: crate::writing::browser_site::BrowserDestinationState,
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
    // A rule's chosen style replaces the auto category nudge; other rules
    // inherit it. Judged on the raw rule, not the AI-filtered preset, so the
    // choice still wins when AI is unavailable.
    let style_override = matched_rule.is_some_and(overrides_destination);
    let physical_category_hint = if style_override {
        None
    } else {
        active_app.map(classify)
    };
    let category_hint =
        crate::writing::browser_site::resolve_polish_category(style_override, active_app, browser);
    let site_pending = !style_override && browser.site_pending;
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

pub(super) fn read_pipeline_config_inputs(app: &AppHandle) -> Result<PipelineConfigInputs, String> {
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
pub(super) fn job_app(
    take: Option<TakeId>,
    in_front: impl FnOnce() -> Option<ContextHint>,
) -> Option<ContextHint> {
    take.and_then(|take| take_app(take, in_front))
}

fn browser_destination_for_job(
    take: Option<TakeId>,
) -> crate::writing::browser_site::BrowserDestinationState {
    match take {
        Some(take) if !crate::recording::headless::is(take.generation()) => {
            crate::recording::queue::browser_destination_state(take.generation())
        }
        _ => crate::writing::browser_site::BrowserDestinationState::default(),
    }
}

/// A job's app and the writing config it shapes.
pub(in crate::writing) fn app_and_config(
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

pub(in crate::writing) fn config_for_job(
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
pub(in crate::writing) fn supported_language_base(value: &str) -> Option<String> {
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

pub(super) fn resolve_output_language(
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::writing::browser_site::BrowserDestinationState;
    use crate::writing::AppDeliveryMode;

    fn rule(app_name: &str, preset: EnhancementPreset) -> AppFormattingRule {
        AppFormattingRule {
            app_name: app_name.into(),
            preset,
            enabled: true,
            press_enter: true,
            delivery_mode: AppDeliveryMode::Text,
        }
    }

    fn resolve(rules: Vec<AppFormattingRule>, app: &ContextHint) -> EffectiveConfig {
        let settings = WritingSettings {
            app_formatting_rules: rules,
            ..Default::default()
        };
        // The browser's verified site, as a take on chatgpt.com carries it.
        let browser = BrowserDestinationState {
            is_browser: app.browser_host.is_some(),
            site_category: app.browser_host.as_ref().map(|_| AppCategory::AiApps),
            site_pending: false,
        };
        resolve_pipeline_config_with_destination(
            &settings,
            EnhancementPreset::CleanDictation,
            FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
            Some(app),
            browser,
            PipelineAiState::from_validated_ai_enabled(true),
        )
    }

    fn destinations() -> [(&'static str, ContextHint); 3] {
        let app = |name: &str| ContextHint {
            app_name: Some(name.into()),
            ..Default::default()
        };
        [
            ("Claude", app("Claude")),
            (
                "chatgpt.com",
                ContextHint {
                    browser_host: Some("chatgpt.com".into()),
                    ..app("Google Chrome")
                },
            ),
            (
                "Ghostty",
                ContextHint {
                    polish_destination: Some(PolishDestination::AgentPrompt),
                    ..app("Ghostty")
                },
            ),
        ]
    }

    #[test]
    fn enter_only_rules_keep_ai_prompt_guidance() {
        let expected = category_prompt_hint(AppCategory::AiApps).unwrap();
        for (target, app) in destinations() {
            for enabled in [true, false] {
                let enter_only = AppFormattingRule {
                    enabled,
                    ..rule(target, EnhancementPreset::CleanDictation)
                };
                let guidance = resolve(vec![enter_only], &app).prompt_guidance();
                assert!(guidance.is_some_and(|g| g.ends_with(expected)), "{target}");
            }
        }
    }

    #[test]
    fn a_chosen_style_replaces_the_automatic_guidance() {
        for (target, app) in destinations() {
            let config = resolve(vec![rule(target, EnhancementPreset::Message)], &app);
            assert_eq!(config.preset, EnhancementPreset::Message, "{target}");
            assert_eq!(config.prompt_guidance(), None, "{target}");
            assert_eq!(config.polish_destination, None, "{target}");
        }
    }

    #[test]
    fn a_website_rule_decides_over_a_browser_rule() {
        let [_, (_, site), _] = destinations();
        let config = resolve(
            vec![
                rule("Google Chrome", EnhancementPreset::Message),
                rule("chatgpt.com", EnhancementPreset::CleanDictation),
            ],
            &site,
        );
        assert_eq!(config.preset, EnhancementPreset::CleanDictation);
        assert_eq!(config.category_hint, Some(AppCategory::AiApps));
    }
}
