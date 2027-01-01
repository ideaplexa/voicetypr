use std::time::Duration;

use whisper_rs::{FullParams, SamplingStrategy};

/// Release mismatched weights and state before the caller allocates replacement VRAM.
pub(super) fn needs_load<T>(cache: &mut Option<T>, matches: impl FnOnce(&T) -> bool) -> bool {
    if cache.as_ref().is_some_and(matches) {
        return false;
    }
    cache.take();
    true
}

pub(super) fn params<'a>() -> FullParams<'a, 'static> {
    let mut params = FullParams::new(SamplingStrategy::BeamSearch {
        beam_size: 5,
        patience: -1.0,
    });
    params.set_no_context(true);
    params.set_temperature(0.0);
    params.set_temperature_inc(0.2);
    params
}

/// When the sidecar stops recovering gaps, counted from the start of its request.
/// It is half the time the app waits for the reply (`transcription_timeout_for_duration`),
/// so a slow GPU returns the text it has instead of losing the dictation to a timeout.
pub(super) fn recovery_time_limit(audio_samples: usize) -> Duration {
    let seconds = (audio_samples / 16_000) as u64;
    Duration::from_secs(seconds.saturating_mul(2).saturating_add(30).clamp(90, 900))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_swap_releases_weights_before_load() {
        let weights = std::rc::Rc::new("first");
        let probe = std::rc::Rc::downgrade(&weights);
        let mut cache = Some(weights);
        assert!(!needs_load(&mut cache, |model| **model == "first"));
        assert!(probe.upgrade().is_some());
        assert!(needs_load(&mut cache, |model| **model == "second"));
        assert!(probe.upgrade().is_none());
        assert!(cache.is_none());
    }

    #[test]
    fn cached_decoder_resets_prompt_history() {
        // whisper-rs exposes native fields through Debug but has no getters.
        assert!(format!("{:?}", params()).contains("no_context: true,"));
    }
}
