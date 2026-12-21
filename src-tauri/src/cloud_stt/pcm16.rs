//! Device-rate interleaved PCM to cloud providers' fixed 16 kHz mono PCM format.
//! This runs only on provider async workers, never on the audio callback.

use std::borrow::Cow;

use crate::audio::resampler::StreamingResampler;

pub(crate) const SAMPLE_RATE: usize = 16_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Pcm16Error;

pub(crate) struct Mono16Input {
    channels: usize,
    resampler: Option<StreamingResampler>,
    /// Interleaved samples left over when a chunk ends mid-frame. Real capture
    /// callbacks are frame-aligned; this only makes the conversion total.
    partial_frame: Vec<i16>,
}

impl Mono16Input {
    pub(crate) fn new(sample_rate: u32, channels: u16) -> Result<Self, Pcm16Error> {
        if sample_rate == 0 || channels == 0 {
            return Err(Pcm16Error);
        }
        let resampler = if sample_rate == SAMPLE_RATE as u32 {
            None
        } else {
            Some(StreamingResampler::new(sample_rate as usize).map_err(|_| Pcm16Error)?)
        };
        Ok(Self {
            channels: channels as usize,
            resampler,
            partial_frame: Vec::new(),
        })
    }

    /// Convert one device chunk. At 16 kHz mono this is a borrowed pass-through;
    /// every other shape owns its downmixed/resampled output.
    pub(crate) fn push<'a>(&mut self, samples: &'a [i16]) -> Result<Cow<'a, [i16]>, Pcm16Error> {
        if self.channels == 1 && self.resampler.is_none() {
            return Ok(Cow::Borrowed(samples));
        }
        if self.resampler.is_none() {
            return Ok(Cow::Owned(self.mono_i16(samples)));
        }
        let mono = self.mono_f32(samples);
        let output = self
            .resampler
            .as_mut()
            .expect("checked above")
            .push(&mono)
            .map_err(|_| Pcm16Error)?;
        Ok(Cow::Owned(f32_samples_to_i16(&output)))
    }

    /// Flush the resampler delay line at end-of-stream. A sub-frame interleaved
    /// remainder has no complete mono sample and is discarded.
    pub(crate) fn finish(mut self) -> Result<Vec<i16>, Pcm16Error> {
        self.partial_frame.clear();
        let Some(resampler) = self.resampler.take() else {
            return Ok(Vec::new());
        };
        let output = resampler.finish().map_err(|_| Pcm16Error)?;
        Ok(f32_samples_to_i16(&output))
    }

    fn mono_f32(&mut self, samples: &[i16]) -> Vec<f32> {
        if self.channels == 1 {
            return samples
                .iter()
                .map(|sample| *sample as f32 / 32768.0)
                .collect();
        }
        self.mono_map(samples, downmix_frame_f32)
    }

    /// Downmix complete interleaved frames without a float round trip when no
    /// resampling is needed. This keeps 16 kHz stereo input sample-exact.
    fn mono_i16(&mut self, samples: &[i16]) -> Vec<i16> {
        if self.channels == 1 {
            return samples.to_vec();
        }
        self.mono_map(samples, downmix_frame_i16)
    }

    fn mono_map<T>(&mut self, samples: &[i16], downmix: impl Fn(&[i16]) -> T) -> Vec<T> {
        let channels = self.channels;
        let mut offset = 0;
        let mut output = Vec::with_capacity(samples.len() / channels + 1);
        if !self.partial_frame.is_empty() {
            let needed = channels - self.partial_frame.len();
            let taken = needed.min(samples.len());
            self.partial_frame.extend_from_slice(&samples[..taken]);
            offset = taken;
            if self.partial_frame.len() == channels {
                output.push(downmix(&self.partial_frame));
                self.partial_frame.clear();
            }
        }

        let complete = offset + (samples.len() - offset) / channels * channels;
        for frame in samples[offset..complete].chunks_exact(channels) {
            output.push(downmix(frame));
        }
        self.partial_frame.extend_from_slice(&samples[complete..]);
        output
    }
}

fn downmix_frame_f32(frame: &[i16]) -> f32 {
    frame
        .iter()
        .map(|sample| *sample as f32 / 32768.0)
        .sum::<f32>()
        / frame.len() as f32
}

fn downmix_frame_i16(frame: &[i16]) -> i16 {
    (frame.iter().map(|sample| i64::from(*sample)).sum::<i64>() / frame.len() as i64) as i16
}

fn f32_samples_to_i16(samples: &[f32]) -> Vec<i16> {
    samples
        .iter()
        .map(|sample| (sample.clamp(-1.0, 1.0) * 32767.0).round() as i16)
        .collect()
}
