//! Streaming mono FFT resampler shared by live cloud PCM framing and the
//! desktop audio pipeline. (Re-exported by `voicetypr_lib::audio::resampler`;
//! can be split into a neutral DSP crate if additional audio crates need it.)

use audioadapter_buffers::direct::SequentialSlice;
use rubato::{Fft, FixedSync, Indexing, Resampler};

/// Streaming mono resampler: feeds fixed-size chunks to rubato's synchronous
/// `Fft` resampler incrementally, so peak memory stays bounded by a single
/// resampler chunk regardless of total input length.
///
/// Output matches batch `resample_to_16khz` within rounding: the resampler's
/// leading latency is trimmed off the front, and the EOF flush pads silence so
/// the final length is `ceil(input_len * output_rate / input_rate)`.
pub struct StreamingResampler {
    resampler: Fft<f32>,
    pending: Vec<f32>,
    /// Leading output latency still to drop before emitting real samples.
    frames_to_skip: usize,
    input_rate: usize,
    output_rate: usize,
    total_in: usize,
    total_emitted: usize,
}

impl StreamingResampler {
    /// Build a resampler for `input_rate -> 16 kHz`. `input_rate` must differ
    /// from 16 kHz; callers that already have 16 kHz audio should skip
    /// resampling entirely rather than construct this.
    pub fn new(input_rate: usize) -> Result<Self, String> {
        Self::new_with_rate(input_rate, 16_000)
    }

    /// Build a resampler for `input_rate -> output_rate`. Zero or equal rates
    /// are rejected; callers pass matching audio through untouched.
    pub fn new_with_rate(input_rate: usize, output_rate: usize) -> Result<Self, String> {
        if input_rate == 0 || output_rate == 0 || input_rate == output_rate {
            return Err(format!(
                "Unsupported resampling rates: {input_rate} -> {output_rate}"
            ));
        }
        let resampler = Fft::<f32>::new(
            input_rate,
            output_rate,
            1024, // processing block size; FixedSync::Both picks the real chunk
            1,    // sub_chunks
            1,    // mono
            FixedSync::Both,
        )
        .map_err(|e| format!("Failed to create streaming resampler: {:?}", e))?;
        let frames_to_skip = resampler.output_delay();
        Ok(Self {
            resampler,
            pending: Vec::with_capacity(2048),
            frames_to_skip,
            input_rate,
            output_rate,
            total_in: 0,
            total_emitted: 0,
        })
    }

    pub fn input_frames_next(&self) -> usize {
        self.resampler.input_frames_next()
    }

    /// Feed input frames; returns whatever resampled output is currently ready.
    /// Early calls may return nothing while the resampler's latency is flushed.
    pub fn push(&mut self, samples: &[f32]) -> Result<Vec<f32>, String> {
        self.pending.extend_from_slice(samples);
        self.total_in += samples.len();
        let mut out = Vec::new();
        loop {
            let needed = self.resampler.input_frames_next();
            if self.pending.len() < needed {
                break;
            }
            let chunk: Vec<f32> = self.pending.drain(..needed).collect();
            let frames = self.process(&chunk, None)?;
            self.collect(&frames, &mut out);
        }
        Ok(out)
    }

    /// Flush at EOF. Any partial trailing input is zero-padded by rubato (via
    /// `partial_len`) and the delay line is pumped with silence until the
    /// ratio-accurate length is reached, then any rounding overshoot is clipped.
    pub fn finish(mut self) -> Result<Vec<f32>, String> {
        let mut out = Vec::new();
        if !self.pending.is_empty() {
            let remaining = self.pending.len();
            let chunk = std::mem::take(&mut self.pending);
            let frames = self.process(&chunk, Some(remaining))?;
            self.collect(&frames, &mut out);
        }
        // Integer ratio: a float ceiling can round an exact multiple up by one.
        let expected =
            (self.total_in as u128 * self.output_rate as u128).div_ceil(self.input_rate as u128);
        let expected = usize::try_from(expected).map_err(|_| "Resampled length overflow")?;
        // Pump full silence chunks through the delay line until the ratio-
        // accurate length is reached. Guarded so a pathological resampler can't
        // loop forever; feeding real zeros is equivalent to partial_len padding.
        let zero_chunk = vec![0f32; self.resampler.input_frames_next()];
        let mut guard = 0;
        while self.total_emitted < expected && guard < 4096 {
            guard += 1;
            let frames = self.process(&zero_chunk, None)?;
            if frames.is_empty() {
                break;
            }
            self.collect(&frames, &mut out);
        }
        if self.total_emitted < expected {
            return Err("Resampler flush came up short".to_string());
        }
        let overflow = self.total_emitted - expected;
        let new_len = out
            .len()
            .checked_sub(overflow)
            .ok_or("Resampler overshot before the flush")?;
        out.truncate(new_len);
        Ok(out)
    }

    /// Run one `process_into_buffer` call. `partial_len` lets the final chunk be
    /// shorter than `input_frames_next()`; rubato zero-pads the missing tail.
    fn process(&mut self, chunk: &[f32], partial_len: Option<usize>) -> Result<Vec<f32>, String> {
        let input_adapter = SequentialSlice::new(chunk, 1, chunk.len())
            .map_err(|e| format!("Failed to create input adapter: {:?}", e))?;
        let out_cap = self.resampler.output_frames_max().max(1);
        let mut output = vec![0f32; out_cap];
        let mut output_adapter = SequentialSlice::new_mut(&mut output, 1, out_cap)
            .map_err(|e| format!("Failed to create output adapter: {:?}", e))?;
        let indexing = Indexing {
            input_offset: 0,
            output_offset: 0,
            partial_len,
            active_channels_mask: None,
        };
        let (_nbr_in, nbr_out) = self
            .resampler
            .process_into_buffer(&input_adapter, &mut output_adapter, Some(&indexing))
            .map_err(|e| format!("Streaming resample failed: {:?}", e))?;
        output.truncate(nbr_out);
        Ok(output)
    }

    /// Emit resampled frames, dropping the leading `output_delay()` latency once.
    fn collect(&mut self, frames: &[f32], out: &mut Vec<f32>) {
        let mut start = 0;
        if self.frames_to_skip > 0 {
            let skip = self.frames_to_skip.min(frames.len());
            self.frames_to_skip -= skip;
            start = skip;
        }
        out.extend_from_slice(&frames[start..]);
        self.total_emitted += frames.len() - start;
    }
}
