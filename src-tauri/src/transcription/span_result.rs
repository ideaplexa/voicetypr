use super::pause_spans::SAMPLE_RATE;
use super::{TranscriptionJob, TranscriptionResult, TranscriptionSegment};

#[derive(Clone, Default)]
pub(crate) struct SpanDecode {
    pub text: String,
    pub segments: Vec<TranscriptionSegment>,
}

pub(crate) fn sample_ms(sample: usize) -> u64 {
    sample as u64 * 1000 / SAMPLE_RATE as u64
}

pub(crate) fn spans_result<'a>(
    job: &TranscriptionJob,
    audio_samples: usize,
    spans: impl IntoIterator<Item = (usize, usize, &'a SpanDecode)>,
) -> TranscriptionResult {
    let mut raw = String::new();
    let mut segments = Vec::new();
    for (start, end, decoded) in spans {
        let text = decoded.text.trim();
        if text.is_empty() {
            continue;
        }
        if !raw.is_empty() {
            raw.push(' ');
        }
        raw.push_str(text);
        let offset = sample_ms(start);
        let end_ms = sample_ms(end);
        segments.extend(decoded.segments.iter().cloned().map(|mut segment| {
            let shift = |time: u64| offset.saturating_add(time).min(end_ms);
            segment.start_ms = segment.start_ms.map(shift);
            segment.end_ms = segment.end_ms.map(shift);
            segment
        }));
    }
    let mut result = TranscriptionResult::new(job, raw);
    result.segments = (!segments.is_empty()).then_some(segments);
    result.timings.audio_duration_ms = Some(sample_ms(audio_samples));
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcription::{TranscriptionSource, TranscriptionTask};
    use crate::writing::{format_for_transcription, FormatStageSettings};

    fn job() -> TranscriptionJob {
        TranscriptionJob {
            source: TranscriptionSource::AudioFile,
            engine: "parakeet".into(),
            model: "parakeet-tdt-0.6b-v3".into(),
            spoken_language: Some("en".into()),
            task: TranscriptionTask::Transcribe,
        }
    }

    fn span(text: &str, start_ms: Option<u64>, end_ms: u64) -> SpanDecode {
        SpanDecode {
            text: text.into(),
            segments: vec![TranscriptionSegment {
                text: text.into(),
                start_ms,
                end_ms: Some(end_ms),
                speaker_id: None,
            }],
        }
    }

    #[test]
    fn spans_result_offsets_segments_by_span_start() {
        let first = span("First sentence.", Some(500), 2_000);
        let tail = span("Last word.", None, 500);
        let end = SAMPLE_RATE * 4 + SAMPLE_RATE / 8;
        let result = spans_result(
            &job(),
            end,
            [(0, SAMPLE_RATE * 3, &first), (SAMPLE_RATE * 4, end, &tail)],
        );
        let segments = result.segments.unwrap();
        assert_eq!(result.raw_text, "First sentence. Last word.");
        assert_eq!(result.timings.audio_duration_ms, Some(4_125));
        assert_eq!(
            (segments[0].start_ms, segments[0].end_ms),
            (Some(500), Some(2_000))
        );
        assert_eq!(
            (segments[1].start_ms, segments[1].end_ms),
            (None, Some(4_125))
        );
    }

    #[test]
    fn paragraph_break_survives_spans_join() {
        let first = span(&format!("{}ends.", "word ".repeat(44)), Some(0), 20_000);
        let tail = span(&format!("{}ends.", "word ".repeat(19)), Some(500), 9_000);
        let job = job();
        let result = spans_result(
            &job,
            SAMPLE_RATE * 32,
            [
                (0, SAMPLE_RATE * 22, &first),
                (SAMPLE_RATE * 22, SAMPLE_RATE * 32, &tail),
            ],
        );
        let mut batch = TranscriptionResult::new(&job, result.raw_text.clone());
        batch.segments = Some(vec![
            first.segments[0].clone(),
            TranscriptionSegment {
                start_ms: Some(22_500),
                end_ms: Some(31_000),
                ..tail.segments[0].clone()
            },
        ]);
        batch.timings.audio_duration_ms = Some(32_000);
        let format = |result: &TranscriptionResult| {
            format_for_transcription(
                &result.raw_text,
                result,
                Some("en"),
                FormatStageSettings {
                    paragraphs: true,
                    remove_fillers: false,
                    ..FormatStageSettings::default()
                },
                &[],
            )
        };
        let formatted = format(&result).expect("joined span timings produce a paragraph break");
        assert!(formatted.contains("ends.\n\n"));
        assert_eq!(Some(formatted), format(&batch));
    }
}
