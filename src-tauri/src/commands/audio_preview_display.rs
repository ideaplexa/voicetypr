//! What the pill draws for a preview partial when editing commands are on. This
//! is display only: the stream gate, speculative Polish and the final text all
//! keep reading the raw event.

use std::sync::Arc;

use serde::Serialize;

use crate::commands::audio::RecordingConfig;
use crate::transcription::stream::TranscriptionStreamEvent;

/// Pinned once per take, so a partial never reads settings.
#[derive(Debug, Clone, Default)]
pub(crate) struct PreviewDisplayPolicy {
    pub editing_commands: bool,
    pub spoken_punctuation: bool,
    pub language: Option<Arc<str>>,
    /// The engine's committed and tentative text already carry their spacing,
    /// and may split inside a word.
    pub verbatim_spacing: bool,
}

impl PreviewDisplayPolicy {
    /// Adds what only the take's recording config knows.
    pub(crate) fn for_take(&self, config: &RecordingConfig) -> Self {
        let language = if config.transcription_task
            == crate::commands::settings::TRANSCRIPTION_TASK_TRANSCRIBE
        {
            config.speech_language.trim()
        } else {
            "en"
        };
        Self {
            language: (!language.is_empty()).then(|| language.into()),
            verbatim_spacing: matches!(
                config.current_engine.as_str(),
                "whisper" | "soniox" | "tinyasr"
            ),
            ..self.clone()
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(crate) struct PillPreviewDisplay {
    pub committed: String,
    pub tentative: String,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct PillStreamEventPayload {
    #[serde(flatten)]
    pub event: TranscriptionStreamEvent,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display: Option<PillPreviewDisplay>,
}

impl PillStreamEventPayload {
    pub(crate) fn new(event: TranscriptionStreamEvent, policy: &PreviewDisplayPolicy) -> Self {
        let display = match &event {
            TranscriptionStreamEvent::Partial {
                committed,
                tentative,
                ..
            } if policy.editing_commands => Some(project(committed, tentative, policy)),
            _ => None,
        };
        Self { event, display }
    }
}

/// Projected from the raw text every time, so a command the engine later revises
/// away restores the words it removed.
fn project(committed: &str, tentative: &str, policy: &PreviewDisplayPolicy) -> PillPreviewDisplay {
    let edit = |raw: &str| {
        let stages = crate::writing::apply_live_editing_stages(
            raw,
            false,
            policy.editing_commands,
            policy.spoken_punctuation,
            policy.language.as_deref(),
            false,
        );
        break_glyphs(stages.text)
    };
    let needs_space = !policy.verbatim_spacing
        && !committed.is_empty()
        && !committed.ends_with(char::is_whitespace)
        && tentative.chars().next().is_some_and(|first| {
            !first.is_whitespace()
                && !matches!(
                    first,
                    '.' | ','
                        | '!'
                        | '?'
                        | ';'
                        | ':'
                        | '…'
                        | ')'
                        | ']'
                        | '}'
                        | '\''
                        | '’'
                        | '-'
                        | '।'
                        | '。'
                        | '、'
                        | '，'
                        | '！'
                        | '？'
                        | '；'
                        | '：'
                )
        });
    let space = if needs_space { " " } else { "" };
    let mut full = edit(&format!("{committed}{space}{tentative}"));
    let settled = edit(committed);
    // A command still in the tentative tail can delete into the committed text.
    let split: usize = settled
        .chars()
        .zip(full.chars())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    let tentative = full.split_off(split);
    PillPreviewDisplay {
        committed: full,
        tentative,
    }
}

/// The pill is one line, so breaks are drawn as marks.
fn break_glyphs(text: String) -> String {
    if !text.contains('\n') {
        return text;
    }
    let mut out = String::with_capacity(text.len() + 8);
    let mut last_was_line_break = false;
    for (index, line) in text.split('\n').enumerate() {
        let line = line.trim_matches([' ', '\t']);
        if index > 0 {
            // A second break in a row turns the line mark into a paragraph mark.
            if last_was_line_break {
                out.pop();
                out.push('¶');
                last_was_line_break = false;
            } else {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push('↵');
                last_was_line_break = true;
            }
        }
        if !line.is_empty() {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(line);
            last_was_line_break = false;
        }
    }
    out
}

#[cfg(test)]
#[path = "audio_preview_display_tests.rs"]
mod tests;
