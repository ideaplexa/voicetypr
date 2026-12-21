use super::{zeros, Config, Error, ReferenceMode};

#[derive(Clone, Copy, Default)]
struct Complex {
    re: f32,
    im: f32,
}

struct FftPlan {
    reverse: Vec<usize>,
    roots: Vec<Complex>,
}

impl FftPlan {
    fn new(size: usize) -> Result<Self, Error> {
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

pub(super) struct Features {
    pub(super) data: Vec<f32>,
    pub(super) raw_frames: usize,
    pub(super) normalization_frames: usize,
    pub(super) valid_frames: usize,
    pub(super) padded_frames: usize,
}

pub(super) fn process(
    config: Config,
    window: &[f32],
    filterbank: &[f32],
    samples: &[f32],
) -> Result<Features, Error> {
    let bins = config.fft_size / 2 + 1;
    let filter_spans: Vec<(usize, usize)> = filterbank
        .chunks_exact(bins)
        .map(|filter| {
            let first = filter.iter().position(|&w| w != 0.0).unwrap_or(0);
            let end = filter.iter().rposition(|&w| w != 0.0).map_or(0, |i| i + 1);
            (first, end)
        })
        .collect();
    let fft = FftPlan::new(config.fft_size)?;
    let mut spectrum = zeros(config.fft_size)?;
    let mut power = zeros(bins)?;

    let complete_hops = samples.len() / config.hop_size;
    let raw_frames = complete_hops.checked_add(1).ok_or(Error::SizeOverflow)?;
    let normalization_frames = match config.mode {
        ReferenceMode::GgmlPinned => complete_hops,
        ReferenceMode::NemoMasked => complete_hops,
        ReferenceMode::Nemo240 => raw_frames,
    };
    let padded_frames = raw_frames
        .checked_add(config.pad_to_multiple - 1)
        .ok_or(Error::SizeOverflow)?
        / config.pad_to_multiple
        * config.pad_to_multiple;
    let valid_frames = match config.mode {
        ReferenceMode::GgmlPinned | ReferenceMode::Nemo240 => raw_frames,
        ReferenceMode::NemoMasked => normalization_frames,
    };
    let mut data = zeros(
        padded_frames
            .checked_mul(config.mel_bins)
            .ok_or(Error::SizeOverflow)?,
    )?;
    for frame in 0..raw_frames {
        frame_power(
            config,
            window,
            samples,
            frame,
            &fft,
            &mut spectrum,
            &mut power,
        );
        if power.iter().any(|x| !x.is_finite()) {
            return Err(Error::NonFiniteOutput);
        }
        for mel in 0..config.mel_bins {
            let (first, end) = filter_spans[mel];
            let filter = &filterbank[mel * power.len()..][first..end];
            let energy: f64 = filter
                .iter()
                .zip(&power[first..end])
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
        raw_frames,
        normalization_frames,
        valid_frames,
        padded_frames,
    })
}

fn frame_power(
    config: Config,
    window: &[f32],
    samples: &[f32],
    frame: usize,
    fft: &FftPlan,
    spectrum: &mut [Complex],
    power: &mut [f32],
) {
    spectrum.fill(Complex::default());
    let window_start = (config.fft_size - config.window_size) / 2;
    let signal_start = config.fft_size / 2;
    let offset = frame * config.hop_size;
    for (j, &window) in window.iter().enumerate() {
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
        spectrum[window_start + j].re = value * window;
    }
    fft.transform(spectrum);
    for (power, bin) in power.iter_mut().zip(&*spectrum) {
        *power = bin.re * bin.re + bin.im * bin.im;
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
