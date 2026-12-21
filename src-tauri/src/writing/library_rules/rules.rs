use std::borrow::Cow;

use super::super::snippets::match_snippet;
use super::super::{AppliedWritingOperation, WritingOperationKind, WritingSettings};
use super::replacements::{apply_text_replacements_with_provenance, LibraryRuleApplication};

pub(crate) struct LibraryRulesResult {
    pub(crate) text: String,
    pub(crate) literal_locked: bool,
    pub(crate) provenance: Vec<LibraryRuleApplication>,
}

pub(crate) fn sanitize_transcript(text: &str, whisper_style_hint_sent: bool) -> Cow<'_, str> {
    let trimmed = text.trim();
    // A matching sentence is speech unless this request actually sent the hint.
    let trimmed = if whisper_style_hint_sent {
        super::vocabulary::strip_whisper_style_hint(trimmed)
    } else {
        trimmed
    };
    let needs_cleanup = trimmed.len() != text.len()
        || trimmed
            .chars()
            .any(|ch| ch == '\r' || (ch.is_control() && ch != '\n' && ch != '\t'));

    if !needs_cleanup {
        return Cow::Borrowed(text);
    }

    let mut output = String::with_capacity(trimmed.len());
    let mut chars = trimmed.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            output.push('\n');
        } else if !ch.is_control() || ch == '\n' || ch == '\t' {
            output.push(ch);
        }
    }

    Cow::Owned(output)
}

pub(crate) fn apply_library_rules(
    text: &str,
    settings: &WritingSettings,
    transcript_language: Option<&str>,
    applied_operations: &mut Vec<AppliedWritingOperation>,
) -> LibraryRulesResult {
    let snippet_match = match_snippet(text, &settings.snippets, transcript_language);

    if let Some(snippet) = snippet_match {
        applied_operations.push(AppliedWritingOperation {
            kind: WritingOperationKind::Snippet,
            detail: format!("{} → literal snippet", snippet.trigger),
        });
        return LibraryRulesResult {
            text: snippet.body.clone(),
            literal_locked: snippet.preserve_literal,
            provenance: Vec::new(),
        };
    }

    let settings = super::vocabulary_scope::resolve(settings, transcript_language);
    let replacement_result = apply_text_replacements_with_provenance(
        text,
        &settings.replacements,
        &settings.custom_words,
        transcript_language,
    );
    applied_operations.extend(replacement_result.operations);

    LibraryRulesResult {
        text: replacement_result.text,
        literal_locked: false,
        provenance: replacement_result.provenance,
    }
}
