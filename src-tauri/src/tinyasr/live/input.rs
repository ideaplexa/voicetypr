use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;
use std::sync::Arc;

use crate::audio::normalizer::peak_normalization_gain;
use crate::audio::resampler::StreamingResampler;

use super::{End, Msg, Shared, QUIETEST};

/// The take's audio at 16 kHz mono, in order and complete, or an [`End`].
pub(super) struct Input {
    pub(super) audio: Receiver<Msg>,
    pub(super) resampler: Option<StreamingResampler>,
    pub(super) channels: usize,
    pub(super) ended: bool,
    /// The loudest sample so far.
    pub(super) peak: f32,
    pub(super) shared: Arc<Shared>,
}

impl Input {
    /// `None` once the whole recording has been given out.
    pub(super) fn next(&mut self) -> Result<Option<Vec<f32>>, End> {
        if self.ended {
            return Ok(None);
        }
        let msg = self.audio.recv().map_err(|_| End::Stopped)?;
        self.shared.queued.fetch_sub(1, Ordering::SeqCst);
        if self.shared.stopped() {
            return Err(End::Stopped);
        }
        let resampled = match (msg, self.resampler.take()) {
            (Msg::Audio(audio), None) => Ok(mono(&audio, self.channels)),
            (Msg::Audio(audio), Some(mut resampler)) => {
                let out = resampler.push(&mono(&audio, self.channels));
                self.resampler = Some(resampler);
                out
            }
            (Msg::Finish, resampler) => {
                self.ended = true;
                // The resampler still holds the last words' end.
                resampler.map_or(Ok(Vec::new()), StreamingResampler::finish)
            }
        };
        let mut audio = resampled.map_err(|_| End::Failed("cannot resample the audio"))?;
        self.level(&mut audio);
        if self.ended && self.peak < QUIETEST {
            return Err(End::Failed("too quiet"));
        }
        Ok(Some(audio))
    }

    /// The recording's own peak gain, as far as it is known by now. Without it
    /// the session misses words of a quiet speaker that the batch decode hears.
    fn level(&mut self, audio: &mut [f32]) {
        self.peak = audio.iter().fold(self.peak, |peak, x| peak.max(x.abs()));
        let gain = peak_normalization_gain(self.peak, true);
        for x in audio {
            *x = (*x * gain).clamp(-1.0, 1.0);
        }
    }
}

fn mono(samples: &[i16], channels: usize) -> Vec<f32> {
    samples
        .chunks(channels)
        .map(|f| f.iter().map(|s| f32::from(*s) / 32768.0).sum::<f32>() / f.len() as f32)
        .collect()
}
