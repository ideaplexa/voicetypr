use std::borrow::Cow;

use super::replacements::{apply_text_replacements_with_provenance, LibraryRuleApplication};
use crate::library_terms::{CustomWord, TextReplacementRule};
use crate::snippets::{match_snippet, Snippet};
use crate::writing_record::{AppliedWritingOperation, WritingOperationKind};

pub struct LibraryRulesResult {
    pub text: String,
    pub literal_locked: bool,
    pub provenance: Vec<LibraryRuleApplication>,
}

/// Removes a leading `hint` (any case) that a recognizer echoed back.
pub fn strip_echoed_hint<'a>(text: &'a str, hint: &str) -> &'a str {
    let trimmed = text.trim_start();
    match trimmed.get(..hint.len()) {
        Some(head)
            if head.eq_ignore_ascii_case(hint)
                && trimmed[hint.len()..]
                    .chars()
                    .next()
                    .is_none_or(char::is_whitespace) =>
        {
            trimmed[hint.len()..].trim_start()
        }
        _ => text,
    }
}

/// Mechanical cleanup only. `sent_hint` is the style hint this request sent to
/// the engine, if any; a matching sentence is speech otherwise.
pub fn sanitize_transcript<'a>(text: &'a str, sent_hint: Option<&str>) -> Cow<'a, str> {
    let trimmed = text.trim();
    let trimmed = match sent_hint {
        Some(hint) => strip_echoed_hint(trimmed, hint),
        None => trimmed,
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

/// A whole-utterance snippet, which wins over every replacement.
pub fn apply_snippet_rule(
    text: &str,
    snippets: &[Snippet],
    transcript_language: Option<&str>,
    applied_operations: &mut Vec<AppliedWritingOperation>,
) -> Option<LibraryRulesResult> {
    let snippet = match_snippet(text, snippets, transcript_language)?;
    applied_operations.push(AppliedWritingOperation {
        kind: WritingOperationKind::Snippet,
        detail: format!("{} → literal snippet", snippet.trigger),
    });
    Some(LibraryRulesResult {
        text: snippet.body.clone(),
        literal_locked: snippet.preserve_literal,
        provenance: Vec::new(),
    })
}

/// Replacements and dictionary spoken forms, already resolved to the take's scope.
pub fn apply_replacement_rules(
    text: &str,
    replacements: &[TextReplacementRule],
    custom_words: &[CustomWord],
    transcript_language: Option<&str>,
    applied_operations: &mut Vec<AppliedWritingOperation>,
) -> LibraryRulesResult {
    let replacement_result = apply_text_replacements_with_provenance(
        text,
        replacements,
        custom_words,
        transcript_language,
    );
    applied_operations.extend(replacement_result.operations);

    LibraryRulesResult {
        text: replacement_result.text,
        literal_locked: false,
        provenance: replacement_result.provenance,
    }
}
