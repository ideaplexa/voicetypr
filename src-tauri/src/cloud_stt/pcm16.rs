//! Device-rate interleaved PCM to cloud providers' fixed-rate mono PCM formats.
//! This runs only on provider async workers, never on the audio callback.

use std::borrow::Cow;

use crate::audio::resampler::StreamingResampler;

pub(crate) const SAMPLE_RATE: usize = 16_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Pcm16Error;

/// [`MonoPcmInput`] fixed at the 16 kHz most providers take.
pub(crate) struct Mono16Input(MonoPcmInput);

impl Mono16Input {
    pub(crate) fn new(sample_rate: u32, channels: u16) -> Result<Self, Pcm16Error> {
        MonoPcmInput::new(sample_rate, channels, SAMPLE_RATE as u32).map(Self)
    }

    pub(crate) fn push<'a>(&mut self, samples: &'a [i16]) -> Result<Cow<'a, [i16]>, Pcm16Error> {
        self.0.push(samples)
    }

    pub(crate) fn finish(self) -> Result<Vec<i16>, Pcm16Error> {
        self.0.finish()
    }
}

pub(crate) struct MonoPcmInput {
    channels: usize,
    resampler: Option<StreamingResampler>,
    /// Interleaved samples left over when a chunk ends mid-frame. Real capture
    /// callbacks are frame-aligned; this only makes the conversion total.
    partial_frame: Vec<i16>,
}

impl MonoPcmInput {
    pub(crate) fn new(
        sample_rate: u32,
        channels: u16,
        target_rate: u32,
    ) -> Result<Self, Pcm16Error> {
        if sample_rate == 0 || channels == 0 || target_rate == 0 {
            return Err(Pcm16Error);
        }
        let resampler = if sample_rate == target_rate {
            None
        } else {
            Some(
                StreamingResampler::new_with_rate(sample_rate as usize, target_rate as usize)
                    .map_err(|_| Pcm16Error)?,
            )
        };
        Ok(Self {
            channels: channels as usize,
            resampler,
            partial_frame: Vec::new(),
        })
    }

    /// Convert one device chunk. At the target rate in mono this is a borrowed pass-through;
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
    /// resampling is needed. This keeps target-rate stereo input sample-exact.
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Push `samples` in `chunk`-sized pieces and flush.
    fn convert(rate: u32, channels: u16, samples: &[i16], chunk: usize) -> Vec<i16> {
        let mut input = MonoPcmInput::new(rate, channels, 24_000).unwrap();
        let mut out = Vec::new();
        for piece in samples.chunks(chunk) {
            out.extend_from_slice(&input.push(piece).unwrap());
        }
        out.extend(input.finish().unwrap());
        out
    }

    #[test]
    fn passthrough_at_24khz_is_borrowed_and_has_no_tail() {
        let mut input = MonoPcmInput::new(24_000, 1, 24_000).unwrap();
        assert!(matches!(input.push(&[1, -2, 3]).unwrap(), Cow::Borrowed(_)));
        assert!(input.finish().unwrap().is_empty());
    }

    #[test]
    fn stereo_frames_split_across_chunks_stay_aligned() {
        let stereo = [1_000, 3_000, -1_000, 1_000, 500, 700];
        for chunk in 1..=stereo.len() {
            assert_eq!(convert(24_000, 2, &stereo, chunk), [2_000, 0, 600]);
        }
    }

    #[test]
    fn resamples_to_24khz_and_flushes_at_eof() {
        for rate in [48_000u32, 44_100] {
            // 100 ms plus one frame, so the expected count rounds up.
            let frames = rate as usize / 10 + 1;
            let stereo: Vec<i16> = [4_000, 2_000].repeat(frames);
            let out = convert(rate, 2, &stereo, 7);
            assert_eq!(out.len(), (frames * 24_000).div_ceil(rate as usize));
            assert!((out[out.len() / 2] - 3_000).abs() < 30);
        }
    }

    #[test]
    fn invalid_shapes_are_rejected() {
        for (rate, channels, target) in [(0, 1, 24_000), (48_000, 0, 24_000), (48_000, 1, 0)] {
            assert!(MonoPcmInput::new(rate, channels, target).is_err());
        }
    }
}
