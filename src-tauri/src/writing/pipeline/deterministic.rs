//! The text stages every take runs before the Polish branch, shared by the
//! stop path, file jobs and speculative Polish.

use crate::writing::{
    apply_editing_commands, apply_library_rules, apply_spoken_punctuation, sanitize_transcript,
    AppliedWritingOperation, LibraryRulesResult, WritingOperationKind, WritingSettings,
};

pub(crate) fn run_deterministic_stages(
    raw_text: &str,
    whisper_style_hint_sent: bool,
    transcript_language: Option<&str>,
    settings: &WritingSettings,
    applied_operations: &mut Vec<AppliedWritingOperation>,
) -> LibraryRulesResult {
    let mut record = |kind, detail: &str| {
        applied_operations.push(AppliedWritingOperation {
            kind,
            detail: detail.to_string(),
        });
    };
    let cleaned = sanitize_transcript(raw_text, whisper_style_hint_sent);
    if cleaned.as_ref() != raw_text {
        record(
            WritingOperationKind::TranscriptCleanup,
            "Applied transcript cleanup",
        );
    }
    let punctuated = settings
        .spoken_punctuation
        .then(|| apply_spoken_punctuation(cleaned.as_ref(), transcript_language))
        .flatten();
    if punctuated.is_some() {
        record(
            WritingOperationKind::VoiceCommand,
            "Applied spoken punctuation",
        );
    }
    let text = punctuated.as_deref().unwrap_or(cleaned.as_ref());
    let edited = apply_editing_commands(text, settings);
    if edited.is_some() {
        record(
            WritingOperationKind::VoiceCommand,
            "Applied editing commands",
        );
    }
    apply_library_rules(
        edited.as_deref().unwrap_or(text),
        settings,
        transcript_language,
        applied_operations,
    )
}
