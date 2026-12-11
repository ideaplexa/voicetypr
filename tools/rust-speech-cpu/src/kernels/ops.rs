#[path = "ops/fast.rs"]
pub mod fast;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidShape,
    ShapeOverflow,
    LengthMismatch,
    InvalidEpsilon,
    InvalidValue,
    AllMasked,
    Allocation,
}

impl Error {
    pub const fn code(self) -> &'static str {
        match self {
            Self::InvalidShape => "ops_invalid_shape",
            Self::ShapeOverflow => "ops_shape_overflow",
            Self::LengthMismatch => "ops_length_mismatch",
            Self::InvalidEpsilon => "ops_invalid_epsilon",
            Self::InvalidValue => "ops_invalid_value",
            Self::AllMasked => "ops_all_masked",
            Self::Allocation => "ops_allocation",
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for Error {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Shape2d {
    pub time: usize,
    pub frequency: usize,
    pub channels: usize,
}

impl Shape2d {
    pub fn elements(self) -> Result<usize, Error> {
        elements(&[self.time, self.frequency, self.channels])
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Conv2d {
    pub kernel: [usize; 2],
    pub stride: [usize; 2],
    pub padding: [[usize; 2]; 2],
}

impl Conv2d {
    pub fn output_shape(self, input: Shape2d, channels: usize) -> Result<Shape2d, Error> {
        input.elements()?;
        let output = Shape2d {
            time: output_axis(input.time, self.kernel[0], self.stride[0], self.padding[0])?,
            frequency: output_axis(
                input.frequency,
                self.kernel[1],
                self.stride[1],
                self.padding[1],
            )?,
            channels,
        };
        output.elements()?;
        Ok(output)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Conv1d {
    pub kernel: usize,
    pub stride: usize,
    pub padding: [usize; 2],
}

impl Conv1d {
    #[cfg(test)]
    pub fn output_time(self, time: usize) -> Result<usize, Error> {
        let output = output_axis(time, self.kernel, self.stride, self.padding)?;
        elements(&[output])?;
        Ok(output)
    }

    fn as_2d(self) -> Conv2d {
        Conv2d {
            kernel: [self.kernel, 1],
            stride: [self.stride, 1],
            padding: [self.padding, [0, 0]],
        }
    }
}

fn elements(dims: &[usize]) -> Result<usize, Error> {
    if dims.contains(&0) {
        return Err(Error::InvalidShape);
    }
    let count = dims
        .iter()
        .try_fold(1usize, |n, &d| n.checked_mul(d).ok_or(Error::ShapeOverflow))?;
    if count > isize::MAX as usize / std::mem::size_of::<f32>() {
        return Err(Error::ShapeOverflow);
    }
    Ok(count)
}

fn output_axis(n: usize, kernel: usize, stride: usize, pad: [usize; 2]) -> Result<usize, Error> {
    if n == 0 || kernel == 0 || stride == 0 {
        return Err(Error::InvalidShape);
    }
    let padded = n
        .checked_add(pad[0])
        .and_then(|v| v.checked_add(pad[1]))
        .ok_or(Error::ShapeOverflow)?;
    let extent = padded.checked_sub(kernel).ok_or(Error::InvalidShape)?;
    (extent / stride).checked_add(1).ok_or(Error::ShapeOverflow)
}

pub(crate) fn zeros(count: usize) -> Result<Vec<f32>, Error> {
    elements(&[count])?;
    let mut out = Vec::new();
    out.try_reserve_exact(count)
        .map_err(|_| Error::Allocation)?;
    out.resize(count, 0.0);
    Ok(out)
}

fn length(values: &[f32], expected: usize) -> Result<(), Error> {
    if values.len() != expected {
        Err(Error::LengthMismatch)
    } else {
        Ok(())
    }
}

fn bias_length(bias: Option<&[f32]>, channels: usize) -> Result<(), Error> {
    if let Some(bias) = bias {
        length(bias, channels)?;
    }
    Ok(())
}

fn coordinate(out: usize, stride: usize, tap: usize, before: usize, n: usize) -> Option<usize> {
    (out * stride + tap).checked_sub(before).filter(|&v| v < n)
}

fn validate_conv(
    input: &[f32],
    shape: Shape2d,
    weights: &[f32],
    bias: Option<&[f32]>,
    config: Conv2d,
    channels: usize,
    depthwise: bool,
) -> Result<Shape2d, Error> {
    let output = config.output_shape(shape, channels)?;
    length(input, shape.elements()?)?;
    let weight_count = elements(&[
        config.kernel[0],
        config.kernel[1],
        shape.channels,
        if depthwise { 1 } else { channels },
    ])?;
    length(weights, weight_count)?;
    bias_length(bias, channels)?;
    Ok(output)
}

pub fn conv2d_scalar(
    input: &[f32],
    shape: Shape2d,
    weights: &[f32],
    bias: Option<&[f32]>,
    out_channels: usize,
    config: Conv2d,
) -> Result<Vec<f32>, Error> {
    let output = validate_conv(input, shape, weights, bias, config, out_channels, false)?;
    let mut result = zeros(output.elements()?)?;
    for ot in 0..output.time {
        for of in 0..output.frequency {
            for oc in 0..out_channels {
                let mut sum = bias.map_or(0.0, |b| b[oc]);
                for kt in 0..config.kernel[0] {
                    let Some(it) =
                        coordinate(ot, config.stride[0], kt, config.padding[0][0], shape.time)
                    else {
                        continue;
                    };
                    for kf in 0..config.kernel[1] {
                        let Some(in_f) = coordinate(
                            of,
                            config.stride[1],
                            kf,
                            config.padding[1][0],
                            shape.frequency,
                        ) else {
                            continue;
                        };
                        for ic in 0..shape.channels {
                            let x = input[(it * shape.frequency + in_f) * shape.channels + ic];
                            let w = weights[((oc * config.kernel[0] + kt) * config.kernel[1] + kf)
                                * shape.channels
                                + ic];
                            sum += x * w;
                        }
                    }
                }
                result[(ot * output.frequency + of) * out_channels + oc] = sum;
            }
        }
    }
    Ok(result)
}

pub fn conv2d(
    input: &[f32],
    shape: Shape2d,
    weights: &[f32],
    bias: Option<&[f32]>,
    out_channels: usize,
    config: Conv2d,
) -> Result<Vec<f32>, Error> {
    let output = validate_conv(input, shape, weights, bias, config, out_channels, false)?;
    if out_channels != 256
        || !((shape.channels == 1 && config.kernel == [3, 3])
            || (shape.channels == 256 && config.kernel == [1, 1]))
    {
        return conv2d_scalar(input, shape, weights, bias, out_channels, config);
    }
    let mut result = zeros(output.elements()?)?;
    conv2d_packed(input, shape, weights, bias, config, output, &mut result)?;
    Ok(result)
}

pub(crate) fn conv2d_subsample_into(
    input: &[f32],
    shape: Shape2d,
    weights: &[f32],
    bias: &[f32],
    config: Conv2d,
    result: &mut [f32],
) -> Result<(), Error> {
    if shape.channels != 1 || config.kernel != [3, 3] {
        return Err(Error::InvalidShape);
    }
    let output = validate_conv(input, shape, weights, Some(bias), config, 256, false)?;
    length(result, output.elements()?)?;
    conv2d_packed(input, shape, weights, Some(bias), config, output, result)
}

fn conv2d_packed(
    input: &[f32],
    shape: Shape2d,
    weights: &[f32],
    bias: Option<&[f32]>,
    config: Conv2d,
    output: Shape2d,
    result: &mut [f32],
) -> Result<(), Error> {
    #[cfg(target_arch = "x86_64")]
    if output.channels.is_multiple_of(CONV_LANES)
        && config.kernel[0] * config.kernel[1] * shape.channels <= CONV_TAPS
        && std::is_x86_feature_detected!("avx2")
    {
        // SAFETY: AVX2 is present and the channel count is a whole number of blocks.
        return unsafe { conv2d_packed_avx2(input, shape, weights, bias, config, output, result) };
    }
    let out_channels = output.channels;
    let taps = config.kernel[0] * config.kernel[1] * shape.channels;
    let mut packed = zeros(weights.len())?;
    for tap in 0..taps {
        for oc in 0..out_channels {
            packed[tap * out_channels + oc] = weights[oc * taps + tap];
        }
    }
    for ot in 0..output.time {
        for of in 0..output.frequency {
            let dst = &mut result[(ot * output.frequency + of) * out_channels
                ..(ot * output.frequency + of + 1) * out_channels];
            if let Some(b) = bias {
                dst.copy_from_slice(b);
            } else {
                dst.fill(0.0);
            }
            for kt in 0..config.kernel[0] {
                let Some(it) =
                    coordinate(ot, config.stride[0], kt, config.padding[0][0], shape.time)
                else {
                    continue;
                };
                for kf in 0..config.kernel[1] {
                    let Some(in_f) = coordinate(
                        of,
                        config.stride[1],
                        kf,
                        config.padding[1][0],
                        shape.frequency,
                    ) else {
                        continue;
                    };
                    for ic in 0..shape.channels {
                        let x = input[(it * shape.frequency + in_f) * shape.channels + ic];
                        let tap = (kt * config.kernel[1] + kf) * shape.channels + ic;
                        let row = &packed[tap * out_channels..(tap + 1) * out_channels];
                        for oc in 0..out_channels {
                            dst[oc] += x * row[oc];
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
pub fn depthwise_conv2d_scalar(
    input: &[f32],
    shape: Shape2d,
    weights: &[f32],
    bias: Option<&[f32]>,
    config: Conv2d,
) -> Result<Vec<f32>, Error> {
    let output = validate_conv(input, shape, weights, bias, config, shape.channels, true)?;
    let mut result = zeros(output.elements()?)?;
    for ot in 0..output.time {
        for of in 0..output.frequency {
            for c in 0..shape.channels {
                let mut sum = bias.map_or(0.0, |b| b[c]);
                for kt in 0..config.kernel[0] {
                    for kf in 0..config.kernel[1] {
                        let it =
                            coordinate(ot, config.stride[0], kt, config.padding[0][0], shape.time);
                        let in_f = coordinate(
                            of,
                            config.stride[1],
                            kf,
                            config.padding[1][0],
                            shape.frequency,
                        );
                        if let (Some(it), Some(in_f)) = (it, in_f) {
                            sum += input[(it * shape.frequency + in_f) * shape.channels + c]
                                * weights[(kt * config.kernel[1] + kf) * shape.channels + c];
                        }
                    }
                }
                result[(ot * output.frequency + of) * shape.channels + c] = sum;
            }
        }
    }
    Ok(result)
}

pub fn depthwise_conv2d(
    input: &[f32],
    shape: Shape2d,
    weights: &[f32],
    bias: Option<&[f32]>,
    config: Conv2d,
) -> Result<Vec<f32>, Error> {
    let output = validate_conv(input, shape, weights, bias, config, shape.channels, true)?;
    let mut result = zeros(output.elements()?)?;
    depthwise_conv2d_validated(input, shape, weights, bias, config, output, &mut result);
    Ok(result)
}

pub(crate) fn depthwise_conv2d_into(
    input: &[f32],
    shape: Shape2d,
    weights: &[f32],
    bias: &[f32],
    config: Conv2d,
    result: &mut [f32],
) -> Result<(), Error> {
    let output = validate_conv(
        input,
        shape,
        weights,
        Some(bias),
        config,
        shape.channels,
        true,
    )?;
    length(result, output.elements()?)?;
    depthwise_conv2d_validated(input, shape, weights, Some(bias), config, output, result);
    Ok(())
}

fn depthwise_conv2d_validated(
    input: &[f32],
    shape: Shape2d,
    weights: &[f32],
    bias: Option<&[f32]>,
    config: Conv2d,
    output: Shape2d,
    result: &mut [f32],
) {
    #[cfg(target_arch = "x86_64")]
    if shape.channels.is_multiple_of(CONV_LANES)
        && config.kernel[0] * config.kernel[1] <= CONV_TAPS
        && std::is_x86_feature_detected!("avx2")
    {
        // SAFETY: AVX2 is present and the channel count is a whole number of blocks.
        unsafe { depthwise_conv2d_avx2(input, shape, weights, bias, config, output, result) };
        return;
    }
    for ot in 0..output.time {
        for of in 0..output.frequency {
            let start = (ot * output.frequency + of) * shape.channels;
            let dst = &mut result[start..start + shape.channels];
            if let Some(bias) = bias {
                dst.copy_from_slice(bias);
            } else {
                dst.fill(0.0);
            }
            for kt in 0..config.kernel[0] {
                let Some(it) =
                    coordinate(ot, config.stride[0], kt, config.padding[0][0], shape.time)
                else {
                    continue;
                };
                for kf in 0..config.kernel[1] {
                    let Some(in_f) = coordinate(
                        of,
                        config.stride[1],
                        kf,
                        config.padding[1][0],
                        shape.frequency,
                    ) else {
                        continue;
                    };
                    let i = (it * shape.frequency + in_f) * shape.channels;
                    let w = (kt * config.kernel[1] + kf) * shape.channels;
                    let src = &input[i..i + shape.channels];
                    let kernel = &weights[w..w + shape.channels];
                    for ((dst, &src), &weight) in dst.iter_mut().zip(src).zip(kernel) {
                        *dst += src * weight;
                    }
                }
            }
        }
    }
}

#[cfg(target_arch = "x86_64")]
const CONV_LANES: usize = 64;
#[cfg(target_arch = "x86_64")]
const CONV_TAPS: usize = 16;

#[cfg(target_arch = "x86_64")]
fn conv_taps(
    ot: usize,
    of: usize,
    shape: Shape2d,
    config: Conv2d,
    mut tap: impl FnMut(usize, usize),
) {
    for kt in 0..config.kernel[0] {
        let Some(it) = coordinate(ot, config.stride[0], kt, config.padding[0][0], shape.time)
        else {
            continue;
        };
        for kf in 0..config.kernel[1] {
            let Some(in_f) = coordinate(
                of,
                config.stride[1],
                kf,
                config.padding[1][0],
                shape.frequency,
            ) else {
                continue;
            };
            tap(it * shape.frequency + in_f, kt * config.kernel[1] + kf);
        }
    }
}

// Each output lane starts from its bias and adds the separately rounded
// products in tap order with mul then add, never FMA, so every lane matches
// the scalar loop bit for bit. The accumulators stay in registers across taps.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn conv2d_packed_avx2(
    input: &[f32],
    shape: Shape2d,
    weights: &[f32],
    bias: Option<&[f32]>,
    config: Conv2d,
    output: Shape2d,
    result: &mut [f32],
) -> Result<(), Error> {
    use std::arch::x86_64::*;
    let out_channels = output.channels;
    let taps = config.kernel[0] * config.kernel[1] * shape.channels;
    let mut packed = zeros(weights.len())?;
    for tap in 0..taps {
        for oc in 0..out_channels {
            packed[tap * out_channels + oc] = weights[oc * taps + tap];
        }
    }
    let mut active = [(0.0, 0); CONV_TAPS];
    for ot in 0..output.time {
        for of in 0..output.frequency {
            let mut count = 0;
            conv_taps(ot, of, shape, config, |pixel, tap| {
                for ic in 0..shape.channels {
                    active[count] = (
                        input[pixel * shape.channels + ic],
                        (tap * shape.channels + ic) * out_channels,
                    );
                    count += 1;
                }
            });
            let position = ot * output.frequency + of;
            let dst = &mut result[position * out_channels..(position + 1) * out_channels];
            for (block, dst) in dst.chunks_exact_mut(CONV_LANES).enumerate() {
                let start = block * CONV_LANES;
                let mut acc = [_mm256_setzero_ps(); CONV_LANES / 8];
                if let Some(bias) = bias {
                    for (a, lane) in acc
                        .iter_mut()
                        .zip(bias[start..start + CONV_LANES].chunks_exact(8))
                    {
                        *a = _mm256_loadu_ps(lane.as_ptr());
                    }
                }
                for &(x, row) in &active[..count] {
                    let x = _mm256_set1_ps(x);
                    for (a, lane) in acc
                        .iter_mut()
                        .zip(packed[row + start..row + start + CONV_LANES].chunks_exact(8))
                    {
                        *a = _mm256_add_ps(*a, _mm256_mul_ps(x, _mm256_loadu_ps(lane.as_ptr())));
                    }
                }
                for (a, lane) in acc.iter().zip(dst.chunks_exact_mut(8)) {
                    _mm256_storeu_ps(lane.as_mut_ptr(), *a);
                }
            }
        }
    }
    Ok(())
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn depthwise_conv2d_avx2(
    input: &[f32],
    shape: Shape2d,
    weights: &[f32],
    bias: Option<&[f32]>,
    config: Conv2d,
    output: Shape2d,
    result: &mut [f32],
) {
    use std::arch::x86_64::*;
    let channels = shape.channels;
    let mut active = [(0, 0); CONV_TAPS];
    for ot in 0..output.time {
        for of in 0..output.frequency {
            let mut count = 0;
            conv_taps(ot, of, shape, config, |pixel, tap| {
                active[count] = (pixel * channels, tap * channels);
                count += 1;
            });
            let position = (ot * output.frequency + of) * channels;
            let dst = &mut result[position..position + channels];
            for (block, dst) in dst.chunks_exact_mut(CONV_LANES).enumerate() {
                let start = block * CONV_LANES;
                let mut acc = [_mm256_setzero_ps(); CONV_LANES / 8];
                if let Some(bias) = bias {
                    for (a, lane) in acc
                        .iter_mut()
                        .zip(bias[start..start + CONV_LANES].chunks_exact(8))
                    {
                        *a = _mm256_loadu_ps(lane.as_ptr());
                    }
                }
                for &(i, w) in &active[..count] {
                    let src = &input[i + start..i + start + CONV_LANES];
                    let kernel = &weights[w + start..w + start + CONV_LANES];
                    for ((a, src), kernel) in acc
                        .iter_mut()
                        .zip(src.chunks_exact(8))
                        .zip(kernel.chunks_exact(8))
                    {
                        *a = _mm256_add_ps(
                            *a,
                            _mm256_mul_ps(
                                _mm256_loadu_ps(src.as_ptr()),
                                _mm256_loadu_ps(kernel.as_ptr()),
                            ),
                        );
                    }
                }
                for (a, lane) in acc.iter().zip(dst.chunks_exact_mut(8)) {
                    _mm256_storeu_ps(lane.as_mut_ptr(), *a);
                }
            }
        }
    }
}

#[cfg(test)]
pub fn depthwise_conv1d_scalar(
    input: &[f32],
    time: usize,
    channels: usize,
    weights: &[f32],
    bias: Option<&[f32]>,
    config: Conv1d,
) -> Result<Vec<f32>, Error> {
    depthwise_conv2d_scalar(
        input,
        Shape2d {
            time,
            frequency: 1,
            channels,
        },
        weights,
        bias,
        config.as_2d(),
    )
}

pub fn depthwise_conv1d(
    input: &[f32],
    time: usize,
    channels: usize,
    weights: &[f32],
    bias: Option<&[f32]>,
    config: Conv1d,
) -> Result<Vec<f32>, Error> {
    depthwise_conv2d(
        input,
        Shape2d {
            time,
            frequency: 1,
            channels,
        },
        weights,
        bias,
        config.as_2d(),
    )
}

fn rows(input: &[f32], channels: usize) -> Result<(), Error> {
    if channels == 0 || input.is_empty() || !input.len().is_multiple_of(channels) {
        return Err(Error::InvalidShape);
    }
    Ok(())
}

fn finite(input: &[f32]) -> Result<(), Error> {
    if input.iter().all(|v| v.is_finite()) {
        Ok(())
    } else {
        Err(Error::InvalidValue)
    }
}

fn epsilon_valid(epsilon: f32) -> Result<(), Error> {
    if epsilon.is_finite() && epsilon > 0.0 {
        Ok(())
    } else {
        Err(Error::InvalidEpsilon)
    }
}

fn affine(values: &[f32], channels: usize) -> Result<(), Error> {
    length(values, channels)?;
    finite(values)
}

fn inv_std(variance: f32, epsilon: f32) -> Result<f32, Error> {
    let denom = variance + epsilon;
    if !denom.is_finite() || denom <= 0.0 {
        return Err(Error::InvalidValue);
    }
    Ok(1.0 / denom.sqrt())
}

fn compensated_sum(values: impl Iterator<Item = f32>) -> f32 {
    let mut sum = 0.0;
    let mut correction = 0.0;
    for value in values {
        let adjusted = value - correction;
        let next = sum + adjusted;
        correction = (next - sum) - adjusted;
        sum = next;
    }
    sum
}

pub fn layer_norm(
    input: &[f32],
    channels: usize,
    gamma: &[f32],
    beta: &[f32],
    epsilon: f32,
) -> Result<Vec<f32>, Error> {
    rows(input, channels)?;
    affine(gamma, channels)?;
    affine(beta, channels)?;
    finite(input)?;
    epsilon_valid(epsilon)?;
    let mut result = zeros(input.len())?;
    for (src, dst) in input
        .chunks_exact(channels)
        .zip(result.chunks_exact_mut(channels))
    {
        let anchor = src[0];
        let mean_offset = compensated_sum(src.iter().map(|&x| x - anchor)) / channels as f32;
        let variance = compensated_sum(src.iter().map(|&x| {
            let centered = (x - anchor) - mean_offset;
            centered * centered
        })) / channels as f32;
        let scale = inv_std(variance, epsilon)?;
        for c in 0..channels {
            dst[c] = ((src[c] - anchor) - mean_offset) * scale * gamma[c] + beta[c];
        }
    }
    finite(&result)?;
    Ok(result)
}

#[cfg(test)]
pub fn rms_norm(
    input: &[f32],
    channels: usize,
    gamma: &[f32],
    epsilon: f32,
) -> Result<Vec<f32>, Error> {
    rows(input, channels)?;
    affine(gamma, channels)?;
    finite(input)?;
    epsilon_valid(epsilon)?;
    let mut result = zeros(input.len())?;
    for (src, dst) in input
        .chunks_exact(channels)
        .zip(result.chunks_exact_mut(channels))
    {
        let mean_square = compensated_sum(src.iter().map(|&x| x * x)) / channels as f32;
        let scale = inv_std(mean_square, epsilon)?;
        for c in 0..channels {
            dst[c] = src[c] * scale * gamma[c];
        }
    }
    finite(&result)?;
    Ok(result)
}

pub fn batch_norm(
    input: &[f32],
    channels: usize,
    gamma: &[f32],
    beta: &[f32],
    mean: &[f32],
    variance: &[f32],
    epsilon: f32,
) -> Result<Vec<f32>, Error> {
    rows(input, channels)?;
    for values in [gamma, beta, mean, variance] {
        affine(values, channels)?;
    }
    finite(input)?;
    epsilon_valid(epsilon)?;
    let mut scale = zeros(channels)?;
    for c in 0..channels {
        if variance[c] < 0.0 {
            return Err(Error::InvalidValue);
        }
        scale[c] = inv_std(variance[c], epsilon)?;
    }
    let mut result = zeros(input.len())?;
    for (src, dst) in input
        .chunks_exact(channels)
        .zip(result.chunks_exact_mut(channels))
    {
        for c in 0..channels {
            dst[c] = (src[c] - mean[c]) * scale[c] * gamma[c] + beta[c];
        }
    }
    finite(&result)?;
    Ok(result)
}

#[cfg(test)]
pub fn softmax(input: &[f32], channels: usize) -> Result<Vec<f32>, Error> {
    let mut result = zeros(input.len())?;
    softmax_into(input, channels, &mut result)?;
    Ok(result)
}

pub fn softmax_into(input: &[f32], channels: usize, result: &mut [f32]) -> Result<(), Error> {
    rows(input, channels)?;
    length(result, input.len())?;
    if input.iter().any(|&x| x.is_nan() || x == f32::INFINITY) {
        return Err(Error::InvalidValue);
    }
    for (src, dst) in input
        .chunks_exact(channels)
        .zip(result.chunks_exact_mut(channels))
    {
        let maximum = src.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        if maximum == f32::NEG_INFINITY {
            return Err(Error::AllMasked);
        }
        for (&x, y) in src.iter().zip(dst.iter_mut()) {
            *y = crate::math::expf(x - maximum);
        }
        let sum = compensated_sum(dst.iter().copied());
        for y in dst {
            *y /= sum;
        }
    }
    Ok(())
}

pub fn sigmoid(x: f32) -> f32 {
    if x >= 0.0 {
        1.0 / (1.0 + crate::math::expf(-x))
    } else {
        let exp = crate::math::expf(x);
        exp / (1.0 + exp)
    }
}

pub fn silu(x: f32) -> f32 {
    if x == f32::NEG_INFINITY {
        -0.0
    } else {
        x * sigmoid(x)
    }
}

#[cfg(any(
    test,
    not(any(target_arch = "x86_64", target_arch = "aarch64")),
    feature = "arm-bench"
))]
pub fn glu(input: &[f32], channels: usize) -> Result<Vec<f32>, Error> {
    rows(input, channels)?;
    if !channels.is_multiple_of(2) {
        return Err(Error::InvalidShape);
    }
    finite(input)?;
    let half = channels / 2;
    let mut result = zeros(input.len() / 2)?;
    for (src, dst) in input
        .chunks_exact(channels)
        .zip(result.chunks_exact_mut(half))
    {
        for c in 0..half {
            dst[c] = src[c] * sigmoid(src[c + half]);
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specialized_subsampling_preserves_each_scalar_accumulation() {
        for channels in [1, 256] {
            let shape = Shape2d {
                time: 5,
                frequency: 7,
                channels,
            };
            let kernel = if channels == 1 { [3, 3] } else { [1, 1] };
            let config = Conv2d {
                kernel,
                stride: [2, 2],
                padding: [[1, 1], [1, 1]],
            };
            let input: Vec<f32> = (0..shape.elements().unwrap())
                .map(|i| ((i % 23) as f32 - 11.) / 13.)
                .collect();
            let weights: Vec<f32> = (0..256 * channels * kernel[0] * kernel[1])
                .map(|i| ((i % 17) as f32 - 8.) / 19.)
                .collect();
            let bias: Vec<f32> = (0..256).map(|i| (i as f32 - 128.) / 17.).collect();
            for b in [None, Some(bias.as_slice())] {
                let expected = conv2d_scalar(&input, shape, &weights, b, 256, config).unwrap();
                let actual = conv2d(&input, shape, &weights, b, 256, config).unwrap();
                assert_eq!(
                    expected.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
                    actual.iter().map(|x| x.to_bits()).collect::<Vec<_>>()
                );
            }
        }
    }

    #[test]
    fn softmax_caller_storage_matches_allocating_contract() {
        let input = [-100., 0., 1., -5., 3., f32::NEG_INFINITY];
        let mut output = [0.; 6];
        softmax_into(&input, 3, &mut output).unwrap();
        assert_eq!(softmax(&input, 3).unwrap(), output);
        assert!(softmax_into(&input, 3, &mut output[..5]).is_err());
    }

    fn close(actual: &[f32], expected: &[f32], tolerance: f32) {
        assert_eq!(actual.len(), expected.len());
        for (&a, &b) in actual.iter().zip(expected) {
            assert!(a.is_finite() && b.is_finite());
            assert!((a - b).abs() <= tolerance * (1.0 + b.abs()), "{a} != {b}");
        }
    }

    fn data(n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| ((i * 17 + 3) % 31) as f32 / 13.0 - 1.0)
            .collect()
    }

    fn convolution_reference(
        input: &[f32],
        shape: Shape2d,
        weights: &[f32],
        bias: Option<&[f32]>,
        channels: usize,
        cfg: Conv2d,
        depthwise: bool,
    ) -> Vec<f32> {
        let out_t = (shape.time + cfg.padding[0][0] + cfg.padding[0][1] - cfg.kernel[0])
            / cfg.stride[0]
            + 1;
        let out_f = (shape.frequency + cfg.padding[1][0] + cfg.padding[1][1] - cfg.kernel[1])
            / cfg.stride[1]
            + 1;
        let mut result = Vec::new();
        for t in 0..out_t {
            for f in 0..out_f {
                for oc in 0..channels {
                    let mut sum = f64::from(bias.map_or(0.0, |b| b[oc]));
                    for kt in 0..cfg.kernel[0] {
                        for kf in 0..cfg.kernel[1] {
                            for ic in 0..shape.channels {
                                if depthwise && oc != ic {
                                    continue;
                                }
                                let it =
                                    (t * cfg.stride[0] + kt) as isize - cfg.padding[0][0] as isize;
                                let in_f =
                                    (f * cfg.stride[1] + kf) as isize - cfg.padding[1][0] as isize;
                                let x = if it < 0
                                    || in_f < 0
                                    || it >= shape.time as isize
                                    || in_f >= shape.frequency as isize
                                {
                                    0.0
                                } else {
                                    input[(it as usize * shape.frequency + in_f as usize)
                                        * shape.channels
                                        + ic]
                                };
                                let w = if depthwise {
                                    (kt * cfg.kernel[1] + kf) * shape.channels + ic
                                } else {
                                    ((oc * cfg.kernel[0] + kt) * cfg.kernel[1] + kf)
                                        * shape.channels
                                        + ic
                                };
                                sum += f64::from(x) * f64::from(weights[w]);
                            }
                        }
                    }
                    result.push(sum as f32);
                }
            }
        }
        result
    }

    #[test]
    fn ordinary_conv_layout_stride_and_asymmetric_padding() {
        let cfg = Conv2d {
            kernel: [2, 2],
            stride: [2, 1],
            padding: [[1, 0], [0, 1]],
        };
        let shape = Shape2d {
            time: 2,
            frequency: 2,
            channels: 2,
        };
        let input = [1., 10., 2., 20., 3., 30., 4., 40.];
        let weights = [1., 0., 0., 1., 2., 0., 0., 2.];
        let expected = [43., 5.];
        assert_eq!(
            cfg.output_shape(shape, 1).unwrap(),
            Shape2d {
                time: 1,
                frequency: 2,
                channels: 1
            }
        );
        assert_eq!(
            conv2d(&input, shape, &weights, Some(&[1.]), 1, cfg).unwrap(),
            expected
        );
    }

    #[test]
    fn convolutions_match_independent_f64_reference() {
        for channels in [1, 3, 7, 16, 19, 33] {
            let shape = Shape2d {
                time: 5,
                frequency: 4,
                channels,
            };
            let input = data(shape.elements().unwrap());
            for cfg in [
                Conv2d {
                    kernel: [3, 3],
                    stride: [2, 2],
                    padding: [[1, 1], [1, 1]],
                },
                Conv2d {
                    kernel: [2, 3],
                    stride: [1, 2],
                    padding: [[0, 2], [2, 0]],
                },
                Conv2d {
                    kernel: [1, 1],
                    stride: [2, 1],
                    padding: [[2, 0], [0, 3]],
                },
                Conv2d {
                    kernel: [2, 2],
                    stride: [3, 2],
                    padding: [[4, 0], [0, 4]],
                },
            ] {
                let taps = cfg.kernel[0] * cfg.kernel[1];
                let weights = data(taps * channels * 5);
                let bias = data(5);
                for bias in [None, Some(bias.as_slice())] {
                    let expected =
                        convolution_reference(&input, shape, &weights, bias, 5, cfg, false);
                    close(
                        &conv2d_scalar(&input, shape, &weights, bias, 5, cfg).unwrap(),
                        &expected,
                        2e-5,
                    );
                    close(
                        &conv2d(&input, shape, &weights, bias, 5, cfg).unwrap(),
                        &expected,
                        2e-5,
                    );
                }
                let weights = data(taps * channels);
                let bias = data(channels);
                for bias in [None, Some(bias.as_slice())] {
                    let expected =
                        convolution_reference(&input, shape, &weights, bias, channels, cfg, true);
                    let scalar =
                        depthwise_conv2d_scalar(&input, shape, &weights, bias, cfg).unwrap();
                    let optimized = depthwise_conv2d(&input, shape, &weights, bias, cfg).unwrap();
                    close(&scalar, &expected, 2e-6);
                    assert_eq!(
                        optimized.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                        scalar.iter().map(|v| v.to_bits()).collect::<Vec<_>>()
                    );
                }
            }
        }
    }

    #[test]
    fn blocked_convolutions_match_scalar_bits() {
        let bits = |v: Vec<f32>| v.into_iter().map(f32::to_bits).collect::<Vec<_>>();
        let strided = Conv2d {
            kernel: [3, 3],
            stride: [2, 2],
            padding: [[1, 1], [1, 1]],
        };
        for channels in [64, 256, 1024] {
            for time in [1, 2, 7] {
                let shape = Shape2d {
                    time,
                    frequency: 5,
                    channels: 1,
                };
                let input: Vec<_> = data(shape.elements().unwrap() + 7)[7..].to_vec();
                let weights: Vec<_> = data(9 * channels).iter().map(|v| v * 0.37).collect();
                let bias = data(channels + 3)[3..].to_vec();
                for bias in [None, Some(bias.as_slice())]
                    .into_iter()
                    .filter(|_| channels == 256)
                {
                    assert_eq!(
                        bits(conv2d(&input, shape, &weights, bias, channels, strided).unwrap()),
                        bits(
                            conv2d_scalar(&input, shape, &weights, bias, channels, strided)
                                .unwrap()
                        ),
                        "conv channels {channels} time {time}"
                    );
                }
                let shape = Shape2d {
                    time,
                    frequency: 5,
                    channels,
                };
                let input: Vec<_> = data(shape.elements().unwrap() + 5)[5..]
                    .iter()
                    .map(|v| v * 1.7)
                    .collect();
                for bias in [None, Some(bias.as_slice())] {
                    assert_eq!(
                        bits(depthwise_conv2d(&input, shape, &weights, bias, strided).unwrap()),
                        bits(
                            depthwise_conv2d_scalar(&input, shape, &weights, bias, strided)
                                .unwrap()
                        ),
                        "depthwise channels {channels} time {time}"
                    );
                }
            }
            let cfg = Conv1d {
                kernel: 9,
                stride: 1,
                padding: [4, 4],
            };
            let input: Vec<_> = data(11 * channels + 2)[2..].to_vec();
            let bias = data(channels + 1)[1..].to_vec();
            for bias in [None, Some(bias.as_slice())] {
                assert_eq!(
                    bits(
                        depthwise_conv1d(&input, 11, channels, &weights_1d(channels), bias, cfg)
                            .unwrap()
                    ),
                    bits(
                        depthwise_conv1d_scalar(
                            &input,
                            11,
                            channels,
                            &weights_1d(channels),
                            bias,
                            cfg
                        )
                        .unwrap()
                    ),
                    "depthwise 1d channels {channels}"
                );
            }
        }
    }

    fn weights_1d(channels: usize) -> Vec<f32> {
        data(9 * channels + 1)[1..]
            .iter()
            .map(|v| v * 0.21)
            .collect()
    }

    #[test]
    fn depthwise_1d_hand_fixture_and_odd_channels() {
        let cfg = Conv1d {
            kernel: 3,
            stride: 1,
            padding: [1, 1],
        };
        let input = [1., 10., 2., 20., 3., 30.];
        let weights = [1., -1., 2., -2., 3., -3.];
        assert_eq!(
            depthwise_conv1d(&input, 3, 2, &weights, Some(&[1., 2.]), cfg).unwrap(),
            [9., -78., 15., -138., 9., -78.]
        );
        for channels in [1, 3, 17, 65] {
            for padding in [[0, 0], [2, 1], [5, 0]] {
                let cfg = Conv1d {
                    kernel: 3,
                    stride: 2,
                    padding,
                };
                let input = data(9 * channels);
                let weights = data(3 * channels);
                let bias = data(channels);
                let expected = convolution_reference(
                    &input,
                    Shape2d {
                        time: 9,
                        frequency: 1,
                        channels,
                    },
                    &weights,
                    Some(&bias),
                    channels,
                    Conv2d {
                        kernel: [3, 1],
                        stride: [2, 1],
                        padding: [padding, [0, 0]],
                    },
                    true,
                );
                let scalar =
                    depthwise_conv1d_scalar(&input, 9, channels, &weights, Some(&bias), cfg)
                        .unwrap();
                let optimized =
                    depthwise_conv1d(&input, 9, channels, &weights, Some(&bias), cfg).unwrap();
                close(&scalar, &expected, 2e-6);
                assert_eq!(
                    optimized.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                    scalar.iter().map(|v| v.to_bits()).collect::<Vec<_>>()
                );
                assert_eq!(optimized.len(), cfg.output_time(9).unwrap() * channels);
            }
        }
    }

    #[test]
    fn convolution_rejects_shapes_and_parameter_lengths() {
        let shape = Shape2d {
            time: 1,
            frequency: 1,
            channels: 1,
        };
        let cfg = Conv2d {
            kernel: [1, 1],
            stride: [1, 1],
            padding: [[0, 0], [0, 0]],
        };
        assert_eq!(
            conv2d(&[], shape, &[1.], None, 1, cfg),
            Err(Error::LengthMismatch)
        );
        assert_eq!(
            conv2d(&[1.], shape, &[], None, 1, cfg),
            Err(Error::LengthMismatch)
        );
        assert_eq!(
            conv2d(&[1.], shape, &[1.], Some(&[]), 1, cfg),
            Err(Error::LengthMismatch)
        );
        assert_eq!(
            conv2d(&[1.], shape, &[1.], None, 0, cfg),
            Err(Error::InvalidShape)
        );
        for config in [
            Conv2d {
                stride: [0, 1],
                ..cfg
            },
            Conv2d {
                kernel: [0, 1],
                ..cfg
            },
            Conv2d {
                kernel: [2, 1],
                ..cfg
            },
        ] {
            assert_eq!(config.output_shape(shape, 1), Err(Error::InvalidShape));
        }
        assert_eq!(
            Conv2d {
                padding: [[usize::MAX, 0], [0, 0]],
                ..cfg
            }
            .output_shape(shape, 1),
            Err(Error::ShapeOverflow)
        );
        assert_eq!(
            Shape2d {
                time: usize::MAX,
                frequency: 2,
                channels: 2
            }
            .elements(),
            Err(Error::ShapeOverflow)
        );
        assert_eq!(
            Shape2d {
                time: isize::MAX as usize,
                frequency: 1,
                channels: 1
            }
            .elements(),
            Err(Error::ShapeOverflow)
        );
        assert_eq!(
            Shape2d {
                channels: 0,
                ..shape
            }
            .elements(),
            Err(Error::InvalidShape)
        );
        assert_eq!(
            depthwise_conv2d(&[1.], shape, &[], None, cfg),
            Err(Error::LengthMismatch)
        );
        assert_eq!(
            depthwise_conv2d_scalar(&[1.], shape, &[1.], Some(&[]), cfg),
            Err(Error::LengthMismatch)
        );
        let one = Conv1d {
            kernel: 1,
            stride: 1,
            padding: [0, 0],
        };
        assert_eq!(
            Conv1d {
                padding: [usize::MAX - 1, 0],
                ..one
            }
            .output_time(1),
            Err(Error::ShapeOverflow)
        );
        assert_eq!(
            depthwise_conv1d(&[1.], 2, 1, &[1.], None, one),
            Err(Error::LengthMismatch)
        );
        assert_eq!(
            depthwise_conv1d_scalar(&[1.], 1, 1, &[1.], Some(&[]), one),
            Err(Error::LengthMismatch)
        );
        assert_eq!(
            Conv1d { stride: 0, ..one }.output_time(1),
            Err(Error::InvalidShape)
        );
        assert_eq!(
            Conv1d {
                padding: [usize::MAX, 1],
                ..one
            }
            .output_time(1),
            Err(Error::ShapeOverflow)
        );
        assert_eq!(elements(&[usize::MAX / 2, 3]), Err(Error::ShapeOverflow));
        assert_eq!(zeros(usize::MAX), Err(Error::ShapeOverflow));
    }

    #[test]
    fn layer_norm_is_per_row_population_variance() {
        let result = layer_norm(&[1., 3., 2., 2.], 2, &[2., 3.], &[4., 5.], 3.).unwrap();
        close(&result, &[3., 6.5, 4., 5.], 1e-7);
        assert_eq!(
            layer_norm(&[7., 7., 7.], 3, &[1.; 3], &[2.; 3], 1e-10).unwrap(),
            [2.; 3]
        );
        assert_eq!(
            layer_norm(&[7.], 1, &[1.], &[2.], f32::from_bits(1)).unwrap(),
            [2.]
        );
    }

    #[test]
    fn rms_norm_does_not_center_and_preserves_tiny_epsilon() {
        close(
            &rms_norm(&[1., 1., 0., 0.], 2, &[2., 3.], 3.).unwrap(),
            &[1., 1.5, 0., 0.],
            1e-7,
        );
        let x = [1e-5, -1e-5, 0.];
        let eps = 1e-10;
        let scale = 1.0_f64 / (2e-10_f64 / 3.0 + f64::from(eps)).sqrt();
        let expected: Vec<_> = x.iter().map(|&v| (f64::from(v) * scale) as f32).collect();
        close(&rms_norm(&x, 3, &[1.; 3], eps).unwrap(), &expected, 2e-7);
        assert_eq!(rms_norm(&[0.], 1, &[1.], f32::from_bits(1)).unwrap(), [0.]);
    }

    #[test]
    fn norms_match_independent_f64_reductions() {
        for channels in [1, 3, 7, 31, 65, 128] {
            let input = data(channels * 3);
            let gamma = data(channels);
            let beta: Vec<_> = data(channels).iter().map(|v| v * 0.3).collect();
            let epsilon = 1e-5;
            let mut ln = Vec::new();
            let mut rms = Vec::new();
            for row in input.chunks_exact(channels) {
                let mean = row.iter().map(|&v| f64::from(v)).sum::<f64>() / channels as f64;
                let var = row
                    .iter()
                    .map(|&v| (f64::from(v) - mean).powi(2))
                    .sum::<f64>()
                    / channels as f64;
                let square =
                    row.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>() / channels as f64;
                for c in 0..channels {
                    ln.push(
                        ((f64::from(row[c]) - mean) / (var + f64::from(epsilon)).sqrt()
                            * f64::from(gamma[c])
                            + f64::from(beta[c])) as f32,
                    );
                    rms.push(
                        (f64::from(row[c]) / (square + f64::from(epsilon)).sqrt()
                            * f64::from(gamma[c])) as f32,
                    );
                }
            }
            close(
                &layer_norm(&input, channels, &gamma, &beta, epsilon).unwrap(),
                &ln,
                2e-6,
            );
            close(
                &rms_norm(&input, channels, &gamma, epsilon).unwrap(),
                &rms,
                2e-6,
            );
        }
    }

    #[test]
    fn wide_norm_rows_preserve_constant_and_nearly_constant_values() {
        for channels in [1023, 1024] {
            for value in [0.1, 1.1, f32::MAX] {
                let input = vec![value; channels];
                let gamma = vec![1.; channels];
                let beta = vec![0.; channels];
                assert_eq!(
                    layer_norm(&input, channels, &gamma, &beta, 1e-10).unwrap(),
                    beta
                );
            }
            let input = vec![0.1; channels];
            let gamma = vec![1.; channels];
            let value = f64::from(input[0]);
            let expected = (value / (value * value + f64::from(1e-5_f32)).sqrt()) as f32;
            close(
                &rms_norm(&input, channels, &gamma, 1e-5).unwrap(),
                &vec![expected; channels],
                1e-7,
            );
            let input: Vec<_> = (0..channels).map(|i| 1.1 + (i % 7) as f32 * 1e-6).collect();
            let mean = input.iter().map(|&x| f64::from(x)).sum::<f64>() / channels as f64;
            let variance = input
                .iter()
                .map(|&x| (f64::from(x) - mean).powi(2))
                .sum::<f64>()
                / channels as f64;
            let expected: Vec<_> = input
                .iter()
                .map(|&x| ((f64::from(x) - mean) / (variance + f64::from(1e-10_f32)).sqrt()) as f32)
                .collect();
            close(
                &layer_norm(&input, channels, &gamma, &vec![0.; channels], 1e-10).unwrap(),
                &expected,
                2e-7,
            );
        }
    }

    #[test]
    fn batch_norm_uses_frozen_channel_statistics() {
        let input = [3., 6., 7., 12.];
        close(
            &batch_norm(&input, 2, &[2., 3.], &[1., -1.], &[1., 2.], &[3., 8.], 1.).unwrap(),
            &[3., 3., 7., 9.],
            1e-7,
        );
        for channels in [1, 3, 17, 65] {
            let input = data(channels * 5);
            let gamma = data(channels);
            let beta = data(channels);
            let mean = data(channels);
            let variance: Vec<_> = data(channels).iter().map(|x| x * x).collect();
            let epsilon = 1e-10;
            let expected: Vec<_> = input
                .iter()
                .enumerate()
                .map(|(i, &v)| {
                    let c = i % channels;
                    ((f64::from(v) - f64::from(mean[c]))
                        / (f64::from(variance[c]) + f64::from(epsilon)).sqrt()
                        * f64::from(gamma[c])
                        + f64::from(beta[c])) as f32
                })
                .collect();
            close(
                &batch_norm(&input, channels, &gamma, &beta, &mean, &variance, epsilon).unwrap(),
                &expected,
                2e-6,
            );
        }
    }

    #[test]
    fn norms_reject_bad_dimensions_epsilon_and_values() {
        let x = [1., 2.];
        for epsilon in [0., -1., f32::NAN, f32::INFINITY] {
            assert_eq!(
                layer_norm(&x, 2, &x, &x, epsilon),
                Err(Error::InvalidEpsilon)
            );
            assert_eq!(rms_norm(&x, 2, &x, epsilon), Err(Error::InvalidEpsilon));
            assert_eq!(
                batch_norm(&x, 2, &x, &x, &x, &x, epsilon),
                Err(Error::InvalidEpsilon)
            );
        }
        assert_eq!(layer_norm(&x, 2, &[], &x, 1e-5), Err(Error::LengthMismatch));
        assert_eq!(layer_norm(&x, 2, &x, &[], 1e-5), Err(Error::LengthMismatch));
        assert_eq!(rms_norm(&x, 2, &[], 1e-5), Err(Error::LengthMismatch));
        for index in 0..4 {
            let mut params = [&x[..]; 4];
            params[index] = &[];
            assert_eq!(
                batch_norm(&x, 2, params[0], params[1], params[2], params[3], 1e-5),
                Err(Error::LengthMismatch)
            );
        }
        assert_eq!(
            batch_norm(&x, 2, &x, &x, &x, &[-1., 1.], 1e-5),
            Err(Error::InvalidValue)
        );
        for input in [
            &[f32::NAN, 0.][..],
            &[f32::INFINITY, 0.],
            &[f32::MAX, -f32::MAX],
        ] {
            assert_eq!(layer_norm(input, 2, &x, &x, 1e-5), Err(Error::InvalidValue));
            assert_eq!(rms_norm(input, 2, &x, 1e-5), Err(Error::InvalidValue));
        }
        assert_eq!(
            layer_norm(&x, 2, &[f32::INFINITY, 0.], &x, 1e-5),
            Err(Error::InvalidValue)
        );
        assert_eq!(
            batch_norm(&x, 2, &x, &x, &x, &[f32::NAN, 0.], 1e-5),
            Err(Error::InvalidValue)
        );
        assert_eq!(layer_norm(&[], 2, &x, &x, 1e-5), Err(Error::InvalidShape));
        assert_eq!(rms_norm(&x, 0, &[], 1e-5), Err(Error::InvalidShape));
        assert_eq!(
            batch_norm(&x, 3, &x, &x, &x, &x, 1e-5),
            Err(Error::InvalidShape)
        );
    }

    #[test]
    fn softmax_stable_masked_and_extreme_rows() {
        let input = [1000., 1000., f32::NEG_INFINITY, -1000., -1000., -1000.];
        close(
            &softmax(&input, 3).unwrap(),
            &[0.5, 0.5, 0., 1. / 3., 1. / 3., 1. / 3.],
            1e-7,
        );
        assert_eq!(
            softmax(&[f32::MAX, -f32::MAX, f32::NEG_INFINITY], 3).unwrap(),
            [1., 0., 0.]
        );
        for channels in [1, 3, 17, 65, 129] {
            let input: Vec<_> = data(channels * 3).iter().map(|v| v * 5.).collect();
            let expected: Vec<_> = input
                .chunks_exact(channels)
                .flat_map(|row| {
                    let sum: f64 = row.iter().map(|&v| f64::from(v).exp()).sum();
                    row.iter().map(move |&v| (f64::from(v).exp() / sum) as f32)
                })
                .collect();
            close(&softmax(&input, channels).unwrap(), &expected, 2e-6);
        }
    }

    #[test]
    fn softmax_rejects_invalid_and_all_masked_rows() {
        for input in [
            &[f32::NAN, 0.][..],
            &[f32::INFINITY, 0.],
            &[f32::INFINITY, f32::NEG_INFINITY],
        ] {
            assert_eq!(softmax(input, 2), Err(Error::InvalidValue));
        }
        assert_eq!(softmax(&[f32::NEG_INFINITY; 3], 3), Err(Error::AllMasked));
        assert_eq!(
            softmax(&[0., 0., f32::NEG_INFINITY, f32::NEG_INFINITY], 2),
            Err(Error::AllMasked)
        );
        assert_eq!(softmax(&[], 1), Err(Error::InvalidShape));
        assert_eq!(softmax(&[0.], 0), Err(Error::InvalidShape));
        assert_eq!(softmax(&[0.], 2), Err(Error::InvalidShape));
    }

    #[test]
    fn softmax_retains_collectively_significant_small_terms() {
        for maximum_at in [0, 511, 1023] {
            let mut input = vec![-16.7_f32; 1024];
            input[maximum_at] = 0.0;
            let small = f64::from(-16.7_f32).exp();
            let denominator = 1.0 + 1023.0 * small;
            let mut expected = vec![(small / denominator) as f32; 1024];
            expected[maximum_at] = (1.0 / denominator) as f32;
            let actual = softmax(&input, 1024).unwrap();
            close(&actual, &expected, 5e-8);
            let sum = actual.iter().map(|&x| f64::from(x)).sum::<f64>();
            assert!((sum - 1.0).abs() < 1e-7);
        }
    }

    #[test]
    fn sigmoid_and_silu_reference_and_limits() {
        for x in [-100., -20., -3., -1., -0., 0., 0.01, 1., 3., 20., 100.] {
            let expected = (1.0 / (1.0 + (-f64::from(x)).exp())) as f32;
            close(&[sigmoid(x)], &[expected], 1e-7);
            close(&[silu(x)], &[x * expected], 1e-7);
        }
        assert_eq!(sigmoid(0.), 0.5);
        assert_eq!(silu(0.), 0.);
        assert_eq!(sigmoid(f32::NEG_INFINITY), 0.);
        assert_eq!(sigmoid(f32::INFINITY), 1.);
        assert_eq!(silu(f32::NEG_INFINITY).to_bits(), (-0.0_f32).to_bits());
        assert_eq!(silu(f32::INFINITY), f32::INFINITY);
        assert!(sigmoid(f32::NAN).is_nan());
        assert!(silu(f32::NAN).is_nan());
    }

    #[test]
    fn glu_splits_each_row_not_whole_tensor() {
        assert_eq!(
            glu(&[2., 4., 6., 0., 0., 0., 8., 10., 12., 0., 0., 0.], 6).unwrap(),
            [1., 2., 3., 4., 5., 6.]
        );
        let input = data(3 * 34);
        let expected: Vec<_> = input
            .chunks_exact(34)
            .flat_map(|row| {
                (0..17).map(move |i| {
                    (f64::from(row[i]) / (1. + (-f64::from(row[i + 17])).exp())) as f32
                })
            })
            .collect();
        close(&glu(&input, 34).unwrap(), &expected, 2e-7);
        assert_eq!(glu(&[0.; 3], 3), Err(Error::InvalidShape));
        assert_eq!(glu(&[0.; 3], 2), Err(Error::InvalidShape));
        assert_eq!(glu(&[f32::NAN, 0.], 2), Err(Error::InvalidValue));
        assert_eq!(glu(&[], 0), Err(Error::InvalidShape));
    }
}
