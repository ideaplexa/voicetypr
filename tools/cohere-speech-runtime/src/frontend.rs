pub const SAMPLE_RATE: usize = 16_000;
pub const FFT_SIZE: usize = 512;
pub const WINDOW_SIZE: usize = 400;
pub const HOP_SIZE: usize = 160;
pub const MEL_BINS: usize = 128;
pub const FREQUENCY_BINS: usize = FFT_SIZE / 2 + 1;
pub const MAX_SAMPLES: usize = 35 * SAMPLE_RATE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrontendError {
    InvalidCoefficients,
    TooShort,
    TooLong,
    NonFiniteInput,
    InvalidDither,
    NonFiniteOutput,
}

#[derive(Debug)]
pub struct Features {
    pub data: Vec<f32>,
    pub frames: usize,
    pub valid_frames: usize,
    pub mel_bins: usize,
}

impl Features {
    pub fn attention_mask(&self) -> Vec<i32> {
        (0..self.frames)
            .map(|frame| i32::from(frame < self.valid_frames))
            .collect()
    }
}

pub struct Frontend {
    window: Vec<f32>,
    mel_filters: Vec<f32>,
    twiddles: Vec<(f32, f32)>,
}

impl Frontend {
    pub fn new(window: &[f32], mel_filters: &[f32]) -> Result<Self, FrontendError> {
        if window.len() != WINDOW_SIZE
            || mel_filters.len() != MEL_BINS * FREQUENCY_BINS
            || window.iter().any(|x| !x.is_finite())
            || mel_filters.iter().any(|x| !x.is_finite() || *x < 0.0)
        {
            return Err(FrontendError::InvalidCoefficients);
        }
        let twiddles = (0..FFT_SIZE / 2)
            .map(|k| {
                let angle = -std::f64::consts::TAU * k as f64 / FFT_SIZE as f64;
                (angle.cos() as f32, angle.sin() as f32)
            })
            .collect();
        Ok(Self {
            window: window.to_vec(),
            mel_filters: mel_filters.to_vec(),
            twiddles,
        })
    }

    pub fn process(&self, pcm: &[f32]) -> Result<Features, FrontendError> {
        validate_pcm(pcm)?;
        let noise = deterministic_dither(pcm.len())?;
        self.process_with_dither(pcm, &noise)
    }

    pub fn process_with_dither(
        &self,
        pcm: &[f32],
        standard_normal: &[f32],
    ) -> Result<Features, FrontendError> {
        validate_pcm(pcm)?;
        if standard_normal.len() != pcm.len() || standard_normal.iter().any(|x| !x.is_finite()) {
            return Err(FrontendError::InvalidDither);
        }
        let mut waveform: Vec<f32> = pcm
            .iter()
            .zip(standard_normal)
            .map(|(&sample, &noise)| sample + 1e-5 * noise)
            .collect();
        for i in (1..waveform.len()).rev() {
            waveform[i] -= 0.97 * waveform[i - 1];
        }
        let valid_frames = pcm.len() / HOP_SIZE;
        let frames = valid_frames + 1;
        let mut data = vec![0.0; frames * MEL_BINS];
        let mut real = [0.0; FFT_SIZE];
        let mut imag = [0.0; FFT_SIZE];
        let mut power = [0.0; FREQUENCY_BINS];
        for frame in 0..valid_frames {
            real.fill(0.0);
            imag.fill(0.0);
            for (i, &window) in self.window.iter().enumerate() {
                let sample =
                    frame as isize * HOP_SIZE as isize + i as isize - WINDOW_SIZE as isize / 2;
                if sample >= 0 && (sample as usize) < waveform.len() {
                    real[(FFT_SIZE - WINDOW_SIZE) / 2 + i] = waveform[sample as usize] * window;
                }
            }
            self.fft(&mut real, &mut imag);
            for frequency in 0..FREQUENCY_BINS {
                let magnitude =
                    (real[frequency] * real[frequency] + imag[frequency] * imag[frequency]).sqrt();
                power[frequency] = magnitude * magnitude;
            }
            for mel in 0..MEL_BINS {
                let filters = &self.mel_filters[mel * FREQUENCY_BINS..(mel + 1) * FREQUENCY_BINS];
                let energy: f32 = filters.iter().zip(power).map(|(&w, p)| w * p).sum();
                data[frame * MEL_BINS + mel] = (energy + 2.0f32.powi(-24)).ln();
            }
        }
        for mel in 0..MEL_BINS {
            let mean = (0..valid_frames)
                .map(|frame| f64::from(data[frame * MEL_BINS + mel]))
                .sum::<f64>() as f32
                / valid_frames as f32;
            let variance = (0..valid_frames)
                .map(|frame| {
                    let centered = data[frame * MEL_BINS + mel] - mean;
                    f64::from(centered * centered)
                })
                .sum::<f64>() as f32
                / (valid_frames - 1) as f32;
            let denominator = variance.sqrt() + 1e-5;
            for frame in 0..valid_frames {
                data[frame * MEL_BINS + mel] = (data[frame * MEL_BINS + mel] - mean) / denominator;
            }
        }
        if data.iter().any(|x| !x.is_finite()) {
            return Err(FrontendError::NonFiniteOutput);
        }
        Ok(Features {
            data,
            frames,
            valid_frames,
            mel_bins: MEL_BINS,
        })
    }

    fn fft(&self, real: &mut [f32; FFT_SIZE], imag: &mut [f32; FFT_SIZE]) {
        for i in 0..FFT_SIZE {
            let j = i.reverse_bits() >> (usize::BITS - FFT_SIZE.trailing_zeros());
            if j > i {
                real.swap(i, j);
                imag.swap(i, j);
            }
        }
        let mut width = 2;
        while width <= FFT_SIZE {
            let half = width / 2;
            for start in (0..FFT_SIZE).step_by(width) {
                for k in 0..half {
                    let (cos, sin) = self.twiddles[k * FFT_SIZE / width];
                    let a = start + k;
                    let b = a + half;
                    let re = real[b] * cos - imag[b] * sin;
                    let im = real[b] * sin + imag[b] * cos;
                    real[b] = real[a] - re;
                    imag[b] = imag[a] - im;
                    real[a] += re;
                    imag[a] += im;
                }
            }
            width *= 2;
        }
    }
}

fn validate_pcm(pcm: &[f32]) -> Result<(), FrontendError> {
    if pcm.len() < 2 * HOP_SIZE {
        return Err(FrontendError::TooShort);
    }
    if pcm.len() > MAX_SAMPLES {
        return Err(FrontendError::TooLong);
    }
    if pcm.iter().any(|x| !x.is_finite()) {
        return Err(FrontendError::NonFiniteInput);
    }
    Ok(())
}

pub fn deterministic_dither(samples: usize) -> Result<Vec<f32>, FrontendError> {
    if samples < 2 * HOP_SIZE {
        return Err(FrontendError::TooShort);
    }
    if samples > MAX_SAMPLES {
        return Err(FrontendError::TooLong);
    }
    let mut rng = Mt19937::new(samples as u32);
    let mut noise: Vec<f32> = (0..samples).map(|_| rng.uniform()).collect();
    for block in noise.chunks_exact_mut(16) {
        normal_block(block);
    }
    if !samples.is_multiple_of(16) {
        let tail = &mut noise[samples - 16..];
        for value in tail.iter_mut() {
            *value = rng.uniform();
        }
        normal_block(tail);
    }
    Ok(noise)
}

fn normal_block(block: &mut [f32]) {
    for i in 0..8 {
        let radius = (-2.0 * (1.0 - block[i]).ln()).sqrt();
        let angle = std::f32::consts::TAU * block[i + 8];
        block[i] = radius * angle.cos();
        block[i + 8] = radius * angle.sin();
    }
}

struct Mt19937 {
    state: [u32; 624],
    next: usize,
}

impl Mt19937 {
    fn new(seed: u32) -> Self {
        let mut state = [0u32; 624];
        state[0] = seed;
        for i in 1..state.len() {
            let previous = state[i - 1];
            state[i] = 1_812_433_253u32
                .wrapping_mul(previous ^ (previous >> 30))
                .wrapping_add(i as u32);
        }
        Self { state, next: 624 }
    }

    fn uniform(&mut self) -> f32 {
        if self.next == self.state.len() {
            for i in 0..self.state.len() {
                let joined =
                    (self.state[i] & 0x8000_0000) | (self.state[(i + 1) % 624] & 0x7fff_ffff);
                self.state[i] = self.state[(i + 397) % 624]
                    ^ (joined >> 1)
                    ^ if joined & 1 == 0 { 0 } else { 0x9908_b0df };
            }
            self.next = 0;
        }
        let mut value = self.state[self.next];
        self.next += 1;
        value ^= value >> 11;
        value ^= (value << 7) & 0x9d2c_5680;
        value ^= (value << 15) & 0xefc6_0000;
        value ^= value >> 18;
        (value & 0xff_ffff) as f32 / 16_777_216.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frontend() -> Frontend {
        Frontend::new(
            &vec![1.0; WINDOW_SIZE],
            &vec![1.0; MEL_BINS * FREQUENCY_BINS],
        )
        .unwrap()
    }

    #[test]
    fn last_frame_is_masked_and_normalization_uses_sample_variance() {
        let pcm: Vec<f32> = (0..3200)
            .map(|i| (i as f32 * 0.2).sin() * (1.0 + i as f32 / 100.0))
            .collect();
        let features = frontend()
            .process_with_dither(&pcm, &vec![0.0; pcm.len()])
            .unwrap();
        assert_eq!((features.frames, features.valid_frames), (21, 20));
        assert!(features.data[20 * MEL_BINS..].iter().all(|&x| x == 0.0));
        let channel: Vec<f32> = features
            .data
            .chunks_exact(MEL_BINS)
            .take(20)
            .map(|x| x[0])
            .collect();
        assert!(channel.iter().sum::<f32>().abs() < 1e-4);
        assert!((channel.iter().map(|x| x * x).sum::<f32>() / 19.0 - 1.0).abs() < 1e-4);
        assert_eq!(features.attention_mask()[20], 0);
    }

    #[test]
    fn short_input_rejected_instead_of_original_nan() {
        assert!(matches!(
            frontend().process(&vec![0.0; 319]),
            Err(FrontendError::TooShort)
        ));
    }

    #[test]
    fn dither_is_length_seeded_and_covers_non_multiple_of_sixteen() {
        assert_eq!(deterministic_dither(320), deterministic_dither(320));
        let a = deterministic_dither(320).unwrap();
        let b = deterministic_dither(321).unwrap();
        assert_ne!(&a[..16], &b[..16]);
        assert!(b.iter().all(|x| x.is_finite()));
    }
}

#[cfg(test)]
#[path = "frontend/lock_tests.rs"]
mod lock_tests;
