use whisper_rs::{FullParams, WhisperContext, WhisperState};

use super::support::full_with_cancel;

pub(in crate::whisper) struct DecodedSpan {
    pub(in crate::whisper) text: String,
    pub(in crate::whisper) start_cs: i64,
    pub(in crate::whisper) end_cs: i64,
}

/// whisper.cpp can seek past the rest of a 30 s window when a decode ends early,
/// dropping the speech in it. Gaps shorter than this between segments are normal pauses.
/// Shortest audio the transcriber decodes (0.5 s at 16 kHz); shorter input is rejected.
pub(crate) const MIN_AUDIO_SAMPLES: usize = 8_000;
const GAP_GUARD_MIN_GAP_CS: i64 = 500;
/// A gap is only re-decoded when at least this many whole 20 ms frames in it are
/// as loud as the clip's speech.
const GAP_GUARD_MIN_SPEECH_FRAMES: usize = 50;
/// Recovered segments whisper.cpp itself judges as non-speech are discarded.
pub(in crate::whisper) const GAP_GUARD_MAX_NO_SPEECH_PROB: f32 = 0.6;
const GAP_GUARD_FRAME_SAMPLES: usize = 320;
pub(super) const GAP_GUARD_MAX_GAPS: usize = 4;
/// Upper bound on extra audio decoded per dictation (two Whisper windows).
const GAP_GUARD_MAX_SAMPLES: usize = 60 * 16_000;

pub(in crate::whisper) fn cs_to_sample(cs: i64) -> usize {
    usize::try_from(cs).unwrap_or(0).saturating_mul(160)
}

/// Gaps between consecutive segments that are long enough and carry speech energy,
/// as (insert_index, start_cs, end_cs), within the per-dictation caps.
pub(in crate::whisper) fn speech_gaps(
    segments: &[DecodedSpan],
    audio: &[f32],
) -> Vec<(usize, i64, i64)> {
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
        let (start_cs, end_cs) = (pair[0].end_cs, pair[1].start_cs);
        if start_cs < 0 || end_cs - start_cs <= GAP_GUARD_MIN_GAP_CS {
            continue;
        }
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

/// Re-decode each speech gap once and splice its segments in place, reusing
/// `reusable_state` across gaps and discarding it on error/cancel. A failed
/// re-decode keeps the original segments; a cancellation stops the dictation.
pub(super) fn fill_speech_gaps<F: Fn() -> bool + Clone + 'static>(
    context: &WhisperContext,
    reusable_state: &mut Option<WhisperState>,
    params: &FullParams<'_, '_>,
    audio: &[f32],
    segments: &mut Vec<DecodedSpan>,
    should_cancel: &F,
) -> Result<(), String> {
    let gaps = speech_gaps(segments, audio);
    if gaps.is_empty() {
        return Ok(());
    }
    let mut filled = 0;
    for &(index, start_cs, end_cs) in gaps.iter().rev() {
        if should_cancel() {
            return Err("Transcription cancelled".to_string());
        }
        let span = &audio[cs_to_sample(start_cs)..cs_to_sample(end_cs).min(audio.len())];
        let mut state = match reusable_state.take() {
            Some(state) => state,
            None => match context.create_state() {
                Ok(state) => state,
                Err(_) => continue,
            },
        };
        if full_with_cancel(&mut state, params.clone(), span, should_cancel.clone()).is_err() {
            // Discard errored/aborted state rather than returning it to the pool.
            drop(state);
            if should_cancel() {
                return Err("Transcription cancelled".to_string());
            }
            continue;
        }
        let recovered: Vec<DecodedSpan> = state
            .as_iter()
            .filter(|segment| segment.no_speech_probability() < GAP_GUARD_MAX_NO_SPEECH_PROB)
            .map(|segment| DecodedSpan {
                text: segment.to_string(),
                start_cs: segment.start_timestamp(),
                end_cs: segment.end_timestamp(),
            })
            .collect();
        *reusable_state = Some(state);
        if splice_recovered(segments, index, start_cs, end_cs, recovered) {
            filled += 1;
        }
    }
    if should_cancel() {
        return Err("Transcription cancelled".to_string());
    }
    log::info!(
        "[WHISPER_GAP_GUARD] speech gaps={} filled={}",
        gaps.len(),
        filled
    );
    Ok(())
}

/// Insert a gap's re-decoded segments, with window-relative timestamps moved into
/// the gap and kept inside it. Returns whether anything was inserted.
pub(in crate::whisper) fn splice_recovered(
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
