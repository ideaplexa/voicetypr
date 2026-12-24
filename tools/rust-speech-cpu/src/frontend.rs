use rayon::prelude::*;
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
    stage_roots: Vec<Complex>,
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
        let mut stage_roots = zeros::<Complex>(size - 1)?;
        let mut at = 0;
        let mut width = 2;
        loop {
            let half = width / 2;
            let root_stride = size / width;
            for j in 0..half {
                stage_roots[at] = roots[j * root_stride];
                at += 1;
            }
            if width == size {
                break;
            }
            width *= 2;
        }
        Ok(Self {
            reverse,
            stage_roots,
        })
    }

    fn transform(&self, values: &mut [Complex]) {
        let size = self.reverse.len();
        for (i, &j) in self.reverse.iter().enumerate() {
            if i < j {
                values.swap(i, j);
            }
        }
        let mut roots_at = 0;
        let mut width = 2;
        loop {
            let half = width / 2;
            let roots = &self.stage_roots[roots_at..roots_at + half];
            for block in values.chunks_exact_mut(width) {
                for (j, &root) in roots.iter().enumerate() {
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
            roots_at += half;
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
    preemphasized: Vec<f32>,
}

const PARALLEL_FRAME_THRESHOLD: usize = 32;

struct FrameContext<'a> {
    config: Config,
    window: &'a [f32],
    filterbank: &'a [f32],
    filter_spans: &'a [(usize, usize)],
    fft: &'a FftPlan,
    samples: &'a [f32],
    bins: usize,
}

fn prepare_spectrum(spectrum: &mut [Complex], window_start: usize, window_size: usize) {
    let window_end = window_start + window_size;
    spectrum[..window_start].fill(Complex::default());
    spectrum[window_end..].fill(Complex::default());
    for value in &mut spectrum[window_start..window_end] {
        value.im = 0.0;
    }
}

fn padded_source_index(
    mode: ReferenceMode,
    samples_len: usize,
    signal_start: usize,
    padded_index: usize,
) -> Option<usize> {
    match padded_index.checked_sub(signal_start) {
        Some(i) if i < samples_len => Some(i),
        Some(i) if mode == ReferenceMode::Nemo240 => {
            Some((samples_len - 1) - (i - (samples_len - 1)))
        }
        None if mode == ReferenceMode::Nemo240 => Some(signal_start - padded_index),
        _ => None,
    }
}

impl FrameContext<'_> {
    fn frame_power(&self, frame: usize, spectrum: &mut [Complex], power: &mut [f32]) {
        let config = self.config;
        prepare_spectrum(
            spectrum,
            (config.fft_size - config.window_size) / 2,
            config.window_size,
        );
        let window_start = (config.fft_size - config.window_size) / 2;
        let signal_start = config.fft_size / 2;
        let offset = frame * config.hop_size;
        let padded_start = offset + window_start;
        let interior = padded_start.checked_sub(signal_start).and_then(|first| {
            (first <= self.samples.len() && self.samples.len() - first >= self.window.len())
                .then_some(first)
        });
        if let Some(first) = interior {
            let window_end = first + self.window.len();
            for ((slot, &sample), &window) in spectrum
                [window_start..window_start + self.window.len()]
                .iter_mut()
                .zip(&self.samples[first..window_end])
                .zip(self.window)
            {
                slot.re = sample * window;
            }
        } else {
            for (j, &window) in self.window.iter().enumerate() {
                let padded_index = padded_start + j;
                let value = padded_source_index(
                    config.mode,
                    self.samples.len(),
                    signal_start,
                    padded_index,
                )
                .map_or(0.0, |i| self.samples[i]);
                spectrum[window_start + j].re = value * window;
            }
        }
        self.fft.transform(spectrum);
        for (power, bin) in power.iter_mut().zip(&*spectrum) {
            *power = bin.re * bin.re + bin.im * bin.im;
        }
    }

    fn extract_frame(
        &self,
        frame: usize,
        row: &mut [f32],
        spectrum: &mut [Complex],
        power: &mut [f32],
    ) -> Result<(), Error> {
        let config = self.config;
        self.frame_power(frame, spectrum, power);
        if power.iter().any(|x| !x.is_finite()) {
            return Err(Error::NonFiniteOutput);
        }
        for (mel, output) in row.iter_mut().enumerate() {
            let (first, end) = self.filter_spans[mel];
            let filter = &self.filterbank[mel * power.len()..][first..end];
            let energy: f64 = filter
                .iter()
                .zip(&power[first..end])
                .map(|(&weight, &power)| f64::from(weight) * f64::from(power))
                .sum();
            let value = (energy + f64::from(config.log_epsilon)).ln() as f32;
            if !value.is_finite() {
                return Err(Error::NonFiniteOutput);
            }
            *output = value;
        }
        Ok(())
    }

    fn extract_parallel(&self, raw_frames: usize, rows: &mut [f32]) -> Result<(), Error> {
        type Scratch = Option<(Vec<Complex>, Vec<f32>)>;

        let lanes = rayon::current_num_threads().max(1);
        let chunk_rows = raw_frames.div_ceil(lanes.saturating_mul(4)).max(1);
        let chunk_len = chunk_rows * self.config.mel_bins;
        rows.par_chunks_mut(chunk_len)
            .enumerate()
            .try_for_each_init(
                || -> Scratch { None },
                |scratch, (chunk_index, chunk)| {
                    if scratch.is_none() {
                        *scratch = Some((zeros(self.config.fft_size)?, zeros(self.bins)?));
                    }
                    let (spectrum, power) = scratch.as_mut().expect("worker scratch");
                    let first_frame = chunk_index * chunk_rows;
                    for (index, row) in chunk.chunks_exact_mut(self.config.mel_bins).enumerate() {
                        self.extract_frame(first_frame + index, row, spectrum, power)?;
                    }
                    Ok(())
                },
            )
    }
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
            preemphasized: Vec::new(),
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
        self.prepare_preemphasized(samples)?;
        let mut data = zeros(
            padded_frames
                .checked_mul(config.mel_bins)
                .ok_or(Error::SizeOverflow)?,
        )?;
        let context = FrameContext {
            config,
            window: &self.window,
            filterbank: &self.filterbank,
            filter_spans: &self.filter_spans,
            fft: &self.fft,
            samples: &self.preemphasized,
            bins: self.power.len(),
        };
        let raw_len = raw_frames * config.mel_bins;
        if raw_frames >= PARALLEL_FRAME_THRESHOLD {
            context.extract_parallel(raw_frames, &mut data[..raw_len])?;
        } else {
            for (frame, row) in data[..raw_len]
                .chunks_exact_mut(config.mel_bins)
                .enumerate()
            {
                context.extract_frame(frame, row, &mut self.spectrum, &mut self.power)?;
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

    fn prepare_preemphasized(&mut self, samples: &[f32]) -> Result<(), Error> {
        if self.preemphasized.capacity() < samples.len() {
            let additional = samples.len() - self.preemphasized.len();
            self.preemphasized
                .try_reserve_exact(additional)
                .map_err(|_| Error::AllocationFailed)?;
        }
        self.preemphasized.resize(samples.len(), 0.0);
        let mut previous = 0.0;
        for (&sample, output) in samples.iter().zip(&mut self.preemphasized) {
            *output = sample - self.config.preemphasis * previous;
            previous = sample;
        }
        Ok(())
    }

    #[cfg(test)]
    fn frame_power(&mut self, samples: &[f32], frame: usize) {
        self.prepare_preemphasized(samples).unwrap();
        let context = FrameContext {
            config: self.config,
            window: &self.window,
            filterbank: &self.filterbank,
            filter_spans: &self.filter_spans,
            fft: &self.fft,
            samples: &self.preemphasized,
            bins: self.power.len(),
        };
        context.frame_power(frame, &mut self.spectrum, &mut self.power);
    }
}

const NORMALIZATION_STACK_MELS: usize = 256;

fn normalize(data: &mut [f32], config: Config, count: usize) -> Result<(), Error> {
    if config.mel_bins <= NORMALIZATION_STACK_MELS {
        let mut storage = [0.0; NORMALIZATION_STACK_MELS * 5];
        return normalize_row_major(data, config, count, &mut storage);
    }
    let len = config.mel_bins.checked_mul(5).ok_or(Error::SizeOverflow)?;
    let mut storage = zeros(len)?;
    normalize_row_major(data, config, count, &mut storage)
}

fn normalize_row_major(
    data: &mut [f32],
    config: Config,
    count: usize,
    storage: &mut [f64],
) -> Result<(), Error> {
    let mel_bins = config.mel_bins;
    let (reference, rest) = storage.split_at_mut(mel_bins);
    let (centered_sum, rest) = rest.split_at_mut(mel_bins);
    let (squares, rest) = rest.split_at_mut(mel_bins);
    let (mean, rest) = rest.split_at_mut(mel_bins);
    let (denominator, _) = rest.split_at_mut(mel_bins);

    for mel in 0..mel_bins {
        reference[mel] = f64::from(data[mel]);
    }
    for row in data.chunks_exact(mel_bins).take(count) {
        for mel in 0..mel_bins {
            centered_sum[mel] += f64::from(row[mel]) - reference[mel];
        }
    }
    for mel in 0..mel_bins {
        mean[mel] = reference[mel] + centered_sum[mel] / count as f64;
    }
    for row in data.chunks_exact(mel_bins).take(count) {
        for mel in 0..mel_bins {
            let delta = f64::from(row[mel]) - mean[mel];
            squares[mel] += delta * delta;
        }
    }
    for mel in 0..mel_bins {
        denominator[mel] =
            (squares[mel] / (count - 1) as f64).sqrt() + f64::from(config.normalization_epsilon);
    }
    for row in data.chunks_exact_mut(mel_bins) {
        for mel in 0..mel_bins {
            row[mel] = ((f64::from(row[mel]) - mean[mel]) / denominator[mel]) as f32;
            if !row[mel].is_finite() {
                return Err(Error::NonFiniteOutput);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "frontend/scalar_reference.rs"]
mod scalar_reference;

#[cfg(test)]
#[path = "frontend/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "frontend/bit_exact_tests.rs"]
mod bit_exact_tests;

#[cfg(test)]
#[path = "frontend/lock_tests.rs"]
mod lock_tests;
