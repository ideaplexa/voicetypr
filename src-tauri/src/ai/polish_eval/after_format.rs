//! `--after-format`: the stages the skip report compares with the raw text.
//! `hosted polish input` approximates what hosted Polish decides on today under
//! default settings; `after format` is a what-if, not a mirror of production.
use crate::{
    transcription::{TranscriptionJob, TranscriptionResult, TranscriptionSource},
    writing::{
        format_for_transcription, protected_terms, run_deterministic_stages, FormatStageSettings,
        LibraryRulesResult, WritingSettings,
    },
};

/// Printed with every after-format result.
pub(super) const CAVEAT: &str = "`hosted polish input` applies default deterministic cleanup only (no dictionary, snippets, voice edits or Whisper style hint); production also runs Polish for learned tone, translation, Indic output or spoken punctuation, and skips Polish on whitespace-only takes upstream. `after format` is hypothetical: if the skip decision ran on formatted text. Hosted Polish decides before formatting today. Default engine when omitted: parakeet. Replay rows carry no pause timings, so paragraph breaks are not added.";

const DEFAULT_ENGINE: &str = "parakeet";

fn library_stages(
    raw: &str,
    language: Option<&str>,
    settings: &WritingSettings,
) -> LibraryRulesResult {
    run_deterministic_stages(raw, false, language, settings, &mut Vec::new())
}

/// The text hosted Polish receives under default settings.
pub(super) fn hosted_polish_input(raw: &str, language: Option<&str>) -> String {
    library_stages(raw, language, &WritingSettings::default()).text
}

/// Default writing and app settings (filler removal and paragraphs on): the
/// deterministic stages, then the format stage unless a literal snippet locks the text.
pub(super) fn prepare(raw: &str, engine: Option<&str>, language: Option<&str>) -> String {
    let settings = WritingSettings::default();
    let library = library_stages(raw, language, &settings);
    if library.literal_locked {
        return library.text;
    }
    let engine = engine
        .map(str::trim)
        .filter(|engine| !engine.is_empty())
        .unwrap_or(DEFAULT_ENGINE);
    let job = TranscriptionJob::from_legacy_settings(
        TranscriptionSource::DesktopRecording,
        engine,
        "",
        language.map(str::to_owned),
        false,
    );
    let transcription = TranscriptionResult::new(&job, library.text.as_str());
    format_for_transcription(
        &library.text,
        &transcription,
        language,
        FormatStageSettings {
            paragraphs: true,
            remove_fillers: true,
        },
        &protected_terms(&settings, language),
    )
    .unwrap_or(library.text)
}

#[cfg(test)]
#[path = "../after_format_tests.rs"]
mod tests;
