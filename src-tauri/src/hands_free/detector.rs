//! The shadow state machine: one Silero probability per 32 ms window in, counts
//! out. Pure, so every rule here is tested without a microphone.
use serde::{Deserialize, Serialize};

pub(crate) const RATE: usize = 16_000;
/// One Silero window: 512 samples, 32 ms.
pub(crate) const WINDOW: usize = 512;
const WINDOW_MS: u32 = 32;
/// Thresholds counted side by side; the shadow week picks the default.
pub(crate) const THRESHOLDS: [f32; 4] = [0.3, 0.5, 0.7, 0.9];
/// Voice this long would start a take (the onset is in the pre-roll).
pub(crate) const ONSET_MS: u32 = 256;
/// Silence this long would end it.
pub(crate) const END_SILENCE_MS: u32 = 1_216;
/// The probability counted as speech for `speech_ms`.
const SPEECH: f32 = 0.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Armed { onset_ms: u32 },
    WouldRecord { silence_ms: u32 },
}

impl Phase {
    const ARMED: Self = Self::Armed { onset_ms: 0 };
}

/// What the listener saw, as numbers only.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Counts {
    pub sessions: u64,
    pub listened_ms: u64,
    /// Time a real take was running; shadow counting pauses then.
    pub paused_ms: u64,
    pub speech_ms: u64,
    pub would_start: [u64; THRESHOLDS.len()],
    pub would_record_ms: [u64; THRESHOLDS.len()],
    /// Audio callbacks that found the ring full (the listener fell behind).
    pub dropped_chunks: u64,
    pub stream_restarts: u64,
    pub vad_errors: u64,
}

pub(crate) struct Detector {
    phases: [Phase; THRESHOLDS.len()],
}

impl Detector {
    pub(crate) fn new() -> Self {
        Self {
            phases: [Phase::ARMED; THRESHOLDS.len()],
        }
    }

    /// One 32 ms window while no real take runs.
    pub(crate) fn window(&mut self, probability: f32, counts: &mut Counts) {
        counts.listened_ms += u64::from(WINDOW_MS);
        if probability >= SPEECH {
            counts.speech_ms += u64::from(WINDOW_MS);
        }
        for (threshold, phase) in self.phases.iter_mut().enumerate() {
            let voiced = probability >= THRESHOLDS[threshold];
            *phase = match *phase {
                Phase::Armed { onset_ms } if voiced => {
                    let onset_ms = onset_ms + WINDOW_MS;
                    if onset_ms >= ONSET_MS {
                        counts.would_start[threshold] += 1;
                        counts.would_record_ms[threshold] += u64::from(onset_ms);
                        Phase::WouldRecord { silence_ms: 0 }
                    } else {
                        Phase::Armed { onset_ms }
                    }
                }
                Phase::Armed { .. } => Phase::ARMED,
                Phase::WouldRecord { silence_ms } => {
                    counts.would_record_ms[threshold] += u64::from(WINDOW_MS);
                    let silence_ms = if voiced { 0 } else { silence_ms + WINDOW_MS };
                    if silence_ms >= END_SILENCE_MS {
                        Phase::ARMED
                    } else {
                        Phase::WouldRecord { silence_ms }
                    }
                }
            };
        }
    }

    /// After a gap in the audio (a real take, a dropped chunk, a failed score):
    /// voice on both sides of it never joins into one would-be take.
    pub(crate) fn rearm(&mut self) {
        self.phases = [Phase::ARMED; THRESHOLDS.len()];
    }
}

/// The last second of 16 kHz audio, in memory only, overwritten in place. Hands-free
/// takes will start from it; in shadow mode nothing reads it out.
pub(crate) struct PreRoll {
    samples: Box<[f32]>,
    next: usize,
    filled: usize,
}

impl PreRoll {
    pub(crate) fn new() -> Self {
        Self {
            samples: vec![0.0; RATE].into_boxed_slice(),
            next: 0,
            filled: 0,
        }
    }

    pub(crate) fn push(&mut self, samples: &[f32]) {
        for &sample in samples {
            self.samples[self.next] = sample;
            self.next = (self.next + 1) % self.samples.len();
        }
        self.filled = (self.filled + samples.len()).min(self.samples.len());
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.filled
    }

    pub(crate) fn clear(&mut self) {
        self.samples.fill(0.0);
        self.next = 0;
        self.filled = 0;
    }
}

/// Silero's native API scores a whole block from a fresh state. Score each 256 ms
/// hop together with the 768 ms before it, so every window keeps some context,
/// and keep only the hop's own probabilities.
pub(crate) const HOP: usize = 8 * WINDOW;
const CONTEXT: usize = 32 * WINDOW;

pub(crate) struct Blocks {
    history: Vec<f32>,
    pending: Vec<f32>,
    block: Vec<f32>,
}

impl Blocks {
    pub(crate) fn new() -> Self {
        Self {
            history: Vec::with_capacity(CONTEXT),
            pending: Vec::with_capacity(2 * HOP),
            block: Vec::with_capacity(CONTEXT),
        }
    }

    pub(crate) fn push(&mut self, samples: &[f32]) {
        self.pending.extend_from_slice(samples);
    }

    /// The next block to score, when a full hop is waiting. Its last
    /// `HOP / WINDOW` probabilities belong to the new audio.
    pub(crate) fn next_block(&mut self) -> Option<&[f32]> {
        if self.pending.len() < HOP {
            return None;
        }
        self.block.clear();
        self.block.extend_from_slice(&self.history);
        self.block.extend(self.pending.drain(..HOP));
        let keep = self.block.len().min(CONTEXT - HOP);
        self.history.clear();
        self.history
            .extend_from_slice(&self.block[self.block.len() - keep..]);
        Some(&self.block)
    }
}

/// The probabilities of a scored block that belong to its new hop.
pub(crate) fn hop_probabilities(probabilities: &[f32]) -> &[f32] {
    &probabilities[probabilities.len().saturating_sub(HOP / WINDOW)..]
}
