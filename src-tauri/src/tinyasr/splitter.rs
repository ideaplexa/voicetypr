//! Shared Silero VAD pause-boundary splitter for multi-language TinyASR takes.
//!
//! Live switching and the stop-path decode both use these rules: a pause of at
//! least 0.4 s ends a stretch, a stretch needs at least 1.0 s of speech and a
//! 95% relative-share lock to switch, and shorter stretches keep the current
//! language.

use std::sync::Arc;

use tinyasr::{Vad, VadState};

pub(crate) const RATE: usize = 16_000;
/// Silero VAD's chunk: 32 ms at 16 kHz.
pub(crate) const CHUNK: usize = 512;
/// A pause that ends a stretch.
pub(crate) const MIN_PAUSE: usize = RATE * 2 / 5;
/// Speech a stretch needs before its language may switch.
pub(crate) const MIN_STRETCH_SPEECH: usize = RATE;
/// Relative share the top candidate needs to lock or switch.
pub(crate) const LOCK_SHARE: f32 = 0.95;
/// Speech between two live language checks.
pub(crate) const CHECK_STEP: usize = RATE / 4;

const VAD_ON: f32 = 0.5;
const VAD_OFF: f32 = 0.35;

/// Speech probabilities for 512-sample chunks. Real audio uses Silero; tests
/// script the probabilities.
pub(crate) trait Speech: Send {
    fn chunk(&mut self, samples: &[f32]) -> f32;
}

/// Silero VAD from the shared `silero_vad.onnx`.
pub(crate) struct Silero {
    vad: Arc<Vad>,
    state: VadState,
}

impl Silero {
    pub(crate) fn new(vad: Arc<Vad>) -> Self {
        Self {
            vad,
            state: VadState::new(),
        }
    }
}

impl Speech for Silero {
    fn chunk(&mut self, samples: &[f32]) -> f32 {
        self.vad.chunk(&mut self.state, samples)
    }
}

/// A stretch of audio that ended at a pause (or at end of audio).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stretch {
    /// Sample where this stretch's audio starts: 0 for the first, otherwise the
    /// previous stretch's speech end (the pause's beginning).
    pub start: usize,
    /// Sample where its speech ends (end of the last voiced chunk), or the end
    /// of the audio for the final stretch.
    pub end: usize,
    /// Voiced speech samples in the stretch.
    pub speech: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SplitEvent {
    /// Speech resumed after a confirmed pause; the new stretch starts at `start`
    /// (the pause's beginning, so replaying from the pause includes it).
    Started { start: usize },
    /// A pause of at least 0.4 s ended the current stretch.
    Ended(Stretch),
}

/// Streaming pause splitter over 16 kHz mono audio.
pub(crate) struct PauseSplitter {
    speech: Box<dyn Speech>,
    pending: Vec<f32>,
    /// Samples already processed in whole VAD chunks.
    pos: usize,
    /// Samples received, including `pending`.
    total: usize,
    start: usize,
    last_end: usize,
    speech_samples: usize,
    quiet: usize,
    voiced: bool,
    had_speech: bool,
    paused: bool,
}

impl PauseSplitter {
    pub(crate) fn new(speech: Box<dyn Speech>) -> Self {
        Self {
            speech,
            pending: Vec::with_capacity(CHUNK),
            pos: 0,
            total: 0,
            start: 0,
            last_end: 0,
            speech_samples: 0,
            quiet: 0,
            voiced: false,
            had_speech: false,
            paused: false,
        }
    }

    pub(crate) fn feed(&mut self, audio: &[f32], events: &mut Vec<SplitEvent>) {
        self.total += audio.len();
        let mut rest = audio;
        if !self.pending.is_empty() {
            let take = (CHUNK - self.pending.len()).min(rest.len());
            self.pending.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
            if self.pending.len() == CHUNK {
                let chunk = std::mem::take(&mut self.pending);
                self.chunk(&chunk, events);
                self.pending = chunk;
                self.pending.clear();
            }
        }
        while rest.len() >= CHUNK {
            self.chunk(&rest[..CHUNK], events);
            rest = &rest[CHUNK..];
        }
        if !rest.is_empty() {
            self.pending.extend_from_slice(rest);
        }
    }

    fn chunk(&mut self, samples: &[f32], events: &mut Vec<SplitEvent>) {
        let at = self.pos;
        self.pos += CHUNK;
        let p = self.speech.chunk(samples);
        let voiced = p > VAD_ON || (self.voiced && p > VAD_OFF);
        if voiced {
            if self.paused {
                self.start = self.last_end;
                self.speech_samples = 0;
                self.had_speech = false;
                self.quiet = 0;
                self.paused = false;
                events.push(SplitEvent::Started { start: self.start });
            }
            self.voiced = true;
            self.had_speech = true;
            self.speech_samples += CHUNK;
            self.last_end = at + CHUNK;
            self.quiet = 0;
        } else {
            self.voiced = false;
            if self.had_speech && !self.paused {
                self.quiet += CHUNK;
                if self.quiet >= MIN_PAUSE {
                    self.paused = true;
                    events.push(SplitEvent::Ended(Stretch {
                        start: self.start,
                        end: self.last_end,
                        speech: self.speech_samples,
                    }));
                }
            }
        }
    }

    /// The current stretch if it has speech and no pause has ended it yet.
    pub(crate) fn finish(&mut self) -> Option<Stretch> {
        (!self.paused && self.had_speech).then(|| Stretch {
            start: self.start,
            end: self.total.max(self.last_end),
            speech: self.speech_samples,
        })
    }

    /// Voiced speech in the current stretch; 0 while paused between stretches.
    pub(crate) fn current_speech(&self) -> usize {
        if self.paused {
            0
        } else {
            self.speech_samples
        }
    }

    /// Samples processed in whole VAD chunks so far.
    pub(crate) fn pos(&self) -> usize {
        self.pos
    }

    pub(crate) fn is_paused(&self) -> bool {
        self.paused
    }
}

/// Splits a whole recording at pauses of at least 0.4 s. Stretches are
/// contiguous and cover the whole audio.
pub(crate) fn split(speech: Box<dyn Speech>, audio: &[f32]) -> Vec<Stretch> {
    let mut splitter = PauseSplitter::new(speech);
    let mut events = Vec::new();
    splitter.feed(audio, &mut events);
    let mut stretches: Vec<Stretch> = events
        .into_iter()
        .filter_map(|event| match event {
            SplitEvent::Ended(stretch) => Some(stretch),
            SplitEvent::Started { .. } => None,
        })
        .collect();
    if let Some(last) = splitter.finish() {
        stretches.push(last);
    } else if splitter.is_paused() {
        if let Some(last) = stretches.last_mut() {
            last.end = audio.len();
        }
    }
    stretches
}

/// The language of each stretch. A stretch switches when it has at least 1.0 s
/// of speech and its top candidate holds at least a 95% relative share;
/// shorter or unsure stretches keep the current language.
pub(crate) fn stretch_languages(
    stretches: &[Stretch],
    initial: &str,
    mut top: impl FnMut(&Stretch) -> Option<(String, f32)>,
) -> Vec<String> {
    let mut current = initial.to_owned();
    stretches
        .iter()
        .map(|stretch| {
            let locked = (stretch.speech >= MIN_STRETCH_SPEECH)
                .then(|| top(stretch))
                .flatten()
                .filter(|(_, share)| *share >= LOCK_SHARE);
            if let Some((language, _)) = locked {
                current = language;
            }
            current.clone()
        })
        .collect()
}

/// Voiced speech in `audio` as Silero VAD hears it, using the same hysteresis
/// as the splitter. A trailing partial chunk counts as voiced when the previous
/// chunk was voiced.
pub(crate) fn speech_samples(vad: &Vad, audio: &[f32]) -> usize {
    let mut state = VadState::new();
    let mut voiced = false;
    let mut count = 0usize;
    for chunk in audio.chunks(CHUNK) {
        if chunk.len() < CHUNK {
            if voiced {
                count += chunk.len();
            }
            break;
        }
        let p = vad.chunk(&mut state, chunk);
        voiced = p > VAD_ON || (voiced && p > VAD_OFF);
        if voiced {
            count += CHUNK;
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scripted {
        probs: Vec<f32>,
        at: usize,
    }

    impl Scripted {
        fn boxed(probs: Vec<f32>) -> Box<dyn Speech> {
            Box::new(Self { probs, at: 0 })
        }
    }

    impl Speech for Scripted {
        fn chunk(&mut self, _: &[f32]) -> f32 {
            let p = self.probs.get(self.at).copied().unwrap_or(0.0);
            self.at += 1;
            p
        }
    }

    fn audio(chunks: usize) -> Vec<f32> {
        vec![0.0; chunks * CHUNK]
    }

    fn probs(speech: usize, quiet: usize, speech_again: usize) -> Vec<f32> {
        let mut p = vec![0.9; speech];
        p.extend(std::iter::repeat_n(0.0, quiet));
        p.extend(std::iter::repeat_n(0.9, speech_again));
        p
    }

    #[test]
    fn a_pause_of_at_least_400ms_splits_stretches() {
        // 1.25 s speech, 0.5 s silence (16 chunks), 1.25 s speech.
        let (speech, quiet) = (40, 16);
        let stretches = split(
            Scripted::boxed(probs(speech, quiet, speech)),
            &audio(speech + quiet + speech),
        );
        assert_eq!(stretches.len(), 2);
        assert_eq!(stretches[0].start, 0);
        assert_eq!(stretches[0].end, speech * CHUNK);
        assert_eq!(stretches[0].speech, speech * CHUNK);
        assert_eq!(stretches[1].start, speech * CHUNK);
        assert_eq!(stretches[1].end, (speech + quiet + speech) * CHUNK);
        assert_eq!(stretches[1].speech, speech * CHUNK);
    }

    #[test]
    fn a_short_gap_keeps_one_stretch() {
        // 0.3 s silence (9 chunks = 288 ms) is below the 0.4 s pause.
        let (speech, quiet) = (20, 9);
        let stretches = split(
            Scripted::boxed(probs(speech, quiet, speech)),
            &audio(speech + quiet + speech),
        );
        assert_eq!(stretches.len(), 1);
        assert_eq!(stretches[0].start, 0);
        assert_eq!(stretches[0].speech, (speech + speech) * CHUNK);
    }

    #[test]
    fn speech_reaches_one_second_only_after_a_full_second() {
        let mut splitter = PauseSplitter::new(Scripted::boxed(vec![0.9; 40]));
        let mut events = Vec::new();
        splitter.feed(&audio(24), &mut events); // 0.768 s
        assert!(splitter.current_speech() < MIN_STRETCH_SPEECH);
        splitter.feed(&audio(8), &mut events); // 1.024 s
        assert!(splitter.current_speech() >= MIN_STRETCH_SPEECH);
    }

    #[test]
    fn short_or_unsure_stretches_keep_the_current_language() {
        let stretches = [
            Stretch {
                start: 0,
                end: 1000,
                speech: RATE / 2,
            },
            Stretch {
                start: 1000,
                end: 2000,
                speech: RATE,
            },
            Stretch {
                start: 2000,
                end: 3000,
                speech: RATE,
            },
            Stretch {
                start: 3000,
                end: 4000,
                speech: RATE,
            },
        ];
        let languages = stretch_languages(&stretches, "en", |stretch| match stretch.start {
            0 => Some(("bn".to_string(), 0.99)),    // too short: stays en
            1000 => Some(("bn".to_string(), 0.94)), // not sure enough: stays en
            2000 => Some(("bn".to_string(), 0.95)), // locks: switches
            _ => None,                              // no lock: stays bn
        });
        assert_eq!(languages, ["en", "en", "bn", "bn"]);
    }
}
