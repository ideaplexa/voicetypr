//! High-level deterministic writing facade for mobile apps, CLI and SDK
//! callers. Runs the pure stages in the desktop pipeline's canonical order:
//! standalone voice command → cleanup → spoken punctuation → inline edits →
//! snippets/replacements → local format → final guard → Indic preferences.
//!
//! The desktop pipeline owns its own adapter and is unchanged; this facade
//! gives other front ends one serde-ready entry point without desktop settings
//! or Tauri.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use transcript_text::DisfluencyPolicy;

use crate::app_category::{classify, AppCategory};
use crate::context_hint::ContextHint;
use crate::format::{
    apply_editing_commands, format_for_take_with_disfluency, FormatStageSettings,
    TakeTimings as CoreTakeTimings, TimedSpan as CoreTimedSpan,
};
use crate::indic::{Delivery, IndicOutputSettings};
use crate::languages::{is_language_supported, language_scope_matches};
use crate::library_rules::{
    apply_final_restoration_guard, apply_replacement_rules, apply_snippet_rule, sanitize_transcript,
};
use crate::library_terms::TextReplacementRule;
use crate::preset::EnhancementPreset;
use crate::skip::{self, SkipBlocker, DEFAULT_MAX_WORDS};
use crate::snippets::Snippet;
use crate::spoken_punctuation::apply_spoken_punctuation;
use crate::terminal_agents::{detect_terminal_agent, PolishDestination};
use crate::voice_commands::{classify_utterance, Utterance, VoiceCommand};
use crate::writing_record::{AppliedWritingOperation, WritingOperationKind, WritingWarning};

/// Owned, serde-friendly span timing for a take.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TimedSpan {
    pub text: String,
    pub start_ms: Option<u64>,
    pub end_ms: Option<u64>,
}

/// Owned take timings mirroring `voicetypr_core::format::TakeTimings` without
/// borrowing, so callers (and UniFFI wrappers) can pass them over the boundary.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TakeTimings {
    pub engine: String,
    pub recorded_duration_ms: Option<u64>,
    pub words: Option<Vec<TimedSpan>>,
    pub segments: Option<Vec<TimedSpan>>,
}

impl TimedSpan {
    fn core(&self) -> CoreTimedSpan<'_> {
        CoreTimedSpan {
            text: self.text.as_str(),
            start_ms: self.start_ms,
            end_ms: self.end_ms,
        }
    }
}

impl From<&CoreTakeTimings<'_>> for TakeTimings {
    fn from(take: &CoreTakeTimings<'_>) -> Self {
        let convert = |spans: Option<&[CoreTimedSpan<'_>]>| {
            spans.map(|spans| {
                spans
                    .iter()
                    .map(|span| TimedSpan {
                        text: span.text.to_string(),
                        start_ms: span.start_ms,
                        end_ms: span.end_ms,
                    })
                    .collect()
            })
        };
        Self {
            engine: take.engine.to_string(),
            recorded_duration_ms: take.recorded_duration_ms,
            words: convert(take.words),
            segments: convert(take.segments),
        }
    }
}

/// Pure inputs for one deterministic take.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeterministicInput {
    pub raw_text: String,
    pub transcript_language: Option<String>,
    pub context_hint: Option<ContextHint>,
    pub take_timings: Option<TakeTimings>,
    pub spoken_punctuation: bool,
    pub voice_commands: bool,
    pub format_text: bool,
    pub remove_fillers: bool,
    pub remove_stutters: bool,
    pub auto_paragraphs: bool,
    pub indic_settings: IndicOutputSettings,
    pub snippets: Vec<Snippet>,
    pub replacements: Vec<TextReplacementRule>,
    pub protected_terms: Vec<String>,
    pub preset: EnhancementPreset,
    pub polish_enabled: bool,
}

impl Default for DeterministicInput {
    fn default() -> Self {
        Self {
            raw_text: String::new(),
            transcript_language: None,
            context_hint: None,
            take_timings: None,
            spoken_punctuation: false,
            voice_commands: false,
            format_text: true,
            remove_fillers: true,
            remove_stutters: true,
            auto_paragraphs: true,
            indic_settings: IndicOutputSettings::default(),
            snippets: Vec::new(),
            replacements: Vec::new(),
            protected_terms: Vec::new(),
            preset: EnhancementPreset::PersonalDictation,
            polish_enabled: false,
        }
    }
}

/// Result of the deterministic stages, ready for delivery or a Polish call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeterministicOutcome {
    pub final_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_command: Option<VoiceCommand>,
    pub matched_snippet: bool,
    pub app_category: AppCategory,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub polish_destination: Option<PolishDestination>,
    pub should_skip_polish: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_blocker: Option<SkipBlocker>,
    #[serde(default)]
    pub operations: Vec<AppliedWritingOperation>,
    #[serde(default)]
    pub warnings: Vec<WritingWarning>,
}

/// Matches desktop `present_language`: sentinel values and unsupported
/// languages are absent, while supported tags keep their spelling.
fn present_transcript_language(language: Option<&str>) -> Option<&str> {
    language.map(str::trim).filter(|language| {
        !language.is_empty()
            && !language.eq_ignore_ascii_case("auto")
            && !language.eq_ignore_ascii_case("same_as_transcript")
            && is_language_supported(
                language
                    .split(['-', '_'])
                    .next()
                    .unwrap_or(language)
                    .to_ascii_lowercase()
                    .as_str(),
            )
    })
}

fn resolve_destination(input: &DeterministicInput) -> (AppCategory, Option<PolishDestination>) {
    let Some(hint) = input.context_hint.as_ref() else {
        return (AppCategory::Other, None);
    };
    let category = hint.category.unwrap_or_else(|| classify(hint));
    let destination = if category == AppCategory::Terminal {
        hint.polish_destination
            .or_else(|| detect_terminal_agent(hint.window_title.as_deref(), None))
    } else {
        None
    };
    (category, destination)
}

/// Explicit protected spellings plus enabled replacement targets for this take,
/// matching desktop `case_protected_vocabulary_terms` without dictionary packs.
fn protected_terms_for(
    explicit: &[String],
    replacements: &[TextReplacementRule],
    transcript_language: Option<&str>,
) -> Vec<String> {
    let mut seen = HashSet::new();
    explicit
        .iter()
        .map(String::as_str)
        .chain(
            replacements
                .iter()
                .filter(|rule| {
                    rule.enabled
                        && language_scope_matches(rule.language.as_deref(), transcript_language)
                })
                .map(|rule| rule.to.as_str()),
        )
        .map(str::trim)
        .filter(|term| !term.is_empty() && seen.insert(term.to_lowercase()))
        .map(str::to_owned)
        .collect()
}

/// Run the pure deterministic writing stages for one take.
pub fn run_deterministic(input: &DeterministicInput) -> DeterministicOutcome {
    let language = present_transcript_language(input.transcript_language.as_deref());
    let (app_category, polish_destination) = resolve_destination(input);
    let mut operations = Vec::new();

    let mut working = input.raw_text.clone();
    if input.voice_commands {
        match classify_utterance(&working, language, input.spoken_punctuation) {
            Utterance::Command(command) => {
                return DeterministicOutcome {
                    final_text: String::new(),
                    voice_command: Some(command),
                    matched_snippet: false,
                    app_category,
                    polish_destination,
                    should_skip_polish: true,
                    skip_blocker: None,
                    operations: Vec::new(),
                    warnings: Vec::new(),
                };
            }
            Utterance::Literal(literal) => working = literal,
            Utterance::Dictation => {}
        }
    }

    // Live editing stages: transcript cleanup, spoken punctuation, inline edits.
    let cleaned = sanitize_transcript(&working, None);
    let punctuated = input
        .spoken_punctuation
        .then(|| apply_spoken_punctuation(cleaned.as_ref(), language))
        .flatten();
    let stage_text = punctuated.as_deref().unwrap_or(cleaned.as_ref());
    let edited = apply_editing_commands(stage_text, input.voice_commands, input.spoken_punctuation);
    let pre_library = edited
        .as_ref()
        .map_or_else(|| stage_text.to_string(), |edit| edit.text.clone());

    if cleaned.as_ref() != working {
        operations.push(AppliedWritingOperation {
            kind: WritingOperationKind::TranscriptCleanup,
            detail: "Applied transcript cleanup".to_string(),
        });
    }
    if punctuated.is_some() {
        operations.push(AppliedWritingOperation {
            kind: WritingOperationKind::VoiceCommand,
            detail: "Applied spoken punctuation".to_string(),
        });
    }
    if edited.is_some() {
        operations.push(AppliedWritingOperation {
            kind: WritingOperationKind::VoiceCommand,
            detail: "Applied editing commands".to_string(),
        });
    }

    // Library rules: a whole-utterance snippet wins over replacements.
    let mut matched_snippet = false;
    let library = if let Some(snippet) =
        apply_snippet_rule(&pre_library, &input.snippets, language, &mut operations)
    {
        matched_snippet = true;
        snippet
    } else {
        apply_replacement_rules(
            &pre_library,
            &input.replacements,
            &[],
            language,
            &mut operations,
        )
    };

    let protected_terms =
        protected_terms_for(&input.protected_terms, &input.replacements, language);
    // Desktop hosted Polish decides its skip on the pre-format library text.
    let pre_format_text = library.text.clone();
    let mut text = library.text.clone();
    if input.format_text && !library.literal_locked {
        let words: Option<Vec<CoreTimedSpan<'_>>> = input
            .take_timings
            .as_ref()
            .and_then(|timings| timings.words.as_ref())
            .map(|spans| spans.iter().map(TimedSpan::core).collect());
        let segments: Option<Vec<CoreTimedSpan<'_>>> = input
            .take_timings
            .as_ref()
            .and_then(|timings| timings.segments.as_ref())
            .map(|spans| spans.iter().map(TimedSpan::core).collect());
        let take = CoreTakeTimings {
            engine: input
                .take_timings
                .as_ref()
                .map_or("", |timings| timings.engine.as_str()),
            recorded_duration_ms: input
                .take_timings
                .as_ref()
                .and_then(|timings| timings.recorded_duration_ms),
            words: words.as_deref(),
            segments: segments.as_deref(),
        };
        let stage = FormatStageSettings {
            paragraphs: input.auto_paragraphs,
            remove_fillers: input.remove_fillers,
        };
        if let Some(formatted) = format_for_take_with_disfluency(
            &text,
            &take,
            language,
            stage,
            input.remove_stutters,
            &protected_terms,
        ) {
            text = formatted;
            operations.push(AppliedWritingOperation {
                kind: WritingOperationKind::FormatTranscript,
                detail: "Formatted transcript".to_string(),
            });
        }
    }

    let (guarded, guard_operations) =
        apply_final_restoration_guard(&text, &library.provenance, library.literal_locked, false);
    text = guarded;
    operations.extend(guard_operations);

    let mut warnings = Vec::new();
    if !library.literal_locked {
        Delivery {
            code: language.unwrap_or(""),
            settings: input.indic_settings,
            recognized: None,
            attempted: false,
            failed: false,
        }
        .apply(&mut text, &mut operations, &mut warnings, || {
            protected_terms.clone()
        });
    }

    let polish_eligible = input.polish_enabled
        && input.preset.requires_ai_formatting()
        && !library.literal_locked
        && !pre_format_text.trim().is_empty();
    let (should_skip_polish, skip_blocker) = if !polish_eligible {
        (true, None)
    } else {
        let disfluency = DisfluencyPolicy::from_remove_fillers(input.remove_fillers);
        let blockers = skip::skip_blockers_with_word_limit(
            &pre_format_text,
            input.preset,
            language,
            disfluency,
            Some(DEFAULT_MAX_WORDS),
        );
        let blocker = blockers.first().copied();
        // Spoken punctuation bypasses the skip gate, matching desktop Polish.
        let skip = !input.spoken_punctuation
            && blocker.is_none()
            && skip::should_skip(&pre_format_text, input.preset, language, disfluency);
        (skip, blocker)
    };

    DeterministicOutcome {
        final_text: text,
        voice_command: None,
        matched_snippet,
        app_category,
        polish_destination,
        should_skip_polish,
        skip_blocker,
        operations,
        warnings,
    }
}

#[cfg(test)]
#[path = "deterministic_tests.rs"]
mod tests;
