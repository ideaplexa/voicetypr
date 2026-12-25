//! `--after-format`: a what-if experiment for the skip report, not a mirror of
//! production. Hosted Polish decides whether to skip before formatting.
use crate::{
    transcription::{TranscriptionJob, TranscriptionResult, TranscriptionSource},
    writing::{
        format_for_transcription, protected_terms, run_deterministic_stages, FormatStageSettings,
        WritingSettings,
    },
};

/// Printed with every after-format result.
pub(super) const CAVEAT: &str = "Hypothetical: if the skip decision ran on formatted text. Hosted Polish decides before formatting today. Default engine when omitted: parakeet. Replay rows carry no pause timings, so paragraph breaks are not added.";

const DEFAULT_ENGINE: &str = "parakeet";

/// Default writing and app settings (filler removal and paragraphs on): the
/// deterministic stages, then the format stage unless a literal snippet locks the text.
pub(super) fn prepare(raw: &str, engine: Option<&str>, language: Option<&str>) -> String {
    let settings = WritingSettings::default();
    let library = run_deterministic_stages(raw, false, language, &settings, &mut Vec::new());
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
