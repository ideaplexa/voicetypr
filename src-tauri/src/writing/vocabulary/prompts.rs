use super::super::WritingSettings;
use super::terms::{ranked_vocabulary, strip_control_chars};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderContextTarget {
    SmartFormatting,
    WhisperInitialPrompt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderContextCapabilities {
    pub max_bytes: usize,
    pub includes_spoken_forms: bool,
}

impl ProviderContextTarget {
    pub fn capabilities(self) -> ProviderContextCapabilities {
        match self {
            ProviderContextTarget::SmartFormatting => ProviderContextCapabilities {
                max_bytes: 10_000,
                includes_spoken_forms: true,
            },
            ProviderContextTarget::WhisperInitialPrompt => ProviderContextCapabilities {
                max_bytes: 900,
                includes_spoken_forms: true,
            },
        }
    }
}

/// Joins a dictionary term to the way it may be heard in the Polish context:
/// "Voicetypr (may be heard as: voice typer)".
pub(crate) const SPOKEN_FORM: &str = " (may be heard as: ";

pub fn compile_context_for_target(
    settings: &WritingSettings,
    language: Option<&str>,
    target: ProviderContextTarget,
) -> Option<String> {
    fit_context(settings, language, target, target.capabilities().max_bytes)
}

pub(crate) fn cloud_prompt(
    settings: &WritingSettings,
    language: Option<&str>,
    limit: usize,
) -> Option<String> {
    with_whisper_style_hint(
        fit_context(
            settings,
            language,
            ProviderContextTarget::WhisperInitialPrompt,
            limit,
        ),
        language,
        limit,
    )
}

fn fit_context(
    settings: &WritingSettings,
    language: Option<&str>,
    target: ProviderContextTarget,
    limit: usize,
) -> Option<String> {
    let ranked = ranked_vocabulary(settings, language);
    let whisper = target == ProviderContextTarget::WhisperInitialPrompt;
    let prefix = if whisper { "Preferred spellings: " } else { "" };
    let reserve = if whisper && language.is_some_and(super::format::is_english) {
        WHISPER_STYLE_HINT.len() + 1
    } else {
        0
    };
    let mut used = reserve + prefix.len() + usize::from(whisper);
    let mut entries = vec![];
    for term in &ranked.terms {
        let entry = context_term_with_spoken_form(term, ranked.forms(term), whisper);
        let size = entry.len() + if entries.is_empty() { 0 } else { 2 };
        if !entry.is_empty() && used + size <= limit {
            entries.push(entry);
            used += size;
        }
    }
    (!entries.is_empty()).then(|| {
        format!(
            "{prefix}{}{}",
            entries.join(", "),
            if whisper { "." } else { "" }
        )
    })
}

/// A short, fully punctuated English sentence put in front of the recognizer
/// prompt of Whisper-family engines (local Whisper, OpenAI, Groq) so their
/// output keeps capitals and punctuation. It is a single constant on purpose:
/// remove it (or empty it) if a real-speech run shows it hurting accuracy.
/// [`strip_whisper_style_hint`] keeps it from ever reaching the output.
pub const WHISPER_STYLE_HINT: &str = "Hello, this is a well-punctuated transcript.";

/// Prepends [`WHISPER_STYLE_HINT`] to `prompt` for English speech when the
/// result still fits in `max_bytes`; otherwise returns `prompt` unchanged.
/// With no vocabulary the hint alone is the prompt.
pub fn with_whisper_style_hint(
    prompt: Option<String>,
    language: Option<&str>,
    max_bytes: usize,
) -> Option<String> {
    let english = language.is_some_and(super::format::is_english);
    if !english {
        return prompt;
    }
    match prompt {
        None => Some(WHISPER_STYLE_HINT.to_string()),
        Some(existing) if existing.trim().is_empty() => Some(WHISPER_STYLE_HINT.to_string()),
        Some(existing) if WHISPER_STYLE_HINT.len() + 1 + existing.len() <= max_bytes => {
            Some(format!("{WHISPER_STYLE_HINT} {existing}"))
        }
        Some(existing) => Some(existing),
    }
}

pub fn compile_whisper_initial_prompt_for_settings(
    settings: &WritingSettings,
    language: Option<&str>,
) -> Option<String> {
    with_whisper_style_hint(
        compile_context_for_target(
            settings,
            language,
            ProviderContextTarget::WhisperInitialPrompt,
        ),
        language,
        ProviderContextTarget::WhisperInitialPrompt
            .capabilities()
            .max_bytes,
    )
}

/// Removes a leading [`WHISPER_STYLE_HINT`] (any case) that a recognizer echoed
/// back as a standalone sentence. An attached suffix (e.g. "transcript.txt")
/// or a mention elsewhere in prose is not an echo.
pub fn strip_whisper_style_hint(text: &str) -> &str {
    let trimmed = text.trim_start();
    match trimmed.get(..WHISPER_STYLE_HINT.len()) {
        Some(head)
            if head.eq_ignore_ascii_case(WHISPER_STYLE_HINT)
                && trimmed[WHISPER_STYLE_HINT.len()..]
                    .chars()
                    .next()
                    .is_none_or(char::is_whitespace) =>
        {
            trimmed[WHISPER_STYLE_HINT.len()..].trim_start()
        }
        _ => text,
    }
}

/// Sanitizes a single term destined for the AI reference list: strips control
/// characters (including newlines/tabs, so a term cannot smuggle a separate
/// instruction line) and collapses internal whitespace into single spaces.
fn sanitize_ai_context_term(value: &str) -> String {
    let mut result = String::with_capacity(value.len());
    let mut prev_space = false;
    for ch in strip_control_chars(value).chars() {
        if ch == ' ' {
            if !prev_space {
                result.push(ch);
            }
            prev_space = true;
        } else {
            result.push(ch);
            prev_space = false;
        }
    }
    result.trim().to_string()
}

fn context_term_with_spoken_form(canonical: &str, forms: &[String], compact: bool) -> String {
    let phrase = sanitize_ai_context_term(canonical);
    if phrase.is_empty() {
        return String::new();
    }
    let spoken_forms = forms
        .iter()
        .map(|form| sanitize_ai_context_term(form))
        .filter(|form| !form.is_empty())
        .collect::<Vec<_>>();
    if spoken_forms.is_empty() {
        phrase
    } else {
        let label = if compact { " (" } else { SPOKEN_FORM };
        format!("{phrase}{label}{})", spoken_forms.join(", "))
    }
}
