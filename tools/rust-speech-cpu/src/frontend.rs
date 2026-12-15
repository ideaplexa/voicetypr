use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReferenceMode {
    GgmlPinned,
    #[cfg(test)]
    NemoMasked,
    Nemo240,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Config {
    pub mode: ReferenceMode,
    pub fft_size: usize,
    pub window_size: usize,
    pub hop_size: usize,
    pub mel_bins: usize,
    pub preemphasis: f32,
    pub log_epsilon: f32,
    pub normalization_epsilon: f32,
    pub pad_to_multiple: usize,
    pub pad_value: f32,
}

impl Config {
    pub fn parakeet(mode: ReferenceMode) -> Self {
        Self {
            mode,
            fft_size: 512,
            window_size: 400,
            hop_size: 160,
            mel_bins: 128,
            preemphasis: 0.97,
            log_epsilon: 2.0_f32.powi(-24),
            normalization_epsilon: 1e-5,
            pad_to_multiple: 1,
            pad_value: 0.0,
        }
    }

    fn validate(self) -> Result<(), Error> {
        if self.fft_size < 2
            || !self.fft_size.is_power_of_two()
            || self.window_size == 0
            || self.window_size > self.fft_size
            || self.hop_size == 0
            || self.mel_bins == 0
            || !self.preemphasis.is_finite()
            || !(0.0..=1.0).contains(&self.preemphasis)
            || !self.log_epsilon.is_finite()
            || self.log_epsilon <= 0.0
            || !self.normalization_epsilon.is_finite()
            || self.normalization_epsilon <= 0.0
            || self.pad_to_multiple == 0
            || !self.pad_value.is_finite()
            || (self.mode == ReferenceMode::GgmlPinned
                && (self.pad_to_multiple != 1 || self.pad_value != 0.0))
        {
            return Err(Error::InvalidConfig);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidConfig,
    InvalidWindow,
    InvalidFilterbank,
    EmptyInput,
    TooShort,
    ReflectPaddingTooShort,
    NonFiniteInput,
    NonFiniteOutput,
    SizeOverflow,
    AllocationFailed,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidConfig => "invalid frontend configuration",
            Self::InvalidWindow => "invalid supplied window",
            Self::InvalidFilterbank => "invalid supplied filterbank",
            Self::EmptyInput => "empty frontend input",
            Self::TooShort => "frontend input needs at least two normalization frames",
            Self::ReflectPaddingTooShort => "frontend reflect padding must be shorter than input",
            Self::NonFiniteInput => "nonfinite frontend input",
            Self::NonFiniteOutput => "nonfinite frontend calculation",
            Self::SizeOverflow => "frontend dimensions exceed addressable size",
            Self::AllocationFailed => "frontend allocation failed",
        })
    }
}

impl std::error::Error for Error {}

#[derive(Debug)]
pub struct Features {
    pub data: Vec<f32>,
    #[cfg(test)]
    pub raw_frames: usize,
    #[cfg(test)]
    pub normalization_frames: usize,
    pub valid_frames: usize,
    pub padded_frames: usize,
}

#[derive(Clone, Copy, Default)]
struct Complex {
    re: f32,
    im: f32,
}

struct FftPlan {
    reverse: Vec<usize>,
    roots: Vec<Complex>,
}

fn zeros<T: Clone + Default>(len: usize) -> Result<Vec<T>, Error> {
    len.checked_mul(std::mem::size_of::<T>())
        .filter(|bytes| *bytes <= isize::MAX as usize)
        .ok_or(Error::SizeOverflow)?;
    let mut data = Vec::new();
    data.try_reserve_exact(len)
        .map_err(|_| Error::AllocationFailed)?;
    data.resize(len, T::default());
    Ok(data)
}

impl FftPlan {
    fn new(size: usize) -> Result<Self, Error> {
        if size < 2 || !size.is_power_of_two() {
            return Err(Error::InvalidConfig);
        }
        let mut reverse = zeros(size)?;
        let mut roots = zeros::<Complex>(size / 2)?;
        for (i, slot) in reverse.iter_mut().enumerate() {
            *slot = i.reverse_bits() >> (usize::BITS - size.trailing_zeros());
        }
        for (i, root) in roots.iter_mut().enumerate() {
            let angle = -std::f64::consts::TAU * i as f64 / size as f64;
            *root = Complex {
                re: crate::math::cos(angle) as f32,
                im: crate::math::sin(angle) as f32,
            };
        }
        Ok(Self { reverse, roots })
    }

    fn transform(&self, values: &mut [Complex]) {
        let size = self.reverse.len();
        for (i, &j) in self.reverse.iter().enumerate() {
            if i < j {
                values.swap(i, j);
            }
        }
        let mut width = 2;
        loop {
            let half = width / 2;
            let root_stride = size / width;
            for block in values.chunks_exact_mut(width) {
                for j in 0..half {
                    let root = self.roots[j * root_stride];
                    let a = block[j];
                    let b = block[j + half];
                    let re = b.re * root.re - b.im * root.im;
                    let im = b.re * root.im + b.im * root.re;
                    block[j] = Complex {
                        re: a.re + re,
                        im: a.im + im,
                    };
                    block[j + half] = Complex {
                        re: a.re - re,
                        im: a.im - im,
                    };
                }
            }
            if width == size {
                break;
            }
            width *= 2;
        }
    }
}

pub struct Frontend {
    config: Config,
    window: Vec<f32>,
    filterbank: Vec<f32>,
    filter_spans: Vec<(usize, usize)>,
    fft: FftPlan,
    spectrum: Vec<Complex>,
    power: Vec<f32>,
}

impl Frontend {
    pub fn new(config: Config, window: &[f32], filterbank: &[f32]) -> Result<Self, Error> {
        config.validate()?;
        let bins = config.fft_size / 2 + 1;
        let filter_len = config
            .mel_bins
            .checked_mul(bins)
            .ok_or(Error::SizeOverflow)?;
        if window.len() != config.window_size || window.iter().any(|x| !x.is_finite()) {
            return Err(Error::InvalidWindow);
        }
        if filterbank.len() != filter_len || filterbank.iter().any(|x| !x.is_finite() || *x < 0.0) {
            return Err(Error::InvalidFilterbank);
        }
        let mut owned_window = zeros(window.len())?;
        owned_window.copy_from_slice(window);
        let mut owned_filters = zeros(filter_len)?;
        owned_filters.copy_from_slice(filterbank);
        let filter_spans = owned_filters
            .chunks_exact(bins)
            .map(|filter| {
                let first = filter.iter().position(|&w| w != 0.0).unwrap_or(0);
                let end = filter.iter().rposition(|&w| w != 0.0).map_or(0, |i| i + 1);
                (first, end)
            })
            .collect();
        Ok(Self {
            config,
            window: owned_window,
            filterbank: owned_filters,
            filter_spans,
            fft: FftPlan::new(config.fft_size)?,
            spectrum: zeros(config.fft_size)?,
            power: zeros(bins)?,
        })
    }

    pub fn process(&mut self, samples: &[f32]) -> Result<Features, Error> {
        if samples.is_empty() {
            return Err(Error::EmptyInput);
        }
        if samples.iter().any(|x| !x.is_finite()) {
            return Err(Error::NonFiniteInput);
        }
        let config = self.config;
        let complete_hops = samples.len() / config.hop_size;
        let raw_frames = complete_hops.checked_add(1).ok_or(Error::SizeOverflow)?;
        if config.mode == ReferenceMode::Nemo240 && samples.len() <= config.fft_size / 2 {
            return Err(Error::ReflectPaddingTooShort);
        }
        let normalization_frames = match config.mode {
            ReferenceMode::GgmlPinned => complete_hops,
            #[cfg(test)]
            ReferenceMode::NemoMasked => complete_hops,
            ReferenceMode::Nemo240 => raw_frames,
        };
        if normalization_frames < 2 {
            return Err(Error::TooShort);
        }
        samples
            .len()
            .checked_add(config.fft_size)
            .ok_or(Error::SizeOverflow)?;
        let padded_frames = raw_frames
            .checked_add(config.pad_to_multiple - 1)
            .ok_or(Error::SizeOverflow)?
            / config.pad_to_multiple
            * config.pad_to_multiple;
        let valid_frames = match config.mode {
            ReferenceMode::GgmlPinned | ReferenceMode::Nemo240 => raw_frames,
            #[cfg(test)]
            ReferenceMode::NemoMasked => normalization_frames,
        };
        let mut data = zeros(
            padded_frames
                .checked_mul(config.mel_bins)
                .ok_or(Error::SizeOverflow)?,
        )?;
        for frame in 0..raw_frames {
            self.frame_power(samples, frame);
            if self.power.iter().any(|x| !x.is_finite()) {
                return Err(Error::NonFiniteOutput);
            }
            for mel in 0..config.mel_bins {
                let (first, end) = self.filter_spans[mel];
                let filter = &self.filterbank[mel * self.power.len()..][first..end];
                let energy: f64 = filter
                    .iter()
                    .zip(&self.power[first..end])
                    .map(|(&weight, &power)| f64::from(weight) * f64::from(power))
                    .sum();
                let value = (energy + f64::from(config.log_epsilon)).ln() as f32;
                if !value.is_finite() {
                    return Err(Error::NonFiniteOutput);
                }
                data[frame * config.mel_bins + mel] = value;
            }
        }
        normalize(
            &mut data[..raw_frames * config.mel_bins],
            config,
            normalization_frames,
        )?;
        if config.mode != ReferenceMode::GgmlPinned {
            data[valid_frames * config.mel_bins..].fill(config.pad_value);
        }
        Ok(Features {
            data,
            #[cfg(test)]
            raw_frames,
            #[cfg(test)]
            normalization_frames,
            valid_frames,
            padded_frames,
        })
    }

    fn frame_power(&mut self, samples: &[f32], frame: usize) {
        let config = self.config;
        self.spectrum.fill(Complex::default());
        let window_start = (config.fft_size - config.window_size) / 2;
        let signal_start = config.fft_size / 2;
        let offset = frame * config.hop_size;
        for (j, &window) in self.window.iter().enumerate() {
            let padded_index = offset + window_start + j;
            let sample_index = match padded_index.checked_sub(signal_start) {
                Some(i) if i < samples.len() => Some(i),
                Some(i) if config.mode == ReferenceMode::Nemo240 => {
                    Some((samples.len() - 1) - (i - (samples.len() - 1)))
                }
                None if config.mode == ReferenceMode::Nemo240 => Some(signal_start - padded_index),
                _ => None,
            };
            let value = match sample_index {
                Some(i) => {
                    let previous = if i == 0 { 0.0 } else { samples[i - 1] };
                    samples[i] - config.preemphasis * previous
                }
                _ => 0.0,
            };
            self.spectrum[window_start + j].re = value * window;
        }
        self.fft.transform(&mut self.spectrum);
        for (power, bin) in self.power.iter_mut().zip(&self.spectrum) {
            *power = bin.re * bin.re + bin.im * bin.im;
        }
    }
}

fn normalize(data: &mut [f32], config: Config, count: usize) -> Result<(), Error> {
    for mel in 0..config.mel_bins {
        let reference = f64::from(data[mel]);
        let centered_sum: f64 = (0..count)
            .map(|frame| f64::from(data[frame * config.mel_bins + mel]) - reference)
            .sum();
        let mean = reference + centered_sum / count as f64;
        let squares: f64 = (0..count)
            .map(|frame| {
                let delta = f64::from(data[frame * config.mel_bins + mel]) - mean;
                delta * delta
            })
            .sum();
        let denominator =
            (squares / (count - 1) as f64).sqrt() + f64::from(config.normalization_epsilon);
        for row in data.chunks_exact_mut(config.mel_bins) {
            row[mel] = ((f64::from(row[mel]) - mean) / denominator) as f32;
            if !row[mel].is_finite() {
                return Err(Error::NonFiniteOutput);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny(mode: ReferenceMode) -> Config {
        Config {
            mode,
            fft_size: 4,
            window_size: 2,
            hop_size: 1,
            mel_bins: 3,
            preemphasis: 0.0,
            log_epsilon: 1.0,
            normalization_epsilon: 1e-5,
            pad_to_multiple: 1,
            pad_value: 0.0,
        }
    }

    fn identity_filters() -> [f32; 9] {
        [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]
    }

    fn close(actual: f64, expected: f64, tolerance: f64) {
        assert!(
            (actual - expected).abs() <= tolerance,
            "actual={actual}, expected={expected}, tolerance={tolerance}"
        );
    }

    fn dft(input: &[(f64, f64)]) -> Vec<(f64, f64)> {
        (0..input.len())
            .map(|k| {
                input.iter().enumerate().fold((0.0, 0.0), |sum, (n, x)| {
                    let angle = -std::f64::consts::TAU * (k * n) as f64 / input.len() as f64;
                    (
                        sum.0 + x.0 * angle.cos() - x.1 * angle.sin(),
                        sum.1 + x.0 * angle.sin() + x.1 * angle.cos(),
                    )
                })
            })
            .collect()
    }

    #[test]
    fn radix_two_matches_independent_complex_dft_through_512() {
        for size in [2, 4, 8, 16, 32, 64, 128, 256, 512] {
            let mut values: Vec<Complex> = (0..size)
                .map(|i| Complex {
                    re: ((i * 19 % 31) as f32 - 15.0) / 16.0,
                    im: ((i * 7 % 13) as f32 - 6.0) / 8.0,
                })
                .collect();
            let expected = dft(&values
                .iter()
                .map(|x| (f64::from(x.re), f64::from(x.im)))
                .collect::<Vec<_>>());
            FftPlan::new(size).unwrap().transform(&mut values);
            for (actual, expected) in values.iter().zip(expected) {
                close(f64::from(actual.re), expected.0, 3e-4);
                close(f64::from(actual.im), expected.1, 3e-4);
            }
        }
    }

    #[test]
    fn real_fft_dc_nyquist_and_impulse_are_unscaled() {
        let plan = FftPlan::new(8).unwrap();
        for (input, expected) in [
            ([1.0; 8], [8.0, 0.0, 0.0, 0.0, 0.0]),
            (
                [1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0],
                [0.0, 0.0, 0.0, 0.0, 8.0],
            ),
            ([1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], [1.0; 5]),
        ] {
            let mut values = input.map(|re| Complex { re, im: 0.0 });
            plan.transform(&mut values);
            for (bin, expected) in values.iter().zip(expected) {
                close(f64::from(bin.re), expected, 1e-6);
                close(f64::from(bin.im), 0.0, 1e-6);
            }
        }
    }

    #[test]
    fn centered_zero_padding_matches_hand_calculated_stft() {
        let mut frontend = Frontend::new(
            tiny(ReferenceMode::GgmlPinned),
            &[1.0, 1.0],
            &identity_filters(),
        )
        .unwrap();
        for (frame, expected) in [
            [1.0, 1.0, 1.0],
            [9.0, 5.0, 1.0],
            [25.0, 13.0, 1.0],
            [49.0, 25.0, 1.0],
            [16.0, 16.0, 16.0],
        ]
        .iter()
        .enumerate()
        {
            frontend.frame_power(&[1.0, 2.0, 3.0, 4.0], frame);
            for (actual, expected) in frontend.power.iter().zip(expected) {
                close(f64::from(*actual), *expected, 1e-6);
            }
        }
    }

    #[test]
    fn preemphasis_precedes_padding_and_keeps_first_sample() {
        let mut config = tiny(ReferenceMode::GgmlPinned);
        config.preemphasis = 0.5;
        let mut frontend = Frontend::new(config, &[1.0, 1.0], &identity_filters()).unwrap();
        frontend.frame_power(&[2.0, 3.0, 5.0, 7.0], 0);
        assert_eq!(frontend.power, [4.0; 3]);
        frontend.frame_power(&[2.0, 3.0, 5.0, 7.0], 1);
        assert_eq!(frontend.power, [16.0, 8.0, 0.0]);
        frontend.frame_power(&[2.0, 3.0, 5.0, 7.0], 4);
        assert_eq!(frontend.power, [20.25; 3]);
    }

    #[test]
    fn normalization_uses_sample_variance_and_epsilon_outside_sqrt() {
        let mut config = tiny(ReferenceMode::GgmlPinned);
        config.mel_bins = 1;
        config.normalization_epsilon = 0.5;
        let mut values = [1.0, 2.0, 3.0];
        normalize(&mut values, config, 2).unwrap();
        let denominator = 0.5_f64.sqrt() + 0.5;
        for (actual, numerator) in values.iter().zip([-0.5, 0.5, 1.5]) {
            close(f64::from(*actual), numerator / denominator, 1e-7);
        }
    }

    #[test]
    fn hand_calculated_log_mel_is_frame_major_with_extra_frame_normalized() {
        let config = tiny(ReferenceMode::GgmlPinned);
        let mut frontend = Frontend::new(config, &[1.0, 1.0], &identity_filters()).unwrap();
        let result = frontend.process(&[1.0, 2.0, 3.0, 4.0]).unwrap();
        let energies = [
            [1.0_f64, 1.0, 1.0],
            [9.0, 5.0, 1.0],
            [25.0, 13.0, 1.0],
            [49.0, 25.0, 1.0],
            [16.0, 16.0, 16.0],
        ];
        for mel in 0..3 {
            let logs: Vec<f64> = energies
                .iter()
                .map(|x| f64::from((x[mel] + 1.0).ln() as f32))
                .collect();
            let mean = logs[..4].iter().sum::<f64>() / 4.0;
            let std = (logs[..4].iter().map(|x| (x - mean).powi(2)).sum::<f64>() / 3.0).sqrt();
            for (frame, log) in logs.iter().enumerate() {
                close(
                    f64::from(result.data[frame * 3 + mel]),
                    (log - mean) / (std + f64::from(config.normalization_epsilon)),
                    0.02,
                );
            }
        }
        assert_eq!(result.normalization_frames, 4);
        assert_eq!(result.raw_frames, 5);
        assert_eq!(result.valid_frames, 5);
        assert_eq!(result.padded_frames, 5);
    }

    #[test]
    fn nonzero_filter_spans_match_dense_filterbank_bits() {
        let config = Config::parakeet(ReferenceMode::GgmlPinned);
        let window: Vec<f32> = (0..400)
            .map(|i| ((i * 7 % 13) as f32 + 1.0) / 14.0)
            .collect();
        let filters: Vec<f32> = (0..128 * 257_usize)
            .map(|i| {
                let (mel, bin) = (i / 257, i % 257);
                let center = mel * 2 + 1;
                match (mel, bin.abs_diff(center)) {
                    (5, _) => 0.0,
                    (_, 0) => 1.0 / (mel as f32 + 1.0),
                    (_, 1..=3) => 0.125 * (4 - bin.abs_diff(center)) as f32,
                    _ => 0.0,
                }
            })
            .collect();
        let samples: Vec<f32> = (0..3_201)
            .map(|i| ((i * 37 % 211) as f32 - 105.0) / 128.0)
            .collect();
        let mut sparse = Frontend::new(config, &window, &filters).unwrap();
        let mut dense = Frontend::new(config, &window, &filters).unwrap();
        assert_eq!(sparse.filter_spans[5], (0, 0));
        assert!(sparse.filter_spans.iter().skip(6).all(|&(a, b)| b - a <= 7));
        dense.filter_spans.fill((0, 257));
        let sparse = sparse.process(&samples).unwrap();
        let dense = dense.process(&samples).unwrap();
        assert!(sparse
            .data
            .iter()
            .map(|x| x.to_bits())
            .eq(dense.data.iter().map(|x| x.to_bits())));
    }

    #[test]
    fn independent_direct_dft_frontend_fixture_with_default_dimensions() {
        let config = Config::parakeet(ReferenceMode::GgmlPinned);
        let window: Vec<f32> = (0..400)
            .map(|i| (200.0 - (i as f32 - 199.5).abs()) / 200.0)
            .collect();
        let filters: Vec<f32> = (0..128 * 257)
            .map(|i| {
                if i % 257 == (i / 257 * 2 + 1) {
                    0.25
                } else {
                    0.0
                }
            })
            .collect();
        let samples: Vec<f32> = (0..701)
            .map(|i| ((i * 43 % 127) as f32 - 63.0) / 64.0)
            .collect();
        let mut frontend = Frontend::new(config, &window, &filters).unwrap();
        let actual = frontend.process(&samples).unwrap();
        let mut expected = vec![0.0_f64; actual.raw_frames * 128];
        for frame in 0..actual.raw_frames {
            let input: Vec<(f64, f64)> = (0..512)
                .map(|k| {
                    let source = (frame * 160 + k) as isize - 256;
                    if !(56..456).contains(&k) || source < 0 || source >= samples.len() as isize {
                        return (0.0, 0.0);
                    }
                    let source = source as usize;
                    let previous = if source == 0 {
                        0.0
                    } else {
                        samples[source - 1]
                    };
                    (
                        f64::from(
                            (samples[source] - config.preemphasis * previous) * window[k - 56],
                        ),
                        0.0,
                    )
                })
                .collect();
            let spectrum = dft(&input);
            for mel in 0..128 {
                let bin = spectrum[mel * 2 + 1];
                expected[frame * 128 + mel] = f64::from(
                    ((bin.0 * bin.0 + bin.1 * bin.1) * 0.25 + f64::from(config.log_epsilon)).ln()
                        as f32,
                );
            }
        }
        for mel in 0..128 {
            let mean = (0..4).map(|frame| expected[frame * 128 + mel]).sum::<f64>() / 4.0;
            let std = ((0..4)
                .map(|frame| (expected[frame * 128 + mel] - mean).powi(2))
                .sum::<f64>()
                / 3.0)
                .sqrt();
            for frame in 0..5 {
                let normalized = (expected[frame * 128 + mel] - mean)
                    / (std + f64::from(config.normalization_epsilon));
                close(f64::from(actual.data[frame * 128 + mel]), normalized, 2e-3);
            }
        }
    }

    #[test]
    fn nemo_masks_extra_frame_and_pads_after_normalization() {
        let mut config = tiny(ReferenceMode::NemoMasked);
        config.pad_to_multiple = 4;
        config.pad_value = -7.0;
        let result = Frontend::new(config, &[1.0, 1.0], &identity_filters())
            .unwrap()
            .process(&[1.0, 2.0, 3.0, 4.0])
            .unwrap();
        let ggml = Frontend::new(
            tiny(ReferenceMode::GgmlPinned),
            &[1.0, 1.0],
            &identity_filters(),
        )
        .unwrap()
        .process(&[1.0, 2.0, 3.0, 4.0])
        .unwrap();
        assert_eq!(&result.data[..12], &ggml.data[..12]);
        assert_eq!(&result.data[12..], &[-7.0; 12]);
        assert_eq!(
            (result.raw_frames, result.valid_frames, result.padded_frames),
            (5, 4, 8)
        );
    }

    #[test]
    fn nemo240_reflects_preemphasized_signal_without_repeating_edge() {
        let mut config = tiny(ReferenceMode::Nemo240);
        config.window_size = 4;
        let mut frontend = Frontend::new(config, &[1.0; 4], &identity_filters()).unwrap();
        frontend.frame_power(&[1.0, 2.0, 3.0, 4.0], 0);
        assert_eq!(frontend.power, [64.0, 4.0, 0.0]);
        frontend.frame_power(&[1.0, 2.0, 3.0, 4.0], 4);
        assert_eq!(frontend.power, [144.0, 4.0, 0.0]);
        config.preemphasis = 0.5;
        let mut frontend = Frontend::new(config, &[1.0; 4], &identity_filters()).unwrap();
        frontend.frame_power(&[1.0, 2.0, 3.0, 4.0], 0);
        assert_eq!(frontend.power, [36.0, 1.0, 0.0]);
        frontend.frame_power(&[1.0, 2.0, 3.0, 4.0], 4);
        assert_eq!(frontend.power, [64.0, 1.0, 0.0]);
    }

    #[test]
    fn nemo240_normalizes_all_raw_frames_then_pads() {
        let config = Config {
            pad_to_multiple: 4,
            pad_value: -7.0,
            ..tiny(ReferenceMode::Nemo240)
        };
        let result = Frontend::new(config, &[1.0; 2], &identity_filters())
            .unwrap()
            .process(&[1.0, 2.0, 3.0, 4.0])
            .unwrap();
        let energies = [
            [9.0_f64, 5.0, 1.0],
            [9.0, 5.0, 1.0],
            [25.0, 13.0, 1.0],
            [49.0, 25.0, 1.0],
            [49.0, 25.0, 1.0],
        ];
        for mel in 0..3 {
            let logs = energies.map(|row| f64::from((row[mel] + 1.0).ln() as f32));
            let mean = logs.iter().sum::<f64>() / 5.0;
            let std = (logs.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / 4.0).sqrt();
            for (frame, value) in logs.iter().enumerate() {
                close(
                    f64::from(result.data[frame * 3 + mel]),
                    (value - mean) / (std + f64::from(config.normalization_epsilon)),
                    1e-6,
                );
            }
        }
        assert_eq!(result.raw_frames, 5);
        assert_eq!(result.normalization_frames, 5);
        assert_eq!(result.valid_frames, 5);
        assert_eq!(result.padded_frames, 8);
        assert_eq!(&result.data[15..], &[-7.0; 9]);
    }

    #[test]
    fn nemo240_short_reflect_and_normalization_bounds_are_explicit() {
        let config = Config::parakeet(ReferenceMode::Nemo240);
        let mut frontend = Frontend::new(config, &[1.0; 400], &vec![0.0; 128 * 257]).unwrap();
        assert_eq!(frontend.process(&[]).unwrap_err(), Error::EmptyInput);
        for length in [1, 159, 160, 255, 256] {
            assert_eq!(
                frontend.process(&vec![0.0; length]).unwrap_err(),
                Error::ReflectPaddingTooShort
            );
        }
        for length in [257, 319, 320] {
            let result = frontend.process(&vec![0.0; length]).unwrap();
            assert_eq!(result.raw_frames, length / 160 + 1);
            assert_eq!(result.normalization_frames, result.raw_frames);
            assert_eq!(result.valid_frames, result.raw_frames);
            assert!(result.data.iter().all(|x| *x == 0.0));
        }
        let config = Config {
            hop_size: 512,
            ..config
        };
        let mut frontend = Frontend::new(config, &[1.0; 400], &vec![0.0; 128 * 257]).unwrap();
        assert_eq!(frontend.process(&[0.0; 257]).unwrap_err(), Error::TooShort);
    }

    #[test]
    fn nemo240_sample_20480_boundary_counts_every_reflected_frame() {
        let config = Config::parakeet(ReferenceMode::Nemo240);
        let mut frontend = Frontend::new(config, &[1.0; 400], &vec![0.0; 128 * 257]).unwrap();
        for (length, expected_frames, expected_subsampled) in
            [(20479, 128, 16), (20480, 129, 17), (20481, 129, 17)]
        {
            let result = frontend.process(&vec![0.0; length]).unwrap();
            assert_eq!(result.raw_frames, expected_frames);
            assert_eq!(result.normalization_frames, expected_frames);
            assert_eq!(result.valid_frames, expected_frames);
            assert_eq!(result.valid_frames.div_ceil(8), expected_subsampled);
        }
    }

    #[test]
    fn sample_20480_boundary_exposes_extra_subsampled_frame_only_in_ggml() {
        for mode in [ReferenceMode::GgmlPinned, ReferenceMode::NemoMasked] {
            let config = Config::parakeet(mode);
            let mut frontend = Frontend::new(config, &[1.0; 400], &vec![0.0; 128 * 257]).unwrap();
            for length in [20479, 20480, 20481] {
                let result = frontend.process(&vec![0.0; length]).unwrap();
                assert_eq!(result.normalization_frames, length / 160);
                assert_eq!(result.raw_frames, length / 160 + 1);
                let expected = if mode == ReferenceMode::GgmlPinned && length >= 20480 {
                    17
                } else {
                    16
                };
                assert_eq!(result.valid_frames.div_ceil(8), expected);
            }
        }
    }

    #[test]
    fn silence_and_zero_energy_channels_are_finite_zero() {
        for mode in [ReferenceMode::GgmlPinned, ReferenceMode::NemoMasked] {
            let config = tiny(mode);
            for (samples, filters) in [
                ([0.0; 4], identity_filters()),
                ([1.0, -2.0, 3.0, -4.0], [0.0; 9]),
            ] {
                let result = Frontend::new(config, &[1.0, 1.0], &filters)
                    .unwrap()
                    .process(&samples)
                    .unwrap();
                assert!(result.data.iter().all(|x| *x == 0.0));
            }
        }
    }

    #[test]
    fn rejects_empty_short_nonfinite_and_overflowing_signal() {
        let mut frontend = Frontend::new(
            Config::parakeet(ReferenceMode::GgmlPinned),
            &[1.0; 400],
            &vec![1.0; 128 * 257],
        )
        .unwrap();
        assert_eq!(frontend.process(&[]).unwrap_err(), Error::EmptyInput);
        for length in [1, 159, 160, 255, 319] {
            assert_eq!(
                frontend.process(&vec![0.0; length]).unwrap_err(),
                Error::TooShort
            );
        }
        assert!(frontend.process(&[0.0; 320]).is_ok());
        for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(
                frontend.process(&[value; 320]).unwrap_err(),
                Error::NonFiniteInput
            );
        }
        assert_eq!(
            frontend.process(&[f32::MAX; 320]).unwrap_err(),
            Error::NonFiniteOutput
        );
    }

    #[test]
    fn rejects_invalid_configuration_and_supplied_coefficients() {
        let good = tiny(ReferenceMode::GgmlPinned);
        for config in [
            Config {
                fft_size: 3,
                ..good
            },
            Config {
                fft_size: 1,
                ..good
            },
            Config {
                window_size: 0,
                ..good
            },
            Config {
                window_size: 5,
                ..good
            },
            Config {
                hop_size: 0,
                ..good
            },
            Config {
                mel_bins: 0,
                ..good
            },
            Config {
                preemphasis: f32::NAN,
                ..good
            },
            Config {
                log_epsilon: 0.0,
                ..good
            },
            Config {
                normalization_epsilon: -1.0,
                ..good
            },
            Config {
                normalization_epsilon: f32::INFINITY,
                ..good
            },
            Config {
                pad_to_multiple: 0,
                ..good
            },
            Config {
                pad_to_multiple: 4,
                ..good
            },
            Config {
                pad_value: 1.0,
                ..good
            },
        ] {
            assert!(matches!(
                Frontend::new(config, &[1.0; 2], &identity_filters()),
                Err(Error::InvalidConfig)
            ));
        }
        for window in [&[1.0][..], &[1.0, f32::NAN], &[1.0, f32::INFINITY]] {
            assert!(matches!(
                Frontend::new(good, window, &identity_filters()),
                Err(Error::InvalidWindow)
            ));
        }
        assert!(matches!(
            Frontend::new(good, &[1.0; 2], &[1.0; 8]),
            Err(Error::InvalidFilterbank)
        ));
        for value in [-1.0, f32::NAN, f32::INFINITY] {
            let mut filters = identity_filters();
            filters[1] = value;
            assert!(matches!(
                Frontend::new(good, &[1.0; 2], &filters),
                Err(Error::InvalidFilterbank)
            ));
        }
        assert!(matches!(
            Frontend::new(
                Config {
                    mel_bins: usize::MAX,
                    ..good
                },
                &[1.0; 2],
                &[]
            ),
            Err(Error::SizeOverflow)
        ));
    }

    #[test]
    fn rejects_padding_size_overflow() {
        let config = Config {
            pad_to_multiple: usize::MAX,
            ..tiny(ReferenceMode::NemoMasked)
        };
        let mut frontend = Frontend::new(config, &[1.0; 2], &identity_filters()).unwrap();
        assert_eq!(
            frontend.process(&[1.0; 4]).unwrap_err(),
            Error::SizeOverflow
        );
    }

    #[test]
    fn plan_and_frame_scratch_are_reused_across_calls() {
        let mut frontend = Frontend::new(
            tiny(ReferenceMode::GgmlPinned),
            &[1.0; 2],
            &identity_filters(),
        )
        .unwrap();
        let pointers = (
            frontend.spectrum.as_ptr(),
            frontend.power.as_ptr(),
            frontend.fft.roots.as_ptr(),
            frontend.fft.reverse.as_ptr(),
        );
        let first = frontend.process(&[1.0, 2.0, 3.0, 4.0]).unwrap();
        frontend.process(&[-4.0, 3.0, -2.0, 1.0, 0.5]).unwrap();
        let third = frontend.process(&[1.0, 2.0, 3.0, 4.0]).unwrap();
        assert_eq!(first.data, third.data);
        assert_eq!(
            pointers,
            (
                frontend.spectrum.as_ptr(),
                frontend.power.as_ptr(),
                frontend.fft.roots.as_ptr(),
                frontend.fft.reverse.as_ptr()
            )
        );
    }
}
