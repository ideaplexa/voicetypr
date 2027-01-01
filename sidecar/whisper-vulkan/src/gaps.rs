//! Finds speech Whisper skipped between segments and splices its second decode
//! back in. One copy serves both Whisper paths: this sidecar, and the app's
//! in-process transcriber, which includes this file by path.

/// A decoded segment; times are centiseconds, negative when unknown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DecodedSpan {
    pub(crate) text: String,
    pub(crate) start_cs: i64,
    pub(crate) end_cs: i64,
}

/// whisper.cpp can seek past the rest of a 30 s window when a decode ends early,
/// dropping the speech in it. Gaps shorter than this between segments are normal pauses.
const GAP_GUARD_MIN_GAP_CS: i64 = 500;
/// A gap is only re-decoded when at least this many whole 20 ms frames in it are
/// as loud as the clip's speech.
const GAP_GUARD_MIN_SPEECH_FRAMES: usize = 50;
/// Recovered segments whisper.cpp itself judges as non-speech are discarded.
pub(crate) const GAP_GUARD_MAX_NO_SPEECH_PROB: f32 = 0.6;
const GAP_GUARD_FRAME_SAMPLES: usize = 320;
pub(crate) const GAP_GUARD_MAX_GAPS: usize = 4;
/// Upper bound on extra audio decoded per dictation (two Whisper windows).
const GAP_GUARD_MAX_SAMPLES: usize = 60 * 16_000;

pub(crate) fn cs_to_sample(cs: i64) -> usize {
    usize::try_from(cs).unwrap_or(0).saturating_mul(160)
}

/// Gaps between consecutive segments that are long enough and carry speech energy,
/// as (insert_index, start_cs, end_cs), within the per-dictation caps.
pub(crate) fn speech_gaps(segments: &[DecodedSpan], audio: &[f32]) -> Vec<(usize, i64, i64)> {
    let is_long = |pair: &[DecodedSpan]| {
        pair[0].end_cs >= 0 && pair[1].start_cs - pair[0].end_cs > GAP_GUARD_MIN_GAP_CS
    };
    // Most dictations have no long gap; do not measure their audio at all.
    if !segments.windows(2).any(is_long) {
        return Vec::new();
    }
    let frame_rms: Vec<f32> = audio
        .chunks(GAP_GUARD_FRAME_SAMPLES)
        .map(|frame| (frame.iter().map(|s| s * s).sum::<f32>() / frame.len() as f32).sqrt())
        .collect();
    if frame_rms.is_empty() {
        return Vec::new();
    }
    let mut sorted = frame_rms.clone();
    sorted.sort_by(f32::total_cmp);
    let loud = sorted[(sorted.len() - 1) * 95 / 100];
    let mut speech: Vec<f32> = segments
        .iter()
        .filter(|segment| segment.start_cs >= 0 && segment.end_cs > segment.start_cs)
        .flat_map(|segment| {
            let from = cs_to_sample(segment.start_cs) / GAP_GUARD_FRAME_SAMPLES;
            let to = (cs_to_sample(segment.end_cs) / GAP_GUARD_FRAME_SAMPLES).min(frame_rms.len());
            frame_rms[from.min(to)..to].iter().copied()
        })
        .collect();
    speech.sort_by(f32::total_cmp);
    let speech_level = speech.get(speech.len() / 2).copied().unwrap_or(0.0);
    // Background noise in a real pause stays well below the speaker's own level.
    let threshold = (loud * 0.1).max(speech_level * 0.25).max(0.003);

    let mut gaps = Vec::new();
    let mut budget = GAP_GUARD_MAX_SAMPLES;
    for (index, pair) in segments.windows(2).enumerate() {
        if !is_long(pair) {
            continue;
        }
        let (start_cs, end_cs) = (pair[0].end_cs, pair[1].start_cs);
        let (start, end) = (
            cs_to_sample(start_cs),
            cs_to_sample(end_cs).min(audio.len()),
        );
        if end <= start || end - start > budget {
            continue;
        }
        let (first, last) = (
            start.div_ceil(GAP_GUARD_FRAME_SAMPLES),
            end / GAP_GUARD_FRAME_SAMPLES,
        );
        let voiced = frame_rms[first.min(last)..last]
            .iter()
            .filter(|rms| **rms >= threshold)
            .count();
        if voiced < GAP_GUARD_MIN_SPEECH_FRAMES {
            continue;
        }
        budget -= end - start;
        gaps.push((index + 1, start_cs, end_cs));
        if gaps.len() == GAP_GUARD_MAX_GAPS {
            break;
        }
    }
    gaps
}

/// How many speech gaps a dictation had, and how many a second decode filled.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct GapReport {
    pub(crate) found: usize,
    pub(crate) filled: usize,
}

/// The dictation was cancelled, so its text is not wanted.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct RecoveryCancelled;

/// Re-decodes each speech gap once and splices its segments in place, last gap
/// first so earlier positions stay valid. `decode` gets one gap's audio and
/// returns its segments with gap-relative times, or `None` when it failed; that
/// gap then keeps the original text. Without gaps `decode` is never called.
pub(crate) fn recover_speech_gaps(
    audio: &[f32],
    segments: &mut Vec<DecodedSpan>,
    should_cancel: impl Fn() -> bool,
    mut decode: impl FnMut(&[f32]) -> Option<Vec<DecodedSpan>>,
) -> Result<GapReport, RecoveryCancelled> {
    let gaps = speech_gaps(segments, audio);
    let mut filled = 0;
    for &(index, start_cs, end_cs) in gaps.iter().rev() {
        if should_cancel() {
            return Err(RecoveryCancelled);
        }
        let span = &audio[cs_to_sample(start_cs)..cs_to_sample(end_cs).min(audio.len())];
        let recovered = decode(span);
        if should_cancel() {
            return Err(RecoveryCancelled);
        }
        if recovered.is_some_and(|r| splice_recovered(segments, index, start_cs, end_cs, r)) {
            filled += 1;
        }
    }
    Ok(GapReport {
        found: gaps.len(),
        filled,
    })
}

/// Insert a gap's re-decoded segments, with window-relative timestamps moved into
/// the gap and kept inside it. Returns whether anything was inserted.
pub(crate) fn splice_recovered(
    segments: &mut Vec<DecodedSpan>,
    index: usize,
    start_cs: i64,
    end_cs: i64,
    recovered: Vec<DecodedSpan>,
) -> bool {
    let place = |cs: i64| (start_cs + cs.max(0)).min(end_cs);
    let recovered: Vec<DecodedSpan> = recovered
        .into_iter()
        .filter(|segment| !segment.text.trim().is_empty())
        .map(|segment| DecodedSpan {
            start_cs: place(segment.start_cs),
            end_cs: place(segment.end_cs),
            text: segment.text,
        })
        .collect();
    if recovered.is_empty() {
        return false;
    }
    segments.splice(index..index, recovered);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const HZ: usize = 16_000;

    fn span(text: &str, start_cs: i64, end_cs: i64) -> DecodedSpan {
        DecodedSpan {
            text: text.to_string(),
            start_cs,
            end_cs,
        }
    }

    /// Steady speech-level sound, tagged by second so a decode can tell which
    /// part of the dictation it was given.
    fn speech(seconds: usize) -> Vec<f32> {
        (0..seconds * HZ)
            .map(|i| {
                let level = 0.2 + (i / HZ) as f32 * 0.0001;
                if i % 2 == 0 {
                    level
                } else {
                    -level
                }
            })
            .collect()
    }

    fn first_second(gap: &[f32]) -> usize {
        ((gap[0].abs() - 0.2) / 0.0001).round() as usize
    }

    fn texts(segments: &[DecodedSpan]) -> Vec<&str> {
        segments.iter().map(|s| s.text.as_str()).collect()
    }

    /// Ten segments with seven lost seconds after each of the first nine.
    fn many_gaps() -> Vec<DecodedSpan> {
        (0..10)
            .map(|i| span("kept", i * 1000, i * 1000 + 300))
            .collect()
    }

    #[test]
    fn without_a_long_gap_nothing_is_decoded_again() {
        let audio = speech(30);
        let original = vec![span("a", 0, 1000), span("b", 1400, 3000)];
        let mut segments = original.clone();
        let report = recover_speech_gaps(
            &audio,
            &mut segments,
            || false,
            |_| panic!("no gap to decode"),
        );
        assert_eq!(
            report,
            Ok(GapReport {
                found: 0,
                filled: 0
            })
        );
        assert_eq!(segments, original);
    }

    #[test]
    fn a_silent_pause_is_not_decoded_again() {
        let mut audio = speech(30);
        audio[10 * HZ..20 * HZ].fill(0.0);
        let mut segments = vec![span("a", 0, 1000), span("b", 2000, 3000)];
        let report = recover_speech_gaps(
            &audio,
            &mut segments,
            || false,
            |_| panic!("silence is not a gap"),
        );
        assert_eq!(report.unwrap().found, 0);
    }

    #[test]
    fn a_dictation_gets_at_most_four_extra_decodes() {
        let audio = speech(100);
        let mut segments = many_gaps();
        let mut decodes = 0;
        let report = recover_speech_gaps(
            &audio,
            &mut segments,
            || false,
            |gap| {
                decodes += 1;
                assert_eq!(gap.len(), 7 * HZ);
                None
            },
        );
        assert_eq!(decodes, GAP_GUARD_MAX_GAPS);
        assert_eq!(
            report,
            Ok(GapReport {
                found: GAP_GUARD_MAX_GAPS,
                filled: 0
            })
        );
        // A failed decode keeps the original text.
        assert_eq!(segments, many_gaps());
    }

    #[test]
    fn each_recovered_gap_lands_in_order_at_its_own_time() {
        let audio = speech(50);
        let mut segments = vec![
            span("one", 0, 1000),
            span("three", 2000, 3000),
            span("five", 4000, 5000),
        ];
        let report = recover_speech_gaps(
            &audio,
            &mut segments,
            || false,
            |gap| {
                Some(match first_second(gap) {
                    10 => vec![span("two", 0, 400), span("two and a half", 400, 5000)],
                    30 => vec![span("four", 100, 900)],
                    other => panic!("unexpected gap at {other}s"),
                })
            },
        );
        assert_eq!(
            report,
            Ok(GapReport {
                found: 2,
                filled: 2
            })
        );
        assert_eq!(
            texts(&segments),
            ["one", "two", "two and a half", "three", "four", "five"]
        );
        assert_eq!((segments[2].start_cs, segments[2].end_cs), (1400, 2000));
        assert_eq!((segments[4].start_cs, segments[4].end_cs), (3100, 3900));
    }

    #[test]
    fn a_cancel_during_a_gap_decode_stops_recovery() {
        let audio = speech(100);
        let mut segments = many_gaps();
        let cancelled = std::cell::Cell::new(false);
        let mut decodes = 0;
        let report = recover_speech_gaps(
            &audio,
            &mut segments,
            || cancelled.get(),
            |_| {
                decodes += 1;
                cancelled.set(decodes == 2);
                Some(vec![span("found", 0, 100)])
            },
        );
        assert_eq!(report, Err(RecoveryCancelled));
        assert_eq!(decodes, 2);
    }

    #[test]
    fn a_cancel_before_recovery_decodes_nothing() {
        let report = recover_speech_gaps(
            &speech(100),
            &mut many_gaps(),
            || true,
            |_| panic!("already cancelled"),
        );
        assert_eq!(report, Err(RecoveryCancelled));
    }
}
