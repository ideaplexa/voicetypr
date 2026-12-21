use std::time::{Duration, Instant};

use crate::audio::recorder::CaptureAudioMetrics;

use super::{Context, Inputs, Timings, MAX_PENDING, PENDING};

pub(super) fn ms(duration: Duration) -> u64 {
    duration.as_millis().min(u128::from(u32::MAX)) as u64
}

fn with_take(generation: u64, note: impl FnOnce(&mut Timings)) {
    if let Ok(mut pending) = PENDING.lock() {
        if let Some(take) = pending.iter_mut().find(|t| t.generation == generation) {
            note(take);
        }
    }
}

/// Called at take start, only when the hidden flag is set.
pub(crate) fn arm(generation: u64) {
    if let Ok(mut pending) = PENDING.lock() {
        pending.retain(|t| t.generation != generation);
        if pending.len() >= MAX_PENDING {
            pending.remove(0);
        }
        pending.push(Timings {
            generation,
            ..Timings::default()
        });
    }
}

/// The selected input, kept in memory only to classify its route later.
pub(crate) fn note_microphone(generation: u64, microphone: Option<&str>) {
    with_take(generation, |t| t.microphone = microphone.map(str::to_owned));
}

/// Called after the recorder's stop has returned, with the instant the stop began.
pub(crate) fn released(generation: u64, stop_started: Instant) {
    with_take(generation, |t| t.released = Some(stop_started));
}

pub(crate) fn prepared(generation: u64, elapsed: Duration) {
    with_take(generation, |t| t.prep_ms = Some(ms(elapsed)));
}

pub(crate) fn decoded(generation: u64, decode_started: Instant) {
    with_take(generation, |t| {
        t.decode_ms = Some(ms(decode_started.elapsed()));
        t.release_to_decode_ms = t
            .released
            .map(|released| ms(decode_started.saturating_duration_since(released)));
    });
}

fn take(generation: u64) -> Option<Timings> {
    let mut pending = PENDING.lock().ok()?;
    let index = pending.iter().position(|t| t.generation == generation)?;
    Some(pending.remove(index))
}

impl Context {
    pub(crate) fn new(
        capture: Option<CaptureAudioMetrics>,
        gain: Option<f32>,
        engine: &str,
    ) -> Self {
        Self {
            capture,
            gain,
            engine: engine_class(engine),
        }
    }
}

pub(super) fn engine_class(engine: &str) -> &'static str {
    match engine {
        "whisper" => "whisper",
        "parakeet" => "parakeet",
        "remote" => "remote",
        "none" => "none",
        _ => "cloud",
    }
}

/// `None` unless the take was armed at start.
pub(in crate::audio) fn inputs(generation: u64, context: Context) -> Option<Inputs> {
    take(generation).map(|timings| Inputs { timings, context })
}
