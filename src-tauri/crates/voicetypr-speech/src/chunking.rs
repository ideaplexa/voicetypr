//! Overlap-free, 16 kHz mono audio segmentation for batch TDT and Cohere
//! inference.

pub const SAMPLE_RATE: usize = 16_000;
pub const MAX_SAMPLES: usize = 30 * SAMPLE_RATE;
pub const FALLBACK_SAMPLES: usize = 15 * SAMPLE_RATE;
const HOP: usize = SAMPLE_RATE / 10;
/// The Cohere encoder's hard ceiling: no chunk is ever longer.
pub const COHERE_MAX_SAMPLES: usize = 35 * SAMPLE_RATE;
/// A Cohere cut is looked for in this much of the end of each window.
pub const COHERE_TAIL_SEARCH_SAMPLES: usize = 5 * SAMPLE_RATE;
/// A cut always leaves at least this much: tiny tails invite hallucinations.
pub const COHERE_MIN_TAIL_SAMPLES: usize = 2 * SAMPLE_RATE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chunk {
    pub start: usize,
    pub end: usize,
}

impl Chunk {
    pub fn timestamp_offset_seconds(self) -> f32 {
        self.start as f32 / SAMPLE_RATE as f32
    }
}

pub fn split(samples: &[f32]) -> Vec<Chunk> {
    if samples.is_empty() {
        return Vec::new();
    }
    if samples.len() <= MAX_SAMPLES {
        return vec![Chunk {
            start: 0,
            end: samples.len(),
        }];
    }

    let quiet: Vec<bool> = samples
        .chunks(HOP)
        .map(|window| window.iter().all(|sample| sample.abs() < 0.003))
        .collect();
    let mut boundaries = vec![0];
    let mut quiet_start = None;
    for (i, is_quiet) in quiet
        .iter()
        .copied()
        .chain(std::iter::once(false))
        .enumerate()
    {
        if is_quiet && quiet_start.is_none() {
            quiet_start = Some(i);
        }
        if !is_quiet {
            if let Some(first) = quiet_start.take() {
                if i - first >= 8 {
                    let boundary = ((first + i) * HOP / 2).min(samples.len());
                    if boundary - boundaries[boundaries.len() - 1] >= 2 * SAMPLE_RATE
                        && samples.len() - boundary >= 2 * SAMPLE_RATE
                    {
                        boundaries.push(boundary);
                    }
                }
            }
        }
    }
    boundaries.push(samples.len());

    let mut chunks = Vec::new();
    for pair in boundaries.windows(2) {
        let mut start = pair[0];
        while pair[1] - start > MAX_SAMPLES {
            chunks.push(Chunk {
                start,
                end: start + FALLBACK_SAMPLES,
            });
            start += FALLBACK_SAMPLES;
        }
        if start < pair[1] {
            chunks.push(Chunk {
                start,
                end: pair[1],
            });
        }
    }
    chunks
}

/// Chunks of at most `COHERE_MAX_SAMPLES`, each cut at the quietest 100 ms of
/// the last five seconds of its window (the earliest one on a tie).
pub fn split_cohere_35s(samples: &[f32]) -> Vec<Chunk> {
    if samples.is_empty() {
        return Vec::new();
    }
    let mut chunks = Vec::new();
    let mut start = 0;
    while samples.len() - start > COHERE_MAX_SAMPLES {
        let rest = &samples[start..];
        let first = COHERE_MAX_SAMPLES - COHERE_TAIL_SEARCH_SAMPLES;
        let last = (COHERE_MAX_SAMPLES - HOP).min(rest.len() - COHERE_MIN_TAIL_SAMPLES - HOP / 2);
        let mut quietest = (f64::INFINITY, first);
        for at in (first..=last).step_by(HOP / 4) {
            let energy = loudness(&rest[at..at + HOP]);
            if energy.total_cmp(&quietest.0).is_lt() {
                quietest = (energy, at);
            }
        }
        let end = start + quietest.1 + HOP / 2;
        chunks.push(Chunk { start, end });
        start = end;
    }
    chunks.push(Chunk {
        start,
        end: samples.len(),
    });
    chunks
}

/// Summed magnitude; a non-finite sample makes the window infinitely loud.
fn loudness(window: &[f32]) -> f64 {
    window
        .iter()
        .map(|sample| {
            if sample.is_finite() {
                f64::from(sample.abs())
            } else {
                f64::INFINITY
            }
        })
        .sum()
}

/// Joins per-chunk Cohere text: no separator for Japanese and Chinese, a space
/// otherwise. Chunks with no words are skipped.
pub fn join_chunks(chunks: &[&str], language: &str) -> String {
    let base = language.trim().split(['-', '_']).next().unwrap_or_default();
    let separator = if base.eq_ignore_ascii_case("ja") || base.eq_ignore_ascii_case("zh") {
        ""
    } else {
        " "
    };
    chunks
        .iter()
        .map(|chunk| chunk.trim())
        .filter(|chunk| !chunk.is_empty())
        .collect::<Vec<_>>()
        .join(separator)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn covers_exactly_once(chunks: &[Chunk], len: usize) {
        assert!(chunks.iter().all(|chunk| chunk.start < chunk.end));
        assert_eq!(chunks.first().map(|chunk| chunk.start), Some(0));
        assert_eq!(chunks.last().map(|chunk| chunk.end), Some(len));
        assert!(chunks.windows(2).all(|pair| pair[0].end == pair[1].start));
    }

    #[test]
    fn continuous_speech_uses_fifteen_second_fallback() {
        let audio = vec![0.1; 65 * SAMPLE_RATE];
        let chunks = split(&audio);
        assert_eq!(chunks[0].end, 15 * SAMPLE_RATE);
        assert!(chunks
            .iter()
            .all(|chunk| chunk.end - chunk.start <= 30 * SAMPLE_RATE));
        covers_exactly_once(&chunks, audio.len());
    }

    #[test]
    fn sustained_quiet_gap_is_split_without_overlap() {
        let mut audio = vec![0.1; 40 * SAMPLE_RATE];
        audio[18 * SAMPLE_RATE..20 * SAMPLE_RATE].fill(0.0);
        let chunks = split(&audio);
        assert_eq!(chunks.len(), 2);
        assert!((18 * SAMPLE_RATE..20 * SAMPLE_RATE).contains(&chunks[0].end));
        covers_exactly_once(&chunks, audio.len());
    }

    #[test]
    fn boundary_words_have_unique_offsets() {
        let audio = vec![0.1; 31 * SAMPLE_RATE];
        let chunks = split(&audio);
        covers_exactly_once(&chunks, audio.len());
        let boundary = chunks[0].end;
        let owner = |sample: usize| {
            chunks
                .iter()
                .filter(|c| c.start <= sample && sample < c.end)
                .count()
        };
        assert_eq!(owner(boundary - 1), 1);
        assert_eq!(owner(boundary), 1);
        assert_eq!(
            chunks[1].timestamp_offset_seconds(),
            boundary as f32 / SAMPLE_RATE as f32
        );
    }

    #[test]
    fn empty_short_and_exact_thirty_seconds() {
        assert!(split(&[]).is_empty());
        assert_eq!(split(&[0.1]), vec![Chunk { start: 0, end: 1 }]);
        assert_eq!(
            split(&vec![0.1; 30 * SAMPLE_RATE]),
            vec![Chunk {
                start: 0,
                end: 30 * SAMPLE_RATE
            }]
        );
    }

    #[test]
    fn long_silence_splits_with_exact_coverage() {
        let audio = vec![0.0; 65 * SAMPLE_RATE];
        let chunks = split(&audio);
        assert!(chunks
            .iter()
            .all(|chunk| chunk.end - chunk.start <= MAX_SAMPLES));
        covers_exactly_once(&chunks, audio.len());
    }

    #[test]
    fn non_finite_samples_count_as_loud() {
        let mut audio = vec![0.1; 40 * SAMPLE_RATE];
        for (sample, value) in audio[18 * SAMPLE_RATE..20 * SAMPLE_RATE].iter_mut().zip(
            [f32::NAN, f32::INFINITY, f32::NEG_INFINITY]
                .into_iter()
                .cycle(),
        ) {
            *sample = value;
        }
        let chunks = split(&audio);
        // A quiet reading of the gap would cut inside it instead of falling back.
        assert_eq!(chunks[0].end, FALLBACK_SAMPLES);
        covers_exactly_once(&chunks, audio.len());
    }

    #[test]
    fn partial_last_hop_is_covered() {
        let audio = vec![0.1; 30 * SAMPLE_RATE + 17];
        let chunks = split(&audio);
        assert!(chunks
            .iter()
            .all(|chunk| chunk.end - chunk.start <= MAX_SAMPLES));
        covers_exactly_once(&chunks, audio.len());
    }

    fn assert_cohere_chunks(audio: &[f32]) -> Vec<Chunk> {
        let chunks = split_cohere_35s(audio);
        covers_exactly_once(&chunks, audio.len());
        for chunk in &chunks {
            let len = chunk.end - chunk.start;
            assert!(len <= COHERE_MAX_SAMPLES, "{chunk:?}");
            assert!(len >= 320.min(audio.len()), "{chunk:?}");
        }
        chunks
    }

    #[test]
    fn cohere_empty_and_up_to_thirty_five_seconds_are_one_chunk() {
        assert!(split_cohere_35s(&[]).is_empty());
        for len in [1, 320, COHERE_MAX_SAMPLES] {
            let chunks = split_cohere_35s(&vec![0.1; len]);
            assert_eq!(chunks, vec![Chunk { start: 0, end: len }]);
        }
    }

    #[test]
    fn cohere_one_sample_over_leaves_no_tiny_tail() {
        // The quietest audio sits at the very end of the window.
        let mut audio = vec![0.1; COHERE_MAX_SAMPLES + 1];
        audio[COHERE_MAX_SAMPLES - HOP..].fill(0.0);
        for audio in [audio, vec![0.1; COHERE_MAX_SAMPLES + 1]] {
            let chunks = assert_cohere_chunks(&audio);
            assert_eq!(chunks.len(), 2);
            assert!(chunks[1].end - chunks[1].start >= COHERE_MIN_TAIL_SAMPLES);
        }
    }

    #[test]
    fn cohere_cuts_in_the_quiet_pause_of_the_last_five_seconds() {
        let mut audio = vec![0.1; 40 * SAMPLE_RATE];
        // Quieter, but before the searched tail.
        audio[10 * SAMPLE_RATE..11 * SAMPLE_RATE].fill(0.0);
        let pause = 32 * SAMPLE_RATE..32 * SAMPLE_RATE + 2 * HOP;
        audio[pause.clone()].fill(0.001);
        let chunks = assert_cohere_chunks(&audio);
        assert_eq!(chunks.len(), 2);
        assert!(pause.contains(&chunks[0].end), "{chunks:?}");
    }

    #[test]
    fn cohere_non_finite_samples_count_as_loud() {
        let mut audio = vec![0.1; 40 * SAMPLE_RATE];
        for (sample, value) in audio[30 * SAMPLE_RATE..33 * SAMPLE_RATE].iter_mut().zip(
            [f32::NAN, f32::INFINITY, f32::NEG_INFINITY]
                .into_iter()
                .cycle(),
        ) {
            *sample = value;
        }
        let chunks = assert_cohere_chunks(&audio);
        assert!(chunks[0].end > 33 * SAMPLE_RATE, "{chunks:?}");
        assert_cohere_chunks(&vec![f32::NAN; 40 * SAMPLE_RATE]);
    }

    #[test]
    fn cohere_long_takes_are_covered_exactly_once() {
        for level in [0.0, 0.1] {
            let chunks = assert_cohere_chunks(&vec![level; 90 * SAMPLE_RATE + 17]);
            assert_eq!(chunks.len(), 3);
        }
    }

    #[test]
    fn cohere_text_joins_by_base_language() {
        let parts = [" one ", "", "  ", "two"];
        assert_eq!(join_chunks(&parts, "en"), "one two");
        for language in ["ja", "zh", "zh-CN", "ZH_tw"] {
            assert_eq!(join_chunks(&parts, language), "onetwo", "{language}");
        }
        assert_eq!(join_chunks(&["", " "], "en"), "");
        assert_eq!(join_chunks(&[], "ja"), "");
    }
}
