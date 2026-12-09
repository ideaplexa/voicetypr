use super::pause_spans::SAMPLE_RATE;
use super::{TranscriptionJob, TranscriptionResult, TranscriptionSegment};

const MIN_SENTENCE_GAP_MS: u64 = 80;

#[derive(Clone, Default)]
pub(crate) struct SpanDecode {
    pub text: String,
    pub segments: Vec<TranscriptionSegment>,
}

impl SpanDecode {
    pub(crate) fn commit_prefix(
        &mut self,
        start: usize,
        end: usize,
        forced: bool,
        minimum_samples: usize,
        language: Option<&str>,
    ) -> Option<(usize, Self)> {
        if end <= start {
            return None;
        }
        if forced {
            return Some((end, std::mem::take(self)));
        }
        let text = self.text.trim();
        let mut rest = text;
        let mut candidate = None;
        for (i, pair) in self.segments.windows(2).enumerate() {
            let segment = pair[0].text.trim();
            if segment.is_empty() {
                break;
            }
            let Some(after) = rest.strip_prefix(segment) else {
                break;
            };
            if !after.starts_with(char::is_whitespace) {
                break;
            }
            rest = after.trim_start();
            let Some((sentence_end, next_start)) = pair[0].end_ms.zip(pair[1].start_ms) else {
                continue;
            };
            let gap = next_start.saturating_sub(sentence_end);
            if gap < MIN_SENTENCE_GAP_MS {
                continue;
            }
            let midpoint = sentence_end + gap / 2;
            let next = pair[1].text.trim();
            let next_is_aligned = !next.is_empty()
                && rest.strip_prefix(next).is_some_and(|after| {
                    after.is_empty() || after.starts_with(char::is_whitespace)
                });
            let cut =
                start.saturating_add((midpoint.saturating_mul(SAMPLE_RATE as u64) / 1000) as usize);
            if cut > start
                && cut < end
                && cut - start >= minimum_samples
                && ends_sentence(segment, language)
                && rest.chars().any(char::is_alphanumeric)
                && next_is_aligned
            {
                candidate = Some((i + 1, cut, midpoint, text.len() - rest.len()));
            }
        }
        let (segments, cut, offset, split) = candidate?;
        let prefix = text[..split].trim_end().to_string();
        self.text = text[split..].to_string();
        let tail = self.segments.split_off(segments);
        let prefix = Self {
            text: prefix,
            segments: std::mem::replace(&mut self.segments, tail),
        };
        for segment in &mut self.segments {
            segment.start_ms = segment.start_ms.map(|ms| ms.saturating_sub(offset));
            segment.end_ms = segment.end_ms.map(|ms| ms.saturating_sub(offset));
        }
        Some((cut, prefix))
    }
}

fn ends_sentence(text: &str, language: Option<&str>) -> bool {
    let german = language.is_some_and(|tag| tag.split(['-', '_']).next() == Some("de"));
    text.split_whitespace().next_back().is_some_and(|word| {
        let word = word.trim_end_matches(['"', '\'', ')', ']', '\u{201d}', '\u{2019}']);
        crate::writing::ends_sentence(word, german)
            || word.ends_with(['\u{3002}', '\u{ff1f}', '\u{ff01}'])
    })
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
                },
                &[],
            )
        };
        let formatted = format(&result).expect("joined span timings produce a paragraph break");
        assert!(formatted.contains("ends.\n\n"));
        assert_eq!(Some(formatted), format(&batch));
    }

    #[test]
    fn terminal_period_alone_does_not_commit() {
        let mut decoded = span("Only a terminal period.", Some(0), 5_500);
        assert!(decoded
            .commit_prefix(0, SAMPLE_RATE * 6, false, SAMPLE_RATE * 5, Some("en"))
            .is_none());
        assert_eq!(decoded.text, "Only a terminal period.");
    }

    #[test]
    fn an_unaligned_span_stays_open() {
        let mut decoded = SpanDecode {
            text: "First. cats".into(),
            segments: [
                span("First.", Some(0), 5_000),
                span("cat", Some(5_100), 5_250),
            ]
            .into_iter()
            .flat_map(|span| span.segments)
            .collect(),
        };
        assert!(decoded
            .commit_prefix(0, SAMPLE_RATE * 6, false, SAMPLE_RATE * 5, Some("en"))
            .is_none());
        assert_eq!(decoded.text, "First. cats");
    }

    #[test]
    fn adjacent_words_and_abbreviations_stay_open() {
        for (prefix, next_start, language) in [
            ("First sentence.", 5_000, "en"),
            ("I spoke to Dr.", 5_160, "en"),
            ("Das gilt ggf.", 5_160, "de-DE"),
        ] {
            let mut decoded = SpanDecode {
                text: format!("{prefix} Next"),
                segments: [
                    span(prefix, Some(0), 5_000),
                    span("Next", Some(next_start), 5_500),
                ]
                .into_iter()
                .flat_map(|span| span.segments)
                .collect(),
            };
            assert!(decoded
                .commit_prefix(0, SAMPLE_RATE * 6, false, SAMPLE_RATE * 5, Some(language))
                .is_none());
        }
    }

    #[test]
    fn commit_stops_at_last_internal_sentence_end() {
        let mut decoded = SpanDecode {
            text: "First. Second. continue".into(),
            segments: [
                span("First.", Some(0), 5_000),
                span("Second.", Some(5_100), 6_000),
                span("continue", Some(6_100), 6_500),
            ]
            .into_iter()
            .flat_map(|span| span.segments)
            .collect(),
        };
        let (cut, prefix) = decoded
            .commit_prefix(
                SAMPLE_RATE,
                SAMPLE_RATE * 8,
                false,
                SAMPLE_RATE * 5,
                Some("en"),
            )
            .unwrap();
        assert_eq!(cut, SAMPLE_RATE * 7 + SAMPLE_RATE / 20);
        assert_eq!(prefix.text, "First. Second.");
        assert_eq!(decoded.text, "continue");
        assert_eq!(decoded.segments[0].start_ms, Some(50));
        let result = spans_result(
            &job(),
            SAMPLE_RATE * 8,
            [
                (SAMPLE_RATE, cut, &prefix),
                (cut, SAMPLE_RATE * 8, &decoded),
            ],
        );
        assert_eq!(result.raw_text, "First. Second. continue");
        assert_eq!(result.segments.unwrap()[2].start_ms, Some(7_100));
    }

    #[test]
    fn forced_cut_still_commits_at_28s() {
        let mut decoded = SpanDecode {
            text: "still in the same sentence".into(),
            segments: Vec::new(),
        };
        let (cut, prefix) = decoded
            .commit_prefix(0, SAMPLE_RATE * 28, true, SAMPLE_RATE * 5, Some("en"))
            .unwrap();
        assert_eq!(cut, SAMPLE_RATE * 28);
        assert_eq!(prefix.text, "still in the same sentence");
        assert!(decoded.text.is_empty());
    }
}
