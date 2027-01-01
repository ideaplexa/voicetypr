use whisper_rs::{FullParams, WhisperContext, WhisperState};

use super::support::full_with_cancel;

// The gap logic is the Vulkan sidecar's own source, so both paths recover alike.
#[path = "../../../../sidecar/whisper-vulkan/src/gaps.rs"]
mod shared;

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(in crate::whisper) use shared::cs_to_sample;
#[cfg(test)]
pub(super) use shared::GAP_GUARD_MAX_GAPS;
#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
pub(in crate::whisper) use shared::{speech_gaps, splice_recovered};
pub(in crate::whisper) use shared::{DecodedSpan, GAP_GUARD_MAX_NO_SPEECH_PROB};

/// Shortest audio the transcriber decodes (0.5 s at 16 kHz); shorter input is rejected.
pub(crate) const MIN_AUDIO_SAMPLES: usize = 8_000;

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
    let report = shared::recover_speech_gaps(audio, segments, should_cancel, |span| {
        let mut state = match reusable_state.take() {
            Some(state) => state,
            None => context.create_state().ok()?,
        };
        // An errored or aborted state is dropped here, not returned to the pool.
        full_with_cancel(&mut state, params.clone(), span, should_cancel.clone()).ok()?;
        let recovered = state
            .as_iter()
            .filter(|segment| segment.no_speech_probability() < GAP_GUARD_MAX_NO_SPEECH_PROB)
            .map(|segment| DecodedSpan {
                text: segment.to_string(),
                start_cs: segment.start_timestamp(),
                end_cs: segment.end_timestamp(),
            })
            .collect();
        *reusable_state = Some(state);
        Some(recovered)
    })
    .map_err(|shared::RecoveryCancelled| "Transcription cancelled".to_string())?;
    if report.found > 0 {
        log::info!(
            "[WHISPER_GAP_GUARD] speech gaps={} filled={}",
            report.found,
            report.filled
        );
    }
    Ok(())
}
