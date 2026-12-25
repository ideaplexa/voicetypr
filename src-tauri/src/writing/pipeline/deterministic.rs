//! The text stages every take runs before the Polish branch, shared by the
//! stop path, file jobs and speculative Polish. The pill's live preview runs
//! the editing prefix of the same stages.

use crate::insertion::swap_back::{UndoOrigin, UndoPayload};
use crate::writing::{
    apply_editing_commands, apply_final_restoration_guard, apply_library_rules,
    apply_spoken_punctuation, sanitize_transcript, AppliedWritingOperation, LibraryRulesResult,
    WritingOperationKind, WritingSettings,
};

pub(crate) struct EditingStages {
    pub text: String,
    cleaned: bool,
    punctuated: bool,
    edited: bool,
    /// The text before inline edits, kept only when a command deleted words.
    pre_edit_text: Option<String>,
}

/// Cleanup, spoken punctuation, then inline edits. Pure: no settings reads and
/// no library rules, so it is cheap enough to run on every preview partial.
pub(crate) fn apply_live_editing_stages(
    raw_text: &str,
    whisper_style_hint_sent: bool,
    editing_commands: bool,
    spoken_punctuation: bool,
    transcript_language: Option<&str>,
    capture_pre_edit: bool,
) -> EditingStages {
    let cleaned = sanitize_transcript(raw_text, whisper_style_hint_sent);
    let punctuated = spoken_punctuation
        .then(|| apply_spoken_punctuation(cleaned.as_ref(), transcript_language))
        .flatten();
    let text = punctuated.as_deref().unwrap_or(cleaned.as_ref());
    let edited = apply_editing_commands(text, editing_commands, spoken_punctuation);
    let pre_edit_text = edited
        .as_ref()
        .filter(|edit| capture_pre_edit && edit.deleted)
        .map(|_| text.to_string());
    EditingStages {
        pre_edit_text,
        cleaned: cleaned.as_ref() != raw_text,
        punctuated: punctuated.is_some(),
        edited: edited.is_some(),
        text: edited.map_or_else(|| text.to_string(), |edit| edit.text),
    }
}

pub(crate) fn run_deterministic_stages(
    raw_text: &str,
    whisper_style_hint_sent: bool,
    transcript_language: Option<&str>,
    settings: &WritingSettings,
    applied_operations: &mut Vec<AppliedWritingOperation>,
) -> LibraryRulesResult {
    run_deterministic_stages_with_pre_edit(
        raw_text,
        whisper_style_hint_sent,
        transcript_language,
        settings,
        applied_operations,
    )
    .0
}

/// [`run_deterministic_stages`], plus the text as it was before a voice command
/// deleted words, so History can give it back.
pub(crate) fn run_deterministic_stages_with_pre_edit(
    raw_text: &str,
    whisper_style_hint_sent: bool,
    transcript_language: Option<&str>,
    settings: &WritingSettings,
    applied_operations: &mut Vec<AppliedWritingOperation>,
) -> (LibraryRulesResult, Option<String>) {
    let stages = apply_live_editing_stages(
        raw_text,
        whisper_style_hint_sent,
        settings.editing_commands,
        settings.spoken_punctuation,
        transcript_language,
        true,
    );
    for (applied, kind, detail) in [
        (
            stages.cleaned,
            WritingOperationKind::TranscriptCleanup,
            "Applied transcript cleanup",
        ),
        (
            stages.punctuated,
            WritingOperationKind::VoiceCommand,
            "Applied spoken punctuation",
        ),
        (
            stages.edited,
            WritingOperationKind::VoiceCommand,
            "Applied editing commands",
        ),
    ] {
        if applied {
            applied_operations.push(AppliedWritingOperation {
                kind,
                detail: detail.to_string(),
            });
        }
    }
    let library = apply_library_rules(
        &stages.text,
        settings,
        transcript_language,
        applied_operations,
    );
    (library, stages.pre_edit_text)
}

/// What the Undo shortcut can bring back. A polished take only ever offers its
/// pre-Polish text; otherwise `pre_edit` (desktop takes only) is rebuilt by
/// `restore`. Nothing is offered for a take with nothing to type.
pub(super) fn undo_payload(
    ai_applied: bool,
    pre_polish: Option<String>,
    pre_edit: Option<&str>,
    final_text: &str,
    restore: impl FnOnce(&str) -> String,
) -> Option<UndoPayload> {
    let (text, origin) = if ai_applied {
        (pre_polish?, UndoOrigin::Polish)
    } else {
        let pre_edit =
            pre_edit.filter(|_| crate::recording::delivery::has_insertable_text(final_text))?;
        (restore(pre_edit), UndoOrigin::InlineEdit)
    };
    (!text.trim().is_empty() && text != final_text).then_some(UndoPayload { text, origin })
}

/// The take as it would have been delivered had no voice command deleted
/// words. The editing commands do not run again, and nothing is recorded.
pub(super) fn restore_pre_edit_text(
    pre_edit: &str,
    transcript_language: Option<&str>,
    output_language: &str,
    translating: bool,
    settings: &WritingSettings,
    format: impl FnOnce(&str) -> Option<String>,
) -> String {
    let mut operations = Vec::new();
    let library = apply_library_rules(pre_edit, settings, transcript_language, &mut operations);
    if library.literal_locked {
        return library.text;
    }
    let formatted = format(&library.text).unwrap_or_else(|| library.text.clone());
    let (mut text, _) =
        apply_final_restoration_guard(&formatted, &library.provenance, false, translating);
    crate::writing::indic::Delivery {
        code: output_language,
        settings,
        recognized: None,
        attempted: false,
        failed: false,
    }
    .apply(&mut text, &mut operations, &mut Vec::new());
    text
}
