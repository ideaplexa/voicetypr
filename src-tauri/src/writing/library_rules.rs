//! Desktop adapter for `voicetypr_core::library_rules`: settings scoping and
//! the Whisper style hint.
use std::borrow::Cow;

use super::{vocabulary, vocabulary_scope, AppliedWritingOperation, WritingSettings};
use voicetypr_core::library_rules::{apply_replacement_rules, apply_snippet_rule};

#[cfg(test)]
#[rustfmt::skip]
mod tests;

pub(crate) use voicetypr_core::library_rules::{apply_final_restoration_guard, LibraryRulesResult};

pub(crate) fn sanitize_transcript(text: &str, whisper_style_hint_sent: bool) -> Cow<'_, str> {
    voicetypr_core::library_rules::sanitize_transcript(
        text,
        whisper_style_hint_sent.then_some(vocabulary::WHISPER_STYLE_HINT),
    )
}

pub(crate) fn apply_library_rules(
    text: &str,
    settings: &WritingSettings,
    transcript_language: Option<&str>,
    applied_operations: &mut Vec<AppliedWritingOperation>,
) -> LibraryRulesResult {
    if let Some(snippet) = apply_snippet_rule(
        text,
        &settings.snippets,
        transcript_language,
        applied_operations,
    ) {
        return snippet;
    }

    let settings = vocabulary_scope::resolve(settings, transcript_language);
    apply_replacement_rules(
        text,
        &settings.replacements,
        &settings.custom_words,
        transcript_language,
        applied_operations,
    )
}
