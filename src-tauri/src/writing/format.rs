//! Desktop adapter for the shared local formatting stage in
//! `voicetypr_core::format`: maps a transcription and the writing settings.

use super::WritingSettings;
use crate::transcription::TranscriptionResult;
use voicetypr_core::format::{format_for_take, TakeTimings, TimedSpan};

pub(super) use voicetypr_core::format::is_english;
pub(crate) use voicetypr_core::format::{
    apply_editing_commands, should_run_format_stage, FormatStageSettings,
};

/// Word and segment spans of one transcription, borrowed from it.
struct Spans<'a> {
    words: Option<Vec<TimedSpan<'a>>>,
    segments: Option<Vec<TimedSpan<'a>>>,
}

fn spans(transcription: &TranscriptionResult) -> Spans<'_> {
    Spans {
        words: transcription.words.as_ref().map(|words| {
            words
                .iter()
                .map(|word| TimedSpan {
                    text: word.text.as_str(),
                    start_ms: word.start_ms,
                    end_ms: word.end_ms,
                })
                .collect()
        }),
        segments: transcription.segments.as_ref().map(|segments| {
            segments
                .iter()
                .map(|segment| TimedSpan {
                    text: segment.text.as_str(),
                    start_ms: segment.start_ms,
                    end_ms: segment.end_ms,
                })
                .collect()
        }),
    }
}

impl Spans<'_> {
    fn timings<'a>(&'a self, transcription: &'a TranscriptionResult) -> TakeTimings<'a> {
        TakeTimings {
            engine: &transcription.engine,
            recorded_duration_ms: transcription.timings.audio_duration_ms,
            words: self.words.as_deref(),
            segments: self.segments.as_deref(),
        }
    }
}

/// Personal spellings, plus pack spellings whose exact casing is significant.
pub(crate) fn protected_terms(
    settings: &WritingSettings,
    transcript_language: Option<&str>,
) -> Vec<String> {
    super::vocabulary::case_protected_vocabulary_terms(settings, transcript_language)
}

/// See [`format_for_take`].
pub(crate) fn format_for_transcription(
    text: &str,
    transcription: &TranscriptionResult,
    language: Option<&str>,
    stage: FormatStageSettings,
    protected: &[String],
) -> Option<String> {
    let spans = spans(transcription);
    format_for_take(
        text,
        &spans.timings(transcription),
        language,
        stage,
        protected,
    )
}

#[cfg(test)]
fn pause_hints_for_transcription(
    text: &str,
    transcription: &TranscriptionResult,
) -> Vec<voicetypr_core::format::PauseHint> {
    voicetypr_core::format::pause_hints_for_take(text, &spans(transcription).timings(transcription))
}

#[cfg(test)]
fn audio_duration_ms(transcription: &TranscriptionResult) -> Option<u64> {
    voicetypr_core::format::audio_duration_ms(&spans(transcription).timings(transcription))
}

#[cfg(test)]
use std::borrow::Cow;
#[cfg(test)]
use voicetypr_core::format::{format_transcript, FormatOptions, PauseHint};

#[cfg(test)]
mod test_support {
    use super::*;
    use crate::transcription::{
        TranscriptionJob, TranscriptionSegment, TranscriptionSource, TranscriptionTask,
    };

    pub(super) fn en() -> FormatOptions<'static> {
        FormatOptions {
            language: "en",
            ..FormatOptions::default()
        }
    }

    pub(super) fn fmt(text: &str, opts: &FormatOptions<'_>) -> String {
        format_transcript(text, &[], opts).into_owned()
    }

    pub(super) fn words(n: usize, ending: &str) -> String {
        let mut parts: Vec<String> = (0..n)
            .map(|i| format!("word{}", (b'a' + (i % 26) as u8) as char))
            .collect();
        if let Some(last) = parts.last_mut() {
            last.push_str(ending);
        }
        parts.join(" ")
    }

    pub(super) fn para_opts() -> FormatOptions<'static> {
        FormatOptions {
            language: "en",
            paragraphs: true,
            engine_casing_native: true,
            ..FormatOptions::default()
        }
    }

    pub(super) fn transcription(text: &str) -> TranscriptionResult {
        let job = TranscriptionJob {
            source: TranscriptionSource::DesktopRecording,
            engine: "whisper".to_string(),
            model: "base".to_string(),
            spoken_language: Some("en".to_string()),
            task: TranscriptionTask::Transcribe,
        };
        TranscriptionResult::new(&job, text.to_string())
    }

    pub(super) fn segment(text: &str, start_ms: u64, end_ms: u64) -> TranscriptionSegment {
        TranscriptionSegment {
            text: text.to_string(),
            start_ms: Some(start_ms),
            end_ms: Some(end_ms),
            speaker_id: None,
        }
    }
}

#[cfg(test)]
#[path = "format_tests_pipeline.rs"]
mod pipeline;

#[cfg(test)]
#[path = "format_tests_transcription.rs"]
mod transcription;
