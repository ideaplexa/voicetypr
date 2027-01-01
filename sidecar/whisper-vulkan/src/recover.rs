use std::time::Instant;

use whisper_rs::{FullParams, WhisperContext, WhisperState};

use super::gaps::{
    recover_speech_gaps, DecodedSpan, RecoveryCancelled, GAP_GUARD_MAX_NO_SPEECH_PROB,
};
use super::{full_with_cancel, Cancelled};

/// The state's segments; `recovered` ones are dropped when Whisper itself judges
/// them as non-speech.
fn spans(state: &WhisperState, recovered: bool) -> Vec<DecodedSpan> {
    state
        .as_iter()
        .filter(|segment| {
            !recovered || segment.no_speech_probability() < GAP_GUARD_MAX_NO_SPEECH_PROB
        })
        .map(|segment| DecodedSpan {
            text: segment.to_string(),
            start_cs: segment.start_timestamp(),
            end_cs: segment.end_timestamp(),
        })
        .collect()
}

/// Collects the finished decode's segments and re-decodes the speech gaps
/// between them until `deadline`. Returns the state for reuse, or `None` when a
/// failed or stopped gap decode left it unusable.
pub(super) fn fill_speech_gaps(
    context: &WhisperContext,
    state: WhisperState,
    params: &FullParams<'_, '_>,
    audio: &[f32],
    cancelled: &Cancelled,
    deadline: Instant,
) -> Result<(Vec<DecodedSpan>, Option<WhisperState>), String> {
    let mut segments = spans(&state, false);
    let mut reusable = Some(state);
    let report = recover_speech_gaps(
        audio,
        &mut segments,
        || cancelled.get(),
        |span| {
            if Instant::now() >= deadline {
                return None;
            }
            let mut state = match reusable.take() {
                Some(state) => state,
                None => context.create_state().ok()?,
            };
            let stop = cancelled.clone();
            full_with_cancel(&mut state, params.clone(), span, move || {
                stop.get() || Instant::now() >= deadline
            })
            .ok()?;
            let recovered = spans(&state, true);
            reusable = Some(state);
            Some(recovered)
        },
    )
    .map_err(|RecoveryCancelled| "transcription cancelled".to_string())?;
    if report.found > 0 {
        eprintln!(
            "[WHISPER_GAP_GUARD] speech gaps={} filled={}",
            report.found, report.filled
        );
    }
    Ok((segments, reusable))
}
