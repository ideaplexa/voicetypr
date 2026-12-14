#[cfg(all(
    test,
    any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", feature = "arm-bench")
    )
))]
use super::Pool;
#[cfg(target_arch = "x86_64")]
use super::BACKEND;
use super::{
    add_scaled, fast_attention::FastAttention, matmul, ops, Encoded, Error, Model, TensorData,
    WIDTH,
};
use crate::handoff_trace::{self as trace, Site};
use rayon::prelude::*;
use std::{cell::RefCell, mem::size_of};

#[cfg(target_arch = "x86_64")]
#[path = "layer_team/balanced.rs"]
mod balanced;
#[cfg(target_arch = "x86_64")]
use balanced::{for_each_share, merge, with_tile, Extrema, PerTile, Shared};

#[path = "layer_team/positions.rs"]
mod positions;
use positions::LayerPositions;
pub(super) use positions::{PositionCache, Positions};

const AFFINE_TILE: usize = matmul::affine::TILE_M;
const QUERY_TILE: usize = super::fast_attention::QUERY_TILE;
#[cfg(target_arch = "x86_64")]
const FRONTEND_TASKS_PER_THREAD: usize = 4;
const LINE_FLOATS: usize = 16;
const MAX_SCRATCH_BUFFERS: usize = 12;

struct Aligned {
    values: Vec<f32>,
    start: usize,
    len: usize,
    recyclable: bool,
}

thread_local! {
    static SCRATCH: RefCell<Option<Vec<Vec<f32>>>> = const { RefCell::new(None) };
}

pub(super) struct ScratchScope(Option<Vec<Vec<f32>>>);

impl ScratchScope {
    pub(super) fn new() -> Self {
        Self(SCRATCH.with(|slot| slot.replace(Some(Vec::new()))))
    }
}

impl Drop for ScratchScope {
    fn drop(&mut self) {
        let _ = SCRATCH.try_with(|slot| slot.replace(self.0.take()));
    }
}

impl Aligned {
    fn new(len: usize) -> Self {
        let values = vec![0.0; len + LINE_FLOATS - 1];
        Self::from_values(values, len, false)
    }

    fn overwritten(len: usize) -> Self {
        let needed = len + LINE_FLOATS - 1;
        let reused = SCRATCH
            .try_with(|slot| {
                let mut slot = slot.borrow_mut();
                let buffers = slot.as_mut()?;
                let best = buffers
                    .iter()
                    .enumerate()
                    .filter(|(_, values)| values.len() >= needed)
                    .min_by_key(|(_, values)| values.len())
                    .map(|(index, _)| index)?;
                Some(buffers.swap_remove(best))
            })
            .ok()
            .flatten();
        match reused {
            Some(values) => Self::from_values(values, len, true),
            None => Self::from_values(vec![0.0; needed], len, true),
        }
    }

    fn from_values(values: Vec<f32>, len: usize, recyclable: bool) -> Self {
        let start = (values.as_ptr() as usize).wrapping_neg() % 64 / size_of::<f32>();
        Self {
            values,
            start,
            len,
            recyclable,
        }
    }

    fn as_slice(&self) -> &[f32] {
        &self.values[self.start..self.start + self.len]
    }

    fn as_mut(&mut self) -> &mut [f32] {
        &mut self.values[self.start..self.start + self.len]
    }

    fn into_vec(mut self) -> Vec<f32> {
        let mut values = std::mem::take(&mut self.values);
        if self.start != 0 {
            values.copy_within(self.start..self.start + self.len, 0);
        }
        values.truncate(self.len);
        values
    }
}

impl Drop for Aligned {
    fn drop(&mut self) {
        let values = std::mem::take(&mut self.values);
        if self.recyclable && values.capacity() != 0 {
            let _ = SCRATCH.try_with(|slot| {
                if let Some(buffers) = slot.borrow_mut().as_mut() {
                    if buffers.len() < MAX_SCRATCH_BUFFERS && buffers.try_reserve(1).is_ok() {
                        buffers.push(values);
                    }
                }
            });
        }
    }
}

impl std::ops::Deref for Aligned {
    type Target = [f32];

    fn deref(&self) -> &[f32] {
        self.as_slice()
    }
}

impl std::ops::DerefMut for Aligned {
    fn deref_mut(&mut self) -> &mut [f32] {
        self.as_mut()
    }
}

struct Team<'a> {
    model: &'a Model,
    prefix: String,
    fast: ops::fast::FastOps,
}

impl<'a> Team<'a> {
    fn new(model: &'a Model, layer: usize) -> Result<Self, Error> {
        Ok(Self {
            model,
            prefix: format!("encoder.layers.{layer}"),
            fast: ops::fast::FastOps::new().ok_or(Error::UnsupportedBackend)?,
        })
    }
}

pub(super) fn layer(
    model: &Model,
    layer: usize,
    input: &Encoded,
    positions: &[f32],
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<Vec<f32>, Error> {
    let mut x = Aligned::overwritten(input.data.len());
    x.as_mut().copy_from_slice(&input.data);
    let positions = Positions::Table(positions);
    Ok(layer_in_place(model, layer, x, input.valid_frames, positions, cancelled)?.into_vec())
}

/// All encoder layers in order. The hidden state stays in a recycled aligned
/// buffer from one layer to the next instead of being copied out to a `Vec`
/// and back in for every layer.
pub(super) fn layers(
    model: &Model,
    input: &Encoded,
    positions: Positions<'_>,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<Vec<f32>, Error> {
    let mut x = Aligned::overwritten(input.data.len());
    x.as_mut().copy_from_slice(&input.data);
    for layer in 0..24 {
        if cancelled() {
            return Err(Error::Cancelled);
        }
        x = layer_in_place(model, layer, x, input.valid_frames, positions, cancelled)?;
    }
    Ok(x.into_vec())
}

fn layer_in_place(
    model: &Model,
    layer: usize,
    mut x: Aligned,
    valid: usize,
    positions: Positions<'_>,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<Aligned, Error> {
    let team = Team::new(model, layer)?;
    let positions = positions.layer(layer);
    team.ffn_residual("feed_forward1", "norm_feed_forward1", x.as_mut())?;
    #[cfg(target_arch = "x86_64")]
    if team.prefix != "encoder.layers.17" {
        team.attention_residual(x.as_mut(), valid, positions, cancelled)?;
        let y = team.conv(team.norm("norm_conv", x.as_slice())?.as_slice(), valid)?;
        residual(x.as_mut(), y.as_slice(), 1.0)?;
        team.ffn_residual("feed_forward2", "norm_feed_forward2", x.as_mut())?;
        return team.norm("norm_out", x.as_slice());
    }
    let y = team.attention(
        &team.norm("norm_self_att", x.as_slice())?,
        valid,
        positions,
        cancelled,
    )?;
    residual(x.as_mut(), y.as_slice(), 1.0)?;
    let y = team.conv(team.norm("norm_conv", x.as_slice())?.as_slice(), valid)?;
    residual(x.as_mut(), y.as_slice(), 1.0)?;
    team.ffn_residual("feed_forward2", "norm_feed_forward2", x.as_mut())?;
    team.norm("norm_out", x.as_slice())
}

/// Output columns per task for f32 GEMMs that stream large weight panels: two
/// 16-column-aligned blocks per worker, so each weight is read once per call.
#[cfg(target_arch = "x86_64")]
fn column_block(n: usize) -> usize {
    (n / 16).div_ceil(2 * rayon::current_num_threads()).max(1) * 16
}

fn row_block(rows: usize, tile: usize) -> usize {
    rows.div_ceil(rayon::current_num_threads() * tile).max(1) * tile
}

pub(super) fn input_projection(
    input: &[f32],
    weights: &matmul::F32Weights,
    n: usize,
    k: usize,
    bias: Option<&[f32]>,
    backend: matmul::Backend,
) -> Result<Vec<f32>, Error> {
    let rows = input.len() / k;
    let mut output = ops::zeros(rows.checked_mul(n).ok_or(Error::Limit)?)?;
    #[cfg(target_arch = "x86_64")]
    {
        let out = Shared::new(&mut output, n)?;
        let width = column_block(n);
        trace::region(Site::InputProjection, || {
            (0..n.div_ceil(width))
                .into_par_iter()
                .try_for_each(|block| {
                    trace::task(|| {
                        let cols = block * width..((block + 1) * width).min(n);
                        with_tile(rows * cols.len(), |tile| {
                            matmul::linear_f32_weights_outputs(
                                input,
                                rows,
                                weights,
                                cols.clone(),
                                k,
                                bias,
                                tile,
                                backend,
                            )?;
                            // SAFETY: every block writes only its own columns.
                            unsafe { Sink::Store(out).write(0..rows, cols, tile) }
                        })
                    })
                })
        })?;
        Ok(output)
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let block = row_block(rows, 2);
        trace::region(Site::InputProjection, || {
            input
                .par_chunks(block * k)
                .zip_eq(output.par_chunks_mut(block * n))
                .try_for_each(|(x, y)| {
                    trace::task(|| {
                        matmul::linear_f32_weights(x, x.len() / k, weights, n, k, bias, y, backend)
                    })
                })
        })?;
        Ok(output)
    }
}

impl Model {
    pub(super) fn team_subsample(
        &self,
        x: &[f32],
        shape: ops::Shape2d,
        weight: &matmul::F32Weights,
        bias: &[f32],
    ) -> Result<Vec<f32>, matmul::Error> {
        let rows = shape
            .time
            .checked_mul(shape.frequency)
            .ok_or(matmul::Error::Shape)?;
        let n = 256;
        let k = shape.channels;
        let tier = self.f32_tier();
        matmul::fast::prepare(weight, n, k, tier)?;
        let mut output = Aligned::new(rows * n);
        #[cfg(target_arch = "x86_64")]
        let block = rows
            .div_ceil(FRONTEND_TASKS_PER_THREAD * rayon::current_num_threads() * 6)
            .max(1)
            * 6;
        #[cfg(not(target_arch = "x86_64"))]
        let block = row_block(rows, matmul::fast::rows_per_call(tier));
        trace::region(Site::Subsample, || {
            x.par_chunks(block * k)
                .zip(output.as_mut().par_chunks_mut(block * n))
                .try_for_each(|(x, y)| {
                    trace::task(|| {
                        matmul::fast::linear(
                            x,
                            x.len() / k,
                            weight,
                            n,
                            k,
                            Some(bias),
                            y,
                            self.backend(),
                            tier,
                        )
                    })
                })
        })?;
        Ok(output.into_vec())
    }
}

pub(super) fn strided_conv2d(
    x: &[f32],
    shape: ops::Shape2d,
    weights: &[f32],
    bias: &[f32],
    config: ops::Conv2d,
    depthwise: bool,
) -> Result<Vec<f32>, Error> {
    let channels = if depthwise { shape.channels } else { 256 };
    let output = config.output_shape(shape, channels)?;
    if config.kernel[0] != 3 || config.stride[0] != 2 || config.padding[0] != [1, 1] {
        return Err(Error::Shape);
    }
    let input_row = shape.frequency * shape.channels;
    let output_row = output.frequency * channels;
    if x.len() != shape.elements()? {
        return Err(Error::Shape);
    }
    let rows = output.time.div_ceil(rayon::current_num_threads()).max(1);
    let mut result = ops::zeros(output.elements()?)?;
    trace::region(Site::StridedConv, || {
        result
            .par_chunks_mut(rows * output_row)
            .enumerate()
            .try_for_each(|(index, dst)| {
                trace::task(|| {
                    let first = index * rows;
                    let last = first + dst.len() / output_row;
                    let (start, end, local) =
                        strided_window(first..last, output.time, shape.time, config);
                    let part = ops::Shape2d {
                        time: end - start,
                        ..shape
                    };
                    let input = &x[start * input_row..end * input_row];
                    if depthwise {
                        ops::depthwise_conv2d_into(input, part, weights, bias, local, dst)
                    } else {
                        ops::conv2d_subsample_into(input, part, weights, bias, local, dst)
                    }
                })
            })
    })?;
    Ok(result)
}

/// Input rows `start..end` and the padding that make a 3x3 stride-2
/// convolution produce exactly output rows `rows` of `output_time`.
fn strided_window(
    rows: std::ops::Range<usize>,
    output_time: usize,
    input_time: usize,
    config: ops::Conv2d,
) -> (usize, usize, ops::Conv2d) {
    let start = (2 * rows.start).saturating_sub(1);
    let end = if rows.end == output_time {
        input_time
    } else {
        2 * rows.end
    };
    let local = ops::Conv2d {
        padding: [
            [
                usize::from(rows.start == 0),
                usize::from(rows.end == output_time),
            ],
            config.padding[1],
        ],
        ..config
    };
    (start, end, local)
}

/// Frontend weights in graph order: the strided convolution, the two
/// depthwise convolutions and the two pointwise convolutions.
pub(super) struct Frontend<'a> {
    pub(super) conv: (&'a [f32], &'a [f32]),
    pub(super) depthwise: [(&'a [f32], &'a [f32]); 2],
    pub(super) pointwise: [(&'a matmul::F32Weights, &'a [f32]); 2],
    pub(super) backend: matmul::Backend,
    pub(super) tier: matmul::F32Tier,
}

const FRONTEND_TILE: usize = 4;
const STRIDED: ops::Conv2d = ops::Conv2d {
    kernel: [3, 3],
    stride: [2, 2],
    padding: [[1, 1], [1, 1]],
};

enum Stop {
    NonFinite,
    Failed(Error),
}

impl From<ops::Error> for Stop {
    fn from(error: ops::Error) -> Self {
        Self::Failed(error.into())
    }
}

impl From<matmul::Error> for Stop {
    fn from(error: matmul::Error) -> Self {
        match error {
            matmul::Error::NonFinite => Self::NonFinite,
            error => Self::Failed(error.into()),
        }
    }
}

/// The whole subsampling stack, tiled by output frame: each task runs every
/// stage on its own frames plus the halo rows the strided stages need, so
/// intermediates stay in cache and there is one join. Every value is computed
/// by the same kernel and order as the stage-by-stage path. `None` means a
/// pointwise input was not finite; the caller then takes the stage-by-stage
/// path, which owns that fallback.
pub(super) fn frontend(
    features: &[f32],
    frames: usize,
    weights: &Frontend,
) -> Result<Option<(Vec<f32>, usize)>, Error> {
    let s0 = ops::Shape2d {
        time: frames,
        frequency: 128,
        channels: 1,
    };
    let s1 = STRIDED.output_shape(s0, 256)?;
    let s2 = STRIDED.output_shape(s1, 256)?;
    let s3 = STRIDED.output_shape(s2, 256)?;
    if features.len() != s0.elements()? || s3.frequency * 256 != 4096 {
        return Err(Error::Shape);
    }
    for (weight, _) in weights.pointwise {
        matmul::fast::prepare(weight, 256, 256, weights.tier)?;
    }
    let mut flattened = ops::zeros(s3.elements()?)?;
    let tile = s3
        .time
        .div_ceil(rayon::current_num_threads())
        .clamp(1, FRONTEND_TILE);
    let result = trace::region(Site::Frontend, || {
        flattened
            .par_chunks_mut(tile * 4096)
            .enumerate()
            .try_for_each(|(index, dst)| {
                trace::task(|| {
                    let first = index * tile;
                    frontend_tile(
                        features,
                        [s0, s1, s2, s3],
                        first..first + dst.len() / 4096,
                        weights,
                        dst,
                    )
                })
            })
    });
    match result {
        Ok(()) => Ok(Some((flattened, s3.time))),
        Err(Stop::NonFinite) => Ok(None),
        Err(Stop::Failed(error)) => Err(error),
    }
}

fn frontend_tile(
    features: &[f32],
    shapes: [ops::Shape2d; 4],
    rows: std::ops::Range<usize>,
    weights: &Frontend,
    dst: &mut [f32],
) -> Result<(), Stop> {
    let [s0, s1, s2, s3] = shapes;
    let (a2, b2, local3) = strided_window(rows.clone(), s3.time, s2.time, STRIDED);
    let (a1, b1, local2) = strided_window(a2..b2, s2.time, s1.time, STRIDED);
    let (a0, b0, local1) = strided_window(a1..b1, s1.time, s0.time, STRIDED);
    let part = |shape: ops::Shape2d, time: usize| ops::Shape2d { time, ..shape };

    let mut y1 = ops::zeros((b1 - a1) * s1.frequency * 256)?;
    let (w, b) = weights.conv;
    ops::conv2d_subsample_into(
        &features[a0 * 128..b0 * 128],
        part(s0, b0 - a0),
        w,
        b,
        local1,
        &mut y1,
    )?;
    relu(&mut y1);

    let mut y2 = ops::zeros((b2 - a2) * s2.frequency * 256)?;
    let (w, b) = weights.depthwise[0];
    ops::depthwise_conv2d_into(&y1, part(s1, b1 - a1), w, b, local2, &mut y2)?;
    drop(y1);
    let mut y3 = ops::zeros(y2.len())?;
    let (w, b) = weights.pointwise[0];
    let m = y2.len() / 256;
    matmul::fast::linear(
        &y2,
        m,
        w,
        256,
        256,
        Some(b),
        &mut y3,
        weights.backend,
        weights.tier,
    )?;
    relu(&mut y3);

    let frames = rows.end - rows.start;
    let (w, b) = weights.depthwise[1];
    ops::depthwise_conv2d_into(
        &y3,
        part(s2, b2 - a2),
        w,
        b,
        local3,
        &mut y2[..frames * s3.frequency * 256],
    )?;
    let y4 = &y2[..frames * s3.frequency * 256];
    let (w, b) = weights.pointwise[1];
    matmul::fast::linear(
        y4,
        y4.len() / 256,
        w,
        256,
        256,
        Some(b),
        &mut y3[..y4.len()],
        weights.backend,
        weights.tier,
    )?;
    let y5 = &mut y3[..y4.len()];
    relu(y5);
    for (t, row) in dst.chunks_exact_mut(4096).enumerate() {
        for c in 0..256 {
            for f in 0..16 {
                row[c * 16 + f] = y5[(t * 16 + f) * 256 + c];
            }
        }
    }
    Ok(())
}

fn relu(values: &mut [f32]) {
    for value in values {
        *value = value.max(0.0);
    }
}

pub(super) fn position_encoding(frames: usize) -> Result<Vec<f32>, Error> {
    if frames == 0 {
        return Err(Error::Shape);
    }
    let count = frames
        .checked_mul(2)
        .and_then(|x| x.checked_sub(1))
        .and_then(|x| x.checked_mul(WIDTH))
        .ok_or(Error::Shape)?;
    let mut result = vec![0.0; count];
    let rows = row_block(count / WIDTH, 1);
    trace::region(Site::Position, || {
        result
            .par_chunks_mut(rows * WIDTH)
            .enumerate()
            .for_each(|(index, block)| {
                trace::task(|| {
                    for (offset, row) in block.chunks_exact_mut(WIDTH).enumerate() {
                        super::position_row(frames, index * rows + offset, row);
                    }
                })
            })
    });
    Ok(result)
}

pub(super) fn lstm_cells(
    gates: &[f32],
    recurrent: &[f32],
    previous: &[f32],
    cell: &mut [f32],
    hidden: &mut [f32],
) {
    let block = row_block(cell.len(), 8);
    trace::region(Site::LstmCells, || {
        cell.par_chunks_mut(block)
            .zip(hidden.par_chunks_mut(block))
            .enumerate()
            .for_each(|(index, (cell, hidden))| {
                trace::task(|| {
                    super::lstm_cell(gates, recurrent, previous, index * block, cell, hidden)
                })
            })
    });
}

pub(super) fn matvec_f32_reference(
    input: &[f32],
    weights: &matmul::F32Weights,
    n: usize,
    k: usize,
    bias: Option<&[f32]>,
    output: &mut [f32],
    backend: matmul::Backend,
) -> Result<(), matmul::Error> {
    if output.len() != n {
        return Err(matmul::Error::Shape);
    }
    let block = row_block(n, 4);
    trace::region(Site::MatvecF32, || {
        output
            .par_chunks_mut(block)
            .enumerate()
            .try_for_each(|(index, dst)| {
                trace::task(|| {
                    let start = index * block;
                    matmul::linear_f32_weights_outputs(
                        input,
                        1,
                        weights,
                        start..start + dst.len(),
                        k,
                        bias,
                        dst,
                        backend,
                    )
                })
            })
    })
}

pub(super) fn matvec_q8(
    input: &matmul::Q8Rows,
    weights: &matmul::Q8Weights,
    bias: &[f32],
    output: &mut [f32],
    backend: matmul::Backend,
) -> Result<(), matmul::Error> {
    let block = row_block(output.len(), 4);
    trace::region(Site::MatvecQ8, || {
        output
            .par_chunks_mut(block)
            .enumerate()
            .try_for_each(|(index, dst)| {
                trace::task(|| {
                    let start = index * block;
                    matmul::linear_q8_weights_outputs(
                        input,
                        weights,
                        start..start + dst.len(),
                        Some(bias),
                        dst,
                        backend,
                    )
                })
            })
    })
}

fn residual(x: &mut [f32], y: &[f32], factor: f32) -> Result<(), Error> {
    let block = row_block(x.len() / WIDTH, 4) * WIDTH;
    trace::region(Site::Residual, || {
        x.par_chunks_mut(block)
            .zip(y.par_chunks(block))
            .try_for_each(|(x, y)| trace::task(|| add_scaled(x, y, factor)))
    })
}

impl Team<'_> {
    fn get(&self, name: &str, suffix: &str) -> Result<&[f32], Error> {
        self.model.f32(&format!("{}.{name}.{suffix}", self.prefix))
    }

    fn norm(&self, name: &str, input: &[f32]) -> Result<Aligned, Error> {
        let weight = self.get(name, "weight")?;
        let bias = self.get(name, "bias")?;
        let block = row_block(input.len() / WIDTH, 4) * WIDTH;
        let mut output = Aligned::overwritten(input.len());
        trace::region(Site::Norm, || {
            output
                .as_mut()
                .par_chunks_mut(block)
                .zip(input.par_chunks(block))
                .try_for_each(|(dst, x)| {
                    trace::task(|| {
                        let y = self.fast.layer_norm(x, WIDTH, weight, bias, 1e-5)?;
                        dst.copy_from_slice(&y);
                        Ok::<_, Error>(())
                    })
                })
        })?;
        Ok(output)
    }

    fn affine(
        &self,
        input: &[f32],
        k: usize,
    ) -> Result<Vec<matmul::affine::AffineActivations>, Error> {
        let m = input.len() / k;
        #[cfg(all(kleidiai_sme, feature = "arm-bench"))]
        if self.model.int8_sme() {
            return Ok(matmul::affine::quantize_shared_chunks_rows(
                input,
                m,
                k,
                AFFINE_TILE,
                self.model.backend(),
                255,
            )?);
        }
        Ok(matmul::affine::quantize_shared_chunks(
            input,
            m,
            k,
            AFFINE_TILE,
            self.model.backend(),
            255,
            true,
        )?)
    }

    fn project(
        &self,
        name: &str,
        input: &[f32],
        shared: Option<&[matmul::affine::AffineActivations]>,
    ) -> Result<Aligned, Error> {
        let name = format!("{}.{name}", self.prefix);
        let tensor = self
            .model
            .weights
            .tensor(&format!("{name}.weight"))
            .map_err(|_| Error::Weights)?;
        let n = tensor.shape[0];
        let k = tensor.shape[1..]
            .iter()
            .try_fold(1usize, |v, &x| v.checked_mul(x))
            .ok_or(Error::Shape)?;
        if !n.is_multiple_of(16) || !k.is_multiple_of(16) || !input.len().is_multiple_of(k) {
            return Err(Error::Shape);
        }
        let m = input.len() / k;
        let backend = self.model.backend();
        let mut output = Aligned::overwritten(m * n);
        if let TensorData::PackedAffine(weight) = &tensor.data {
            if weight.rows() != n || weight.cols() != k {
                return Err(Error::Weights);
            }
            let owned;
            let input = match shared {
                Some(a) => a,
                None => {
                    owned = self.affine(input, k)?;
                    &owned
                }
            };
            #[cfg(kleidiai_sme)]
            if weight.uses_sme() {
                matmul::affine::linear_affine_sme_chunks(input, weight, None, output.as_mut())?;
                return Ok(output);
            }
            trace::region(Site::ProjectAffine, || {
                input
                    .par_iter()
                    .zip_eq(output.as_mut().par_chunks_mut(AFFINE_TILE * n))
                    .try_for_each(|(x, y)| {
                        trace::task(|| {
                            matmul::affine::linear_affine_widened(
                                x,
                                weight,
                                0..y.len() / n,
                                None,
                                y,
                                backend,
                            )
                        })
                    })
            })?;
            return Ok(output);
        }
        match &tensor.data {
            #[cfg(target_arch = "x86_64")]
            TensorData::F32(weights) => {
                matmul::fast::prepare(weights, n, k, self.model.f32_tier())?;
                matmul::finite(input)?;
                let out = Shared::new(output.as_mut(), n)?;
                let width = column_block(n);
                trace::region(Site::ProjectF32, || {
                    (0..n.div_ceil(width))
                        .into_par_iter()
                        .try_for_each(|block| {
                            trace::task(|| {
                                let cols = block * width..((block + 1) * width).min(n);
                                // SAFETY: `out` holds the `m` x `n` output and
                                // every block writes only its own columns.
                                unsafe {
                                    matmul::fast::linear_columns_in_place(
                                        input,
                                        m,
                                        weights,
                                        n,
                                        k,
                                        cols,
                                        out.as_mut_ptr(),
                                        out.rows() * out.cols(),
                                        backend,
                                    )
                                }
                            })
                        })
                })?;
                matmul::finite(output.as_slice())?;
            }
            #[cfg(not(target_arch = "x86_64"))]
            TensorData::F32(weights) => {
                let tier = self.model.f32_tier();
                matmul::fast::prepare(weights, n, k, tier)?;
                let block = matmul::fast::rows_per_call(tier);
                trace::region(Site::ProjectF32, || {
                    input
                        .par_chunks(block * k)
                        .zip(output.as_mut().par_chunks_mut(block * n))
                        .try_for_each(|(x, y)| {
                            trace::task(|| {
                                matmul::fast::linear(
                                    x,
                                    x.len() / k,
                                    weights,
                                    n,
                                    k,
                                    None,
                                    y,
                                    backend,
                                    tier,
                                )
                            })
                        })
                })?;
            }
            TensorData::RowQ8(weights) => {
                let block = AFFINE_TILE;
                trace::region(Site::ProjectQ8, || {
                    input
                        .par_chunks(block * k)
                        .zip(output.as_mut().par_chunks_mut(block * n))
                        .try_for_each(|(x, y)| {
                            trace::task(|| {
                                let q = matmul::quantize_rows(x, x.len() / k, k)?;
                                matmul::linear_q8_weights(&q, weights, None, y, backend)
                            })
                        })
                })?;
            }
            _ => return Err(Error::Weights),
        }
        Ok(output)
    }

    fn ffn(&self, name: &str, input: &[f32]) -> Result<Aligned, Error> {
        let mut hidden = self.project(&format!("{name}.linear1"), input, None)?;
        self.silu(hidden.as_mut());
        self.project(&format!("{name}.linear2"), hidden.as_slice(), None)
    }

    fn ffn_residual(&self, name: &str, norm: &str, x: &mut [f32]) -> Result<(), Error> {
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        if self.prefix != "encoder.layers.17" {
            let get = |part| {
                let tensor = self
                    .model
                    .weights
                    .tensor(&format!("{}.{name}.{part}.weight", self.prefix))
                    .map_err(|_| Error::Weights)?;
                let TensorData::PackedAffine(weight) = &tensor.data else {
                    return Err(Error::Weights);
                };
                Ok(weight)
            };
            return Self::ffn_affine_residual(
                &self.fast,
                self.model.backend(),
                (self.get(norm, "weight")?, self.get(norm, "bias")?),
                x,
                get("linear1")?,
                get("linear2")?,
                (255, true),
            );
        }
        let y = self.ffn(name, self.norm(norm, x)?.as_slice())?;
        residual(x, y.as_slice(), 0.5)
    }

    #[cfg(target_arch = "x86_64")]
    fn ffn_affine_residual(
        fast: &ops::fast::FastOps,
        backend: matmul::Backend,
        (gamma, beta): (&[f32], &[f32]),
        x: &mut [f32],
        up: &matmul::affine::AffineWeights,
        down: &matmul::affine::AffineWeights,
        (max_code, k4): (i32, bool),
    ) -> Result<(), Error> {
        use matmul::affine::{
            linear_affine_columns, params_from_extrema, quantize_fixed_chunk, shared_extrema,
        };
        let hidden = up.rows();
        if x.is_empty()
            || !x.len().is_multiple_of(WIDTH)
            || up.cols() != WIDTH
            || down.cols() != hidden
            || down.rows() != WIDTH
        {
            return Err(Error::Shape);
        }
        let mut normalized = Aligned::overwritten(x.len());
        let width_stride = AFFINE_TILE * WIDTH;
        let input_range = trace::region(Site::FfnNorm, || {
            normalized
                .as_mut()
                .par_chunks_mut(width_stride)
                .zip(x.par_chunks(width_stride))
                .map(|(out, x)| {
                    trace::task(|| {
                        fast.layer_norm_into(x, WIDTH, gamma, beta, 1e-5, out)?;
                        Ok::<_, Error>(shared_extrema(out)?)
                    })
                })
                .try_reduce(
                    || (0.0_f32, 0.0_f32),
                    |a, b| Ok((a.0.min(b.0), a.1.max(b.1))),
                )
        })?;
        let input_params = params_from_extrema(input_range.0, input_range.1, max_code)?;
        let rows = x.len() / WIDTH;
        let mut intermediate = Aligned::overwritten(rows * hidden);
        let up_out = Shared::new(intermediate.as_mut(), hidden)?;
        let packed = PerTile::new(rows);
        let hidden_range = trace::region(Site::FfnUp, || {
            for_each_share(rows, hidden, |r, c| {
                let q = packed.get(&r, || {
                    let input = &normalized.as_slice()[r.start * WIDTH..r.end * WIDTH];
                    Ok(quantize_fixed_chunk(
                        input,
                        WIDTH,
                        input_params,
                        max_code,
                        k4,
                    )?)
                })?;
                with_tile(r.len() * c.len(), |tile| {
                    linear_affine_columns(q, up, 0..r.len(), c.clone(), None, tile, backend)?;
                    fast.silu_in_place(tile);
                    let range = shared_extrema(tile)?;
                    // SAFETY: `for_each_share` hands this call a disjoint rectangle.
                    unsafe { Sink::Store(up_out).write(r, c, tile) }?;
                    Ok(range)
                })
            })
        })?;
        let hidden_params = params_from_extrema(hidden_range.0, hidden_range.1, max_code)?;
        let down_out = Shared::new(x, WIDTH)?;
        let packed = PerTile::new(rows);
        trace::region(Site::FfnDown, || {
            for_each_share(rows, WIDTH, |r, c| {
                let q = packed.get(&r, || {
                    let input = &intermediate.as_slice()[r.start * hidden..r.end * hidden];
                    Ok(quantize_fixed_chunk(
                        input,
                        hidden,
                        hidden_params,
                        max_code,
                        k4,
                    )?)
                })?;
                with_tile(r.len() * c.len(), |tile| {
                    linear_affine_columns(q, down, 0..r.len(), c.clone(), None, tile, backend)?;
                    // SAFETY: `for_each_share` hands this call a disjoint rectangle.
                    unsafe { Sink::Add(down_out, 0.5).write(r, c, tile) }?;
                    Ok((0.0, 0.0))
                })
            })
        })?;
        Ok(())
    }

    #[cfg(target_arch = "aarch64")]
    fn ffn_affine_residual(
        fast: &ops::fast::FastOps,
        backend: matmul::Backend,
        (gamma, beta): (&[f32], &[f32]),
        x: &mut [f32],
        up: &matmul::affine::AffineWeights,
        down: &matmul::affine::AffineWeights,
        (max_code, k4): (i32, bool),
    ) -> Result<(), Error> {
        use matmul::affine::{
            linear_affine_widened, params_from_extrema, quantize_fixed_chunk, shared_extrema,
        };
        let hidden = up.rows();
        if x.is_empty()
            || !x.len().is_multiple_of(WIDTH)
            || up.cols() != WIDTH
            || down.cols() != hidden
            || down.rows() != WIDTH
        {
            return Err(Error::Shape);
        }
        let mut normalized = Aligned::overwritten(x.len());
        let width_stride = AFFINE_TILE * WIDTH;
        let input_range = normalized
            .as_mut()
            .par_chunks_mut(width_stride)
            .zip(x.par_chunks(width_stride))
            .map(|(out, x)| {
                fast.layer_norm_into(x, WIDTH, gamma, beta, 1e-5, out)?;
                Ok::<_, Error>(shared_extrema(out)?)
            })
            .try_reduce(|| (0.0, 0.0), |a, b| Ok((a.0.min(b.0), a.1.max(b.1))))?;
        let input_params = params_from_extrema(input_range.0, input_range.1, max_code)?;
        let mut intermediate = Aligned::overwritten(x.len() / WIDTH * hidden);
        #[cfg(kleidiai_sme)]
        if up.uses_sme() && down.uses_sme() {
            use matmul::affine::{linear_affine_sme_chunks, quantize_fixed_chunk_rows};
            let q = normalized
                .as_slice()
                .par_chunks(width_stride)
                .map(|input| quantize_fixed_chunk_rows(input, WIDTH, input_params, max_code))
                .collect::<Result<Vec<_>, _>>()?;
            linear_affine_sme_chunks(&q, up, None, intermediate.as_mut())?;
            let hidden_range = intermediate
                .as_mut()
                .par_chunks_mut(AFFINE_TILE * hidden)
                .map(|out| {
                    fast.silu_in_place(out);
                    Ok::<_, Error>(shared_extrema(out)?)
                })
                .try_reduce(|| (0.0, 0.0), |a, b| Ok((a.0.min(b.0), a.1.max(b.1))))?;
            let hidden_params = params_from_extrema(hidden_range.0, hidden_range.1, max_code)?;
            let q = intermediate
                .as_slice()
                .par_chunks(AFFINE_TILE * hidden)
                .map(|input| quantize_fixed_chunk_rows(input, hidden, hidden_params, max_code))
                .collect::<Result<Vec<_>, _>>()?;
            let mut projected = Aligned::overwritten(x.len());
            linear_affine_sme_chunks(&q, down, None, projected.as_mut())?;
            return x
                .par_chunks_mut(width_stride)
                .zip(projected.as_slice().par_chunks(width_stride))
                .try_for_each(|(dst, src)| add_scaled(dst, src, 0.5));
        }
        let hidden_range = intermediate
            .as_mut()
            .par_chunks_mut(AFFINE_TILE * hidden)
            .zip(normalized.as_slice().par_chunks(width_stride))
            .map(|(out, input)| {
                let q = quantize_fixed_chunk(input, WIDTH, input_params, max_code, k4)?;
                linear_affine_widened(&q, up, 0..input.len() / WIDTH, None, out, backend)?;
                fast.silu_in_place(out);
                Ok::<_, Error>(shared_extrema(out)?)
            })
            .try_reduce(|| (0.0, 0.0), |a, b| Ok((a.0.min(b.0), a.1.max(b.1))))?;
        let hidden_params = params_from_extrema(hidden_range.0, hidden_range.1, max_code)?;
        x.par_chunks_mut(width_stride)
            .zip(intermediate.as_slice().par_chunks(AFFINE_TILE * hidden))
            .try_for_each_init(
                || vec![0.0; width_stride],
                |scratch, (dst, input)| {
                    let q = quantize_fixed_chunk(input, hidden, hidden_params, max_code, k4)?;
                    let scratch = &mut scratch[..dst.len()];
                    linear_affine_widened(&q, down, 0..dst.len() / WIDTH, None, scratch, backend)?;
                    add_scaled(dst, scratch, 0.5)
                },
            )
    }

    fn silu(&self, input: &mut [f32]) {
        let stride = row_block(input.len() / WIDTH, 4) * WIDTH;
        trace::region(Site::Silu, || {
            input
                .par_chunks_mut(stride)
                .for_each(|x| trace::task(|| self.fast.silu_in_place(x)))
        });
    }

    fn attention(
        &self,
        input: &[f32],
        valid: usize,
        positions: LayerPositions<'_>,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<Aligned, Error> {
        let frames = input.len() / WIDTH;
        let quantized = if self.prefix != "encoder.layers.17" {
            Some(self.affine(input, WIDTH)?)
        } else {
            None
        };
        let project = |name| self.project(name, input, quantized.as_deref());
        let q = project("self_attn.linear_q")?;
        let k = project("self_attn.linear_k")?;
        let v = project("self_attn.linear_v")?;
        let projected;
        let p = match positions {
            LayerPositions::Projected(p) => p,
            LayerPositions::Table(table) => {
                projected = self.project("self_attn.linear_pos", table, None)?;
                projected.as_slice()
            }
        };
        let (context, _) = self.attend(
            [q.as_slice(), k.as_slice(), v.as_slice(), p],
            frames,
            valid,
            cancelled,
        )?;
        self.project("self_attn.linear_out", context.as_slice(), None)
    }

    fn attend(
        &self,
        [q, k, v, p]: [&[f32]; 4],
        frames: usize,
        valid: usize,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<(Aligned, (f32, f32)), Error> {
        let u = self.get("self_attn", "pos_bias_u")?;
        let b = self.get("self_attn", "pos_bias_v")?;
        #[cfg(kleidiai_sme)]
        if self.model.f32_tier() == matmul::F32Tier::Sme2 {
            use super::sme_attention::{Scratch, SmeAttention, HEADS, HEAD_DIM};
            let pack = SmeAttention::new(k, p, v, frames, valid)?;
            let heads = (0..HEADS)
                .into_par_iter()
                .map_init(Scratch::default, |scratch, head| {
                    if cancelled() {
                        return Err(Error::Cancelled);
                    }
                    let mut out = vec![0.0; valid * HEAD_DIM];
                    pack.head(q, u, b, head, &self.fast, scratch, &mut out)?;
                    Ok(out)
                })
                .collect::<Result<Vec<_>, Error>>()?;
            let mut context = Aligned::new(frames * WIDTH);
            for (head, source) in heads.iter().enumerate() {
                for (row, source) in context
                    .as_mut()
                    .chunks_exact_mut(WIDTH)
                    .zip(source.chunks_exact(HEAD_DIM))
                {
                    row[head * HEAD_DIM..(head + 1) * HEAD_DIM].copy_from_slice(source);
                }
            }
            return Ok((context, (0.0, 0.0)));
        }
        let pack = FastAttention::new_team(k, p, v, frames, valid).ok_or(Error::Shape)?;
        let mut context = Aligned::new(frames * WIDTH);
        let range = trace::region(Site::Attention, || {
            context.as_mut()[..valid * WIDTH]
                .par_chunks_mut(QUERY_TILE * WIDTH)
                .enumerate()
                .map_init(
                    || {
                        (
                            vec![0.0; QUERY_TILE * frames],
                            vec![0.0; QUERY_TILE * frames],
                        )
                    },
                    |(scores, probs), (block, dst)| {
                        trace::task(|| {
                            if cancelled() {
                                return Err(Error::Cancelled);
                            }
                            let count = dst.len() / WIDTH * frames;
                            let scores = &mut scores[..count];
                            let probs = &mut probs[..count];
                            for head in 0..8 {
                                pack.scores(q, u, b, block * QUERY_TILE, head, scores);
                                for row in scores.chunks_exact_mut(frames) {
                                    row[valid..].fill(f32::NEG_INFINITY);
                                }
                                self.fast.softmax_into(scores, frames, probs)?;
                                pack.av_local(probs, head, dst);
                            }
                            #[cfg(target_arch = "x86_64")]
                            return Ok::<_, Error>(matmul::affine::shared_extrema(dst)?);
                            #[cfg(not(target_arch = "x86_64"))]
                            Ok::<_, Error>((0.0_f32, 0.0_f32))
                        })
                    },
                )
                .try_reduce(
                    || (0.0_f32, 0.0_f32),
                    |a, b| Ok((a.0.min(b.0), a.1.max(b.1))),
                )
        })?;
        Ok((context, range))
    }

    fn conv(&self, input: &[f32], valid: usize) -> Result<Aligned, Error> {
        let x = self.project("conv.pointwise_conv1", input, None)?;
        let mixed = self.glu_depthwise(&x, input.len() / WIDTH, valid)?;
        self.project("conv.pointwise_conv2", mixed.as_slice(), None)
    }

    fn glu_depthwise(&self, x: &[f32], frames: usize, valid: usize) -> Result<Aligned, Error> {
        let block = row_block(frames, 4);
        let mut y = Aligned::overwritten(frames * WIDTH);
        trace::region(Site::ConvGlu, || {
            y.as_mut()
                .par_chunks_mut(block * WIDTH)
                .zip(x.par_chunks(block * 2 * WIDTH))
                .try_for_each(|(dst, x)| {
                    trace::task(|| {
                        let z = self.fast.glu(x, 2 * WIDTH)?;
                        dst.copy_from_slice(&z);
                        Ok::<_, Error>(())
                    })
                })
        })?;
        y.as_mut()[valid * WIDTH..].fill(0.0);
        let y = y.as_slice();
        let weight = self.get("conv.depthwise_conv", "weight")?;
        let gamma = self.get("conv.batch_norm", "weight")?;
        let beta = self.get("conv.batch_norm", "bias")?;
        let mean = self.get("conv.batch_norm", "running_mean")?;
        let var = self.get("conv.batch_norm", "running_var")?;
        let mut mixed = Aligned::overwritten(y.len());
        trace::region(Site::ConvDepthwise, || {
            mixed
                .as_mut()
                .par_chunks_mut(block * WIDTH)
                .enumerate()
                .try_for_each(|(i, dst)| {
                    trace::task(|| {
                        let start = i * block;
                        let end = start + dst.len() / WIDTH;
                        let first = start.saturating_sub(4);
                        let last = (end + 4).min(frames);
                        let z = ops::depthwise_conv1d(
                            &y[first * WIDTH..last * WIDTH],
                            last - first,
                            WIDTH,
                            weight,
                            None,
                            ops::Conv1d {
                                kernel: 9,
                                stride: 1,
                                padding: [4, 4],
                            },
                        )?;
                        let cut = (start - first) * WIDTH;
                        let mut z = ops::batch_norm(
                            &z[cut..cut + dst.len()],
                            WIDTH,
                            gamma,
                            beta,
                            mean,
                            var,
                            1e-5,
                        )?;
                        self.fast.silu_in_place(&mut z);
                        dst.copy_from_slice(&z);
                        Ok::<_, Error>(())
                    })
                })
        })?;
        Ok(mixed)
    }

    #[cfg(target_arch = "x86_64")]
    fn packed(&self, name: &str) -> Result<&matmul::affine::AffineWeights, Error> {
        let tensor = self
            .model
            .weights
            .tensor(&format!("{}.{name}.weight", self.prefix))
            .map_err(|_| Error::Weights)?;
        let TensorData::PackedAffine(weight) = &tensor.data else {
            return Err(Error::Weights);
        };
        Ok(weight)
    }

    #[cfg(target_arch = "x86_64")]
    fn norm_extrema(
        &self,
        name: &str,
        input: &[f32],
        extra: Option<&[f32]>,
    ) -> Result<(Aligned, Extrema, Extrema), Error> {
        let weight = self.get(name, "weight")?;
        let bias = self.get(name, "bias")?;
        let block = row_block(input.len() / WIDTH, 4) * WIDTH;
        let mut output = Aligned::overwritten(input.len());
        let out = output.as_mut();
        let (range, extra) = trace::region(Site::Norm, || {
            rayon::join(
                || {
                    out.par_chunks_mut(block)
                        .zip(input.par_chunks(block))
                        .map(|(dst, x)| {
                            trace::task(|| {
                                let y = self.fast.layer_norm(x, WIDTH, weight, bias, 1e-5)?;
                                dst.copy_from_slice(&y);
                                Ok::<_, Error>(matmul::affine::shared_extrema(dst)?)
                            })
                        })
                        .try_reduce(|| (0.0, 0.0), |a, b| Ok(merge(a, b)))
                },
                || {
                    extra.map_or(Ok((0.0, 0.0)), |extra| {
                        extra
                            .par_chunks(block)
                            .map(|x| {
                                trace::task(|| Ok::<_, Error>(matmul::affine::shared_extrema(x)?))
                            })
                            .try_reduce(|| (0.0, 0.0), |a, b| Ok(merge(a, b)))
                    })
                },
            )
        });
        Ok((output, range?, extra?))
    }

    #[cfg(target_arch = "x86_64")]
    fn project_shared(
        &self,
        input: &[f32],
        range: Extrema,
        outputs: &[(&matmul::affine::AffineWeights, Sink<'_>)],
    ) -> Result<(), Error> {
        use matmul::affine::{linear_affine_columns, params_from_extrema, quantize_fixed_chunk};
        let (first, _) = outputs.first().ok_or(Error::Shape)?;
        let (n, k) = (first.rows(), first.cols());
        if input.is_empty()
            || !input.len().is_multiple_of(k)
            || !n.is_multiple_of(16)
            || !k.is_multiple_of(16)
            || outputs
                .iter()
                .any(|(w, sink)| w.rows() != n || w.cols() != k || !sink.fits(input.len() / k, n))
        {
            return Err(Error::Shape);
        }
        let params = params_from_extrema(range.0, range.1, 255)?;
        let packed = PerTile::new(input.len() / k);
        trace::region(Site::ProjectAffine, || {
            for_each_share(input.len() / k, n, |rows, cols| {
                let q = packed.get(&rows, || {
                    Ok(quantize_fixed_chunk(
                        &input[rows.start * k..rows.end * k],
                        k,
                        params,
                        255,
                        true,
                    )?)
                })?;
                with_tile(rows.len() * cols.len(), |tile| {
                    for (weight, sink) in outputs {
                        linear_affine_columns(
                            q,
                            weight,
                            0..rows.len(),
                            cols.clone(),
                            None,
                            tile,
                            BACKEND,
                        )?;
                        // SAFETY: `for_each_share` hands this call a disjoint rectangle.
                        unsafe { sink.write(rows.clone(), cols.clone(), tile) }?;
                    }
                    Ok((0.0, 0.0))
                })
            })
        })?;
        Ok(())
    }

    /// `linear_pos` of a position table, as this layer's attention projects it.
    #[cfg(target_arch = "x86_64")]
    fn project_positions(&self, table: &[f32], range: Extrema) -> Result<Aligned, Error> {
        if self.prefix == "encoder.layers.17" {
            return self.project("self_attn.linear_pos", table, None);
        }
        let wp = self.packed("self_attn.linear_pos")?;
        let mut p = Aligned::overwritten(table.len() / wp.cols() * wp.rows());
        self.project_shared(
            table,
            range,
            &[(wp, Sink::Store(Shared::new(p.as_mut(), wp.rows())?))],
        )?;
        Ok(p)
    }

    #[cfg(target_arch = "x86_64")]
    fn attention_residual(
        &self,
        x: &mut [f32],
        valid: usize,
        positions: LayerPositions<'_>,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<(), Error> {
        let frames = x.len() / WIDTH;
        let table = match positions {
            LayerPositions::Table(table) => Some(table),
            LayerPositions::Projected(_) => None,
        };
        let (normalized, range, position_range) = self.norm_extrema("norm_self_att", x, table)?;
        let weight = |name| self.packed(&format!("self_attn.{name}"));
        let (wq, wk, wv) = (
            weight("linear_q")?,
            weight("linear_k")?,
            weight("linear_v")?,
        );
        let wo = weight("linear_out")?;
        let mut q = Aligned::overwritten(frames * wq.rows());
        let mut k = Aligned::overwritten(frames * wk.rows());
        let mut v = Aligned::overwritten(frames * wv.rows());
        self.project_shared(
            normalized.as_slice(),
            range,
            &[
                (wq, Sink::Store(Shared::new(q.as_mut(), wq.rows())?)),
                (wk, Sink::Store(Shared::new(k.as_mut(), wk.rows())?)),
                (wv, Sink::Store(Shared::new(v.as_mut(), wv.rows())?)),
            ],
        )?;
        let projected;
        let p = match positions {
            LayerPositions::Projected(p) => p,
            LayerPositions::Table(table) => {
                projected = self.project_positions(table, position_range)?;
                projected.as_slice()
            }
        };
        let (context, range) = self.attend(
            [q.as_slice(), k.as_slice(), v.as_slice(), p],
            frames,
            valid,
            cancelled,
        )?;
        self.project_shared(
            context.as_slice(),
            range,
            &[(wo, Sink::Add(Shared::new(x, wo.rows())?, 1.0))],
        )
    }
}

#[cfg(target_arch = "x86_64")]
enum Sink<'a> {
    Store(Shared<'a>),
    Add(Shared<'a>, f32),
}

#[cfg(target_arch = "x86_64")]
impl Sink<'_> {
    fn shared(&self) -> &Shared<'_> {
        match self {
            Self::Store(out) | Self::Add(out, _) => out,
        }
    }

    fn fits(&self, rows: usize, cols: usize) -> bool {
        let out = self.shared();
        out.rows() == rows && out.cols() == cols
    }

    /// # Safety
    /// No other thread may write the (rows, cols) rectangle during the call;
    /// `for_each_share` hands each caller a disjoint one.
    unsafe fn write(
        &self,
        rows: std::ops::Range<usize>,
        cols: std::ops::Range<usize>,
        tile: &[f32],
    ) -> Result<(), Error> {
        let width = cols.len();
        if width == 0 || tile.len() != rows.len() * width {
            return Err(Error::Shape);
        }
        for (row, values) in rows.zip(tile.chunks_exact(width)) {
            unsafe {
                self.shared()
                    .with_segment(row, cols.clone(), |dst| match self {
                        Self::Store(_) => {
                            dst.copy_from_slice(values);
                            Ok(())
                        }
                        Self::Add(_, factor) => add_scaled(dst, values, *factor),
                    })
            }??;
        }
        Ok(())
    }
}

#[cfg(all(test, target_arch = "x86_64"))]
mod lifecycle_tests {
    use super::*;

    #[test]
    fn fast_pool_refuses_inherited_non_nearest_mode() {
        std::thread::spawn(|| {
            let mut mode = 0u32;
            unsafe { std::arch::asm!("stmxcsr [{}]", in(reg) &mut mode, options(nostack,preserves_flags)); }
            let alternate=mode | (1 << 13);
            unsafe { std::arch::asm!("ldmxcsr [{}]", in(reg) &alternate, options(nostack,preserves_flags)); }
            let rejected=matches!(Pool::new(4),Err(Error::Numerical));
            unsafe { std::arch::asm!("ldmxcsr [{}]", in(reg) &mode, options(nostack,preserves_flags)); }
            assert!(rejected);
            let normal=Pool::new(4).unwrap();
            assert_eq!(normal.install(rayon::current_num_threads), normal.info().workers as usize);
        }).join().unwrap();
    }
}

#[cfg(all(
    test,
    any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", feature = "arm-bench")
    )
))]
mod exact_team_tests {
    use super::*;

    #[cfg(target_arch = "x86_64")]
    const FAST: matmul::Backend = matmul::Backend::Avx2;
    #[cfg(target_arch = "aarch64")]
    const FAST: matmul::Backend = matmul::Backend::Neon;

    #[test]
    fn fused_affine_ffn_preserves_residual_bits_on_tails_and_worker_counts() {
        use matmul::affine::{linear_affine_widened, quantize_shared_chunks, AffineWeights};
        let Some(fast) = ops::fast::FastOps::new() else {
            return;
        };
        let backend = FAST;
        let hidden = 80;
        let weights = |n, k| {
            let raw: Vec<_> = (0..n * k).map(|i| (i * 131 + i / k * 5) as u8).collect();
            let scales: Vec<_> = (0..n).map(|i| (1 + i % 7) as f32 * 0.0007).collect();
            let zp: Vec<_> = (0..n).map(|i| (i * 19) as u8).collect();
            AffineWeights::pack(&raw, &scales, &zp, k).unwrap()
        };
        let up = weights(hidden, WIDTH);
        let down = weights(WIDTH, hidden);
        let beta = data(WIDTH, 13);
        for workers in [2, 4, 8] {
            let pool = Pool::new(workers).unwrap();
            pool.install(|| {
                for (frames, gain) in [(1, 1.0), (6, 1.0), (13, 1.0), (19, 17.0)] {
                    let mut source = data(frames * WIDTH, 19);
                    source[..WIDTH].fill(-0.0);
                    if frames > 6 {
                        source[WIDTH * 6] = 100.0;
                        source[WIDTH * 5] = -100.0;
                    }
                    let gamma = vec![gain; WIDTH];
                    let mut actual = source.clone();
                    let norm = fast
                        .layer_norm(&source, WIDTH, &gamma, &beta, 1e-5)
                        .unwrap();
                    let (mut h, mut y) = (vec![0.0; frames * hidden], vec![0.0; frames * WIDTH]);
                    let project = |input: &[f32], k, w: &AffineWeights, dst: &mut [f32]| {
                        let packed = quantize_shared_chunks(
                            input,
                            frames,
                            k,
                            AFFINE_TILE,
                            backend,
                            255,
                            false,
                        )
                        .unwrap();
                        for (a, out) in packed.iter().zip(dst.chunks_mut(AFFINE_TILE * w.rows())) {
                            linear_affine_widened(
                                a,
                                w,
                                0..out.len() / w.rows(),
                                None,
                                out,
                                backend,
                            )
                            .unwrap();
                        }
                    };
                    project(&norm, WIDTH, &up, &mut h);
                    fast.silu_in_place(&mut h);
                    project(&h, hidden, &down, &mut y);
                    add_scaled(&mut source, &y, 0.5).unwrap();
                    Team::ffn_affine_residual(
                        &fast,
                        backend,
                        (&gamma, &beta),
                        &mut actual,
                        &up,
                        &down,
                        (255, false),
                    )
                    .unwrap();
                    assert!(source
                        .iter()
                        .zip(actual)
                        .all(|(a, b)| a.to_bits() == b.to_bits()));
                }
                let mut invalid = vec![f32::NAN; WIDTH];
                let gamma = vec![1.0; WIDTH];
                assert!(Team::ffn_affine_residual(
                    &fast,
                    backend,
                    (&gamma, &beta),
                    &mut invalid,
                    &up,
                    &down,
                    (255, false),
                )
                .is_err());
                assert!(invalid.iter().all(|v| v.is_nan()));
            });
        }
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn fused_affine_ffn_matches_unfused_bits_on_every_arm_tier() {
        use matmul::affine::{linear_affine_widened, quantize_shared_chunks, AffineWeights};
        use matmul::Backend;
        let fast = ops::fast::FastOps::new().unwrap();
        let hidden = 80;
        for backend in [Backend::Neon, Backend::NeonDotprod, Backend::NeonI8mm] {
            if !backend.is_supported() {
                continue;
            }
            let weights = |n, k| {
                let raw: Vec<_> = (0..n * k).map(|i| (i * 131 + i / k * 5) as u8).collect();
                let scales: Vec<_> = (0..n).map(|i| (1 + i % 7) as f32 * 0.0007).collect();
                let zp: Vec<_> = (0..n).map(|i| (i * 19) as u8).collect();
                AffineWeights::pack_for_backend(&raw, &scales, &zp, k, 128, true, backend).unwrap()
            };
            let up = weights(hidden, WIDTH);
            let down = weights(WIDTH, hidden);
            let beta = data(WIDTH, 13);
            for workers in [1, 4] {
                Pool::new(workers).unwrap().install(|| {
                    for frames in [1, 6, 13, 19] {
                        let mut expected = data(frames * WIDTH, 29);
                        let mut actual = expected.clone();
                        let gamma = vec![1.5; WIDTH];
                        let norm = fast
                            .layer_norm(&expected, WIDTH, &gamma, &beta, 1e-5)
                            .unwrap();
                        let (mut h, mut y) =
                            (vec![0.0; frames * hidden], vec![0.0; frames * WIDTH]);
                        let project = |input: &[f32], k, w: &AffineWeights, dst: &mut [f32]| {
                            let packed = quantize_shared_chunks(
                                input,
                                frames,
                                k,
                                AFFINE_TILE,
                                backend,
                                255,
                                true,
                            )
                            .unwrap();
                            for (a, out) in
                                packed.iter().zip(dst.chunks_mut(AFFINE_TILE * w.rows()))
                            {
                                linear_affine_widened(
                                    a,
                                    w,
                                    0..out.len() / w.rows(),
                                    None,
                                    out,
                                    backend,
                                )
                                .unwrap();
                            }
                        };
                        project(&norm, WIDTH, &up, &mut h);
                        fast.silu_in_place(&mut h);
                        project(&h, hidden, &down, &mut y);
                        add_scaled(&mut expected, &y, 0.5).unwrap();
                        Team::ffn_affine_residual(
                            &fast,
                            backend,
                            (&gamma, &beta),
                            &mut actual,
                            &up,
                            &down,
                            (255, true),
                        )
                        .unwrap();
                        assert_eq!(bits(&expected), bits(&actual), "{backend:?} {frames}");
                    }
                });
            }
        }
    }

    fn data(len: usize, seed: u32) -> Vec<f32> {
        let mut state = seed;
        (0..len)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((state >> 8) as f32 / (1 << 24) as f32 - 0.5) * 4.0
            })
            .collect()
    }

    fn bits(values: &[f32]) -> Vec<u32> {
        values.iter().map(|x| x.to_bits()).collect()
    }

    #[test]
    fn scratch_reuses_only_in_scope_and_keeps_zero_initialized_buffers_clean() {
        assert!(SCRATCH.with(|slot| slot.borrow().is_none()));
        {
            let _scope = ScratchScope::new();
            let mut used = Aligned::overwritten(63);
            used.as_mut().fill(42.0);
            let ptr = used.as_slice().as_ptr();
            drop(used);
            let zeroed = Aligned::new(63);
            assert!(zeroed.as_slice().iter().all(|&v| v == 0.0));
            let reused = Aligned::overwritten(60);
            assert_eq!(reused.as_slice().as_ptr(), ptr);
            assert!(reused.as_slice().iter().all(|&v| v == 42.0));
            assert_eq!(reused.into_vec(), vec![42.0; 60]);
        }
        assert!(SCRATCH.with(|slot| slot.borrow().is_none()));
        drop(Aligned::new(63));
        assert!(SCRATCH.with(|slot| slot.borrow().is_none()));
    }

    #[test]
    fn failed_nested_subsample_does_not_donate_to_outer_scope() {
        if !matmul::fast::available(FAST) {
            return;
        }
        let pool = Pool::new(1).unwrap();
        pool.install(|| {
            let _outer = ScratchScope::new();
            let mut original = Aligned::overwritten(63);
            original.fill(27.0);
            let original_ptr = original.as_slice().as_ptr();
            drop(original);
            let broken_subsample = || -> Result<(), Error> {
                let _inner = ScratchScope::new();
                let mut partial = Aligned::new(4096);
                partial[0] = 99.0;
                Err(Error::Numerical)
            };
            assert!(matches!(
                pool.install(broken_subsample),
                Err(Error::Numerical)
            ));
            SCRATCH.with(|slot| assert_eq!(slot.borrow().as_ref().unwrap().len(), 1));
            let restored = Aligned::overwritten(63);
            assert_eq!(restored.as_slice().as_ptr(), original_ptr);
            assert!(restored.iter().all(|&value| value == 27.0));
        });
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn f32_projection_refuses_non_finite_input_and_output() {
        use crate::weights::{Tensor, Weights};
        use std::sync::Arc;
        if !matmul::fast::available(BACKEND) {
            eprintln!(
                "skipped: f32_projection_refuses_non_finite_input_and_output needs AVX2 and FMA"
            );
            return;
        }
        let (n, k, m) = (32, 48, 7);
        let tensor = |values: Vec<f32>| Tensor {
            shape: vec![n, k],
            data: TensorData::F32(Arc::new(matmul::F32Weights::new(values).unwrap())),
        };
        let model = |values: Vec<f32>| Model {
            weights: Weights::from_tensors(
                [("encoder.layers.0.probe.weight".to_string(), tensor(values))].into(),
            ),
            max_samples: 0,
            pool: Pool::new(4).unwrap(),
            #[cfg(feature = "arm-bench")]
            w8_backend: None,
            #[cfg(feature = "arm-bench")]
            int8_sme: false,
            f32_tier: matmul::F32Tier::Neon,
            gate_memo: super::super::gate_memo::GateMemo::new(0),
            positions: PositionCache::default(),
        };
        let project = |model: &Model, input: &[f32]| {
            let team = Team {
                model,
                prefix: "encoder.layers.0".into(),
                fast: ops::fast::FastOps::new().unwrap(),
            };
            model.run(|| team.project("probe", input, None).map(|_| ()))
        };
        let ordinary = model(data(n * k, 31));
        let input = data(m * k, 32);
        assert_eq!(project(&ordinary, &input), Ok(()));
        for position in [0, k - 1, m * k / 2, m * k - 1] {
            for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                let mut input = input.clone();
                input[position] = bad;
                assert_eq!(
                    project(&ordinary, &input),
                    Err(Error::Numerical),
                    "input {position} {bad}"
                );
            }
        }
        let overflowing = model(vec![f32::MAX / 4.0; n * k]);
        assert_eq!(
            project(&overflowing, &vec![8.0; m * k]),
            Err(Error::Numerical)
        );
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn pointwise_activations_follow_reference_precision() {
        use crate::weights::{compact::load_w7_records, Tensor, Weights};
        use matmul::affine::{
            linear_affine_widened, quantize_shared_chunks, AffineActivations, AffineWeights,
        };
        use std::sync::Arc;
        if !matmul::fast::available(BACKEND) {
            eprintln!(
                "skipped: pointwise_activations_follow_reference_precision needs AVX2 and FMA"
            );
            return;
        }
        let w7 = |n: usize, k: usize, seed: usize| {
            let codes: Vec<u8> = (0..n * k)
                .map(|i| ((i * 131 + i / k * 5 + seed) % 128) as u8)
                .collect();
            let zero_points: Vec<u8> = (0..n).map(|i| ((i * 19 + seed) % 128) as u8).collect();
            let scales: Vec<f32> = (0..n)
                .map(|i| (1 + (i + seed) % 7) as f32 * 0.0007)
                .collect();
            (codes, zero_points, scales)
        };
        let dequantized = |(codes, zero_points, scales): &(Vec<u8>, Vec<u8>, Vec<f32>), k| {
            let mut values = Vec::new();
            for (index, code) in codes.iter().enumerate() {
                let row = index / k;
                values.push((i32::from(*code) - i32::from(zero_points[row])) as f32 * scales[row]);
            }
            values
        };
        let names = [
            "encoder.layers.0.conv.pointwise_conv1",
            "encoder.layers.0.conv.pointwise_conv2",
        ];
        let rows = [2 * WIDTH, WIDTH];
        let raw = [w7(rows[0], WIDTH, 3), w7(rows[1], WIDTH, 11)];
        let records: Vec<_> = (0..2)
            .map(|i| {
                let (codes, zero_points, scales) = &raw[i];
                (
                    names[i],
                    rows[i],
                    WIDTH,
                    &codes[..],
                    &zero_points[..],
                    &scales[..],
                )
            })
            .collect();
        let mut tensors = load_w7_records(&records).unwrap();
        let mut expected = Vec::new();
        for (i, name) in names.iter().enumerate() {
            let TensorData::F32(loaded) = &tensors[&format!("{name}.weight")].data else {
                panic!("pointwise weights must load as F32, never as U8-input affine");
            };
            let reference = matmul::F32Weights::new(dequantized(&raw[i], WIDTH)).unwrap();
            matmul::fast::prepare(&reference, rows[i], WIDTH, matmul::F32Tier::Neon).unwrap();
            assert!(!loaded.keeps_values() && loaded.elements() == rows[i] * WIDTH);
            let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| loaded.len()));
            assert!(
                read.is_err(),
                "a panel-only tensor must refuse row-major reads"
            );
            assert_eq!(
                bits(loaded.fast.get().unwrap().panel()),
                bits(reference.fast.get().unwrap().panel())
            );
            expected.push(reference);
        }
        let f32_tensor = |shape: Vec<usize>, values: Vec<f32>| Tensor {
            shape,
            data: TensorData::F32(Arc::new(matmul::F32Weights::new(values).unwrap())),
        };
        let affine = |n: usize, k: usize, seed: usize| {
            let (codes, zero_points, scales) = w7(n, k, seed);
            Tensor {
                shape: vec![n, k],
                data: TensorData::PackedAffine(
                    AffineWeights::pack_range(&codes, &scales, &zero_points, k, 64, true).unwrap(),
                ),
            }
        };
        let layer = "encoder.layers.0";
        let hidden = 80;
        for (index, (name, n, k)) in [
            ("feed_forward1.linear1", hidden, WIDTH),
            ("feed_forward1.linear2", WIDTH, hidden),
            ("feed_forward2.linear1", hidden, WIDTH),
            ("feed_forward2.linear2", WIDTH, hidden),
            ("self_attn.linear_q", WIDTH, WIDTH),
            ("self_attn.linear_k", WIDTH, WIDTH),
            ("self_attn.linear_v", WIDTH, WIDTH),
            ("self_attn.linear_pos", WIDTH, WIDTH),
            ("self_attn.linear_out", WIDTH, WIDTH),
        ]
        .into_iter()
        .enumerate()
        {
            tensors.insert(format!("{layer}.{name}.weight"), affine(n, k, 20 + index));
        }
        for (index, norm) in [
            "norm_feed_forward1",
            "norm_self_att",
            "norm_conv",
            "norm_feed_forward2",
            "norm_out",
        ]
        .into_iter()
        .enumerate()
        {
            let seed = 40 + 2 * index as u32;
            let gamma = data(WIDTH, seed).iter().map(|v| 1.0 + v).collect();
            tensors.insert(
                format!("{layer}.{norm}.weight"),
                f32_tensor(vec![WIDTH], gamma),
            );
            tensors.insert(
                format!("{layer}.{norm}.bias"),
                f32_tensor(vec![WIDTH], data(WIDTH, seed + 1)),
            );
        }
        for (name, seed) in [("pos_bias_u", 60), ("pos_bias_v", 61)] {
            tensors.insert(
                format!("{layer}.self_attn.{name}"),
                f32_tensor(vec![8, WIDTH / 8], data(WIDTH, seed)),
            );
        }
        let conv = format!("{layer}.conv");
        tensors.insert(
            format!("{conv}.depthwise_conv.weight"),
            f32_tensor(vec![9, WIDTH], data(9 * WIDTH, 5)),
        );
        for (suffix, seed) in [("weight", 6), ("bias", 7), ("running_mean", 8)] {
            tensors.insert(
                format!("{conv}.batch_norm.{suffix}"),
                f32_tensor(vec![WIDTH], data(WIDTH, seed)),
            );
        }
        tensors.insert(
            format!("{conv}.batch_norm.running_var"),
            f32_tensor(
                vec![WIDTH],
                data(WIDTH, 9).iter().map(|v| v.abs() + 0.5).collect(),
            ),
        );
        let model = Model {
            weights: Weights::from_tensors(tensors),
            max_samples: 0,
            pool: Pool::new(4).unwrap(),
            #[cfg(feature = "arm-bench")]
            w8_backend: None,
            #[cfg(feature = "arm-bench")]
            int8_sme: false,
            f32_tier: matmul::F32Tier::Neon,
            gate_memo: super::super::gate_memo::GateMemo::new(0),
            positions: PositionCache::default(),
        };
        for name in names {
            assert!(model.weights.f32(&format!("{name}.weight")).is_err());
        }
        let team = Team {
            model: &model,
            prefix: layer.into(),
            fast: ops::fast::FastOps::new().unwrap(),
        };
        let (frames, valid) = (13, 11);
        let input: Vec<f32> = data(frames * WIDTH, 21).iter().map(|v| v * 9.0).collect();
        let positions = position_encoding(frames).unwrap();
        model.run(|| {
            let reference_conv = |x: &[f32]| {
                let mut hidden = vec![0.0; frames * 2 * WIDTH];
                matmul::fast::linear(
                    x,
                    frames,
                    &expected[0],
                    2 * WIDTH,
                    WIDTH,
                    None,
                    &mut hidden,
                    BACKEND,
                    matmul::F32Tier::Neon,
                )
                .unwrap();
                let mixed = team.glu_depthwise(&hidden, frames, valid).unwrap();
                let mut output = vec![0.0; frames * WIDTH];
                matmul::fast::linear(
                    mixed.as_slice(),
                    frames,
                    &expected[1],
                    WIDTH,
                    WIDTH,
                    None,
                    &mut output,
                    BACKEND,
                    matmul::F32Tier::Neon,
                )
                .unwrap();
                (hidden, mixed, output)
            };

            let (hidden, mixed, reference) = reference_conv(&input);
            let actual = team.conv(&input, valid).unwrap();
            assert_eq!(bits(actual.as_slice()), bits(&reference));

            let mut x = input.clone();
            team.ffn_residual("feed_forward1", "norm_feed_forward1", &mut x)
                .unwrap();
            team.attention_residual(&mut x, valid, LayerPositions::Table(&positions), &|| false)
                .unwrap();
            let (_, _, y) = reference_conv(team.norm("norm_conv", &x).unwrap().as_slice());
            residual(&mut x, &y, 1.0).unwrap();
            team.ffn_residual("feed_forward2", "norm_feed_forward2", &mut x)
                .unwrap();
            let reference_layer = team.norm("norm_out", &x).unwrap();
            let mut production = Aligned::overwritten(input.len());
            production.as_mut().copy_from_slice(&input);
            let production = layer_in_place(
                &model,
                0,
                production,
                valid,
                Positions::Table(&positions),
                &|| false,
            )
            .unwrap();
            assert_eq!(
                bits(production.as_slice()),
                bits(reference_layer.as_slice())
            );

            for (i, (x, f32_output)) in [
                (&input[..], &hidden[..]),
                (mixed.as_slice(), &reference[..]),
            ]
            .into_iter()
            .enumerate()
            {
                let (codes, zero_points, scales) = &raw[i];
                let weights =
                    AffineWeights::pack_range(codes, scales, zero_points, WIDTH, 64, true).unwrap();
                let quantized: Vec<AffineActivations> =
                    quantize_shared_chunks(x, frames, WIDTH, AFFINE_TILE, BACKEND, 255, true)
                        .unwrap();
                let mut u8_output = vec![0.0; frames * rows[i]];
                for (q, y) in quantized
                    .iter()
                    .zip(u8_output.chunks_mut(AFFINE_TILE * rows[i]))
                {
                    linear_affine_widened(q, &weights, 0..y.len() / rows[i], None, y, BACKEND)
                        .unwrap();
                }
                assert_ne!(bits(&u8_output), bits(f32_output));
                let peak = f32_output.iter().fold(0.0f32, |m, v| m.max(v.abs()));
                let error = u8_output
                    .iter()
                    .zip(f32_output)
                    .fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
                assert!(
                    peak > 0.0 && error < 0.05 * peak,
                    "pw{} U8 contrast {error} vs {peak}",
                    i + 1
                );
            }
        });
    }

    #[test]
    fn team_input_projection_keeps_reference_accumulation_bits() {
        if !matmul::fast::available(FAST) {
            return;
        }
        let backend = FAST;
        let (rows, n, k) = (33, 65, 4096);
        let input = data(rows * k, 17);
        let weights = matmul::F32Weights::new(data(n * k, 31)).unwrap();
        let bias = data(n, 41);
        let mut serial = vec![0.0; rows * n];
        matmul::linear_f32_weights(
            &input,
            rows,
            &weights,
            n,
            k,
            Some(&bias),
            &mut serial,
            backend,
        )
        .unwrap();
        for threads in [4, 8] {
            let pool = Pool::new(threads).unwrap();
            let actual = pool
                .install(|| input_projection(&input, &weights, n, k, Some(&bias), backend))
                .unwrap();
            assert_eq!(bits(&actual), bits(&serial));
        }
    }

    #[test]
    fn fused_frontend_matches_stagewise_bits() {
        if !matmul::fast::available(FAST) {
            return;
        }
        let conv = (data(9 * 256, 21), data(256, 22));
        let depthwise = [
            (data(9 * 256, 23), data(256, 24)),
            (data(9 * 256, 25), data(256, 26)),
        ];
        let pointwise = [
            (
                matmul::F32Weights::new(data(256 * 256, 27)).unwrap(),
                data(256, 28),
            ),
            (
                matmul::F32Weights::new(data(256 * 256, 29)).unwrap(),
                data(256, 30),
            ),
        ];
        let mut tiers = vec![matmul::F32Tier::Neon];
        if matmul::F32Tier::sme2_supported() {
            tiers.push(matmul::F32Tier::Sme2);
        }
        let mut weights = Frontend {
            conv: (&conv.0, &conv.1),
            depthwise: [
                (&depthwise[0].0, &depthwise[0].1),
                (&depthwise[1].0, &depthwise[1].1),
            ],
            pointwise: [
                (&pointwise[0].0, &pointwise[0].1),
                (&pointwise[1].0, &pointwise[1].1),
            ],
            backend: FAST,
            tier: matmul::F32Tier::Neon,
        };
        let config = STRIDED;
        for frames in [
            1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17, 31, 33, 41, 49, 63, 65, 129, 200,
        ] {
            let features = data(frames * 128, frames as u32);
            let mut shape = ops::Shape2d {
                time: frames,
                frequency: 128,
                channels: 1,
            };
            let mut x = ops::conv2d(&features, shape, &conv.0, Some(&conv.1), 256, config).unwrap();
            shape = config.output_shape(shape, 256).unwrap();
            relu(&mut x);
            for ((w, b), (p, pb)) in depthwise.iter().zip(&pointwise) {
                x = ops::depthwise_conv2d(&x, shape, w, Some(b), config).unwrap();
                shape = config.output_shape(shape, 256).unwrap();
                let rows = x.len() / 256;
                let mut y = vec![0.0; x.len()];
                matmul::fast::linear(
                    &x,
                    rows,
                    p,
                    256,
                    256,
                    Some(pb),
                    &mut y,
                    FAST,
                    matmul::F32Tier::Neon,
                )
                .unwrap();
                relu(&mut y);
                x = y;
            }
            let mut expected = vec![0.0; x.len()];
            for t in 0..shape.time {
                for c in 0..256 {
                    for f in 0..16 {
                        expected[t * 4096 + c * 16 + f] = x[(t * 16 + f) * 256 + c];
                    }
                }
            }
            for &tier in &tiers {
                weights.tier = tier;
                for threads in [2, 3, 8] {
                    let pool = Pool::new(threads).unwrap();
                    let (fused, time) = pool
                        .install(|| frontend(&features, frames, &weights))
                        .unwrap()
                        .unwrap();
                    assert_eq!(time, shape.time, "frames {frames}");
                    assert_eq!(
                        bits(&fused),
                        bits(&expected),
                        "frames {frames} threads {threads} tier {tier:?}"
                    );
                }
            }
        }
        let mut features = data(40 * 128, 5);
        features[17] = f32::INFINITY;
        let pool = Pool::new(2).unwrap();
        assert!(pool
            .install(|| frontend(&features, 40, &weights))
            .unwrap()
            .is_none());
    }

    #[test]
    fn team_strided_subsample_convolutions_match_serial_bits() {
        if !matmul::fast::available(FAST) {
            return;
        }
        let pool = Pool::new(4).unwrap();
        let config = ops::Conv2d {
            kernel: [3, 3],
            stride: [2, 2],
            padding: [[1, 1], [1, 1]],
        };
        for time in [1, 2, 3, 4, 5, 8, 9, 37, 38] {
            let shape = ops::Shape2d {
                time,
                frequency: 16,
                channels: 1,
            };
            let x = data(shape.time * shape.frequency, time as u32);
            let w = data(9 * 256, 7);
            let b = data(256, 9);
            let serial = ops::conv2d(&x, shape, &w, Some(&b), 256, config).unwrap();
            let team = pool
                .install(|| strided_conv2d(&x, shape, &w, &b, config, false))
                .unwrap();
            assert_eq!(bits(&serial), bits(&team), "conv time {time}");
            let shape = ops::Shape2d {
                time,
                frequency: 8,
                channels: 256,
            };
            let x = data(shape.time * shape.frequency * 256, 3 + time as u32);
            let w = data(9 * 256, 11);
            let serial = ops::depthwise_conv2d(&x, shape, &w, Some(&b), config).unwrap();
            let team = pool
                .install(|| strided_conv2d(&x, shape, &w, &b, config, true))
                .unwrap();
            assert_eq!(bits(&serial), bits(&team), "depthwise time {time}");
        }
    }

    #[test]
    fn team_decoder_matvecs_match_serial_bits() {
        if !matmul::fast::available(FAST) {
            return;
        }
        let backend = FAST;
        for threads in [2, 4, 8] {
            let pool = Pool::new(threads).unwrap();
            for (n, k) in [(2560, 640), (8198, 640), (640, 640), (37, 19)] {
                let x = data(k, n as u32);
                let w = matmul::F32Weights::new(data(n * k, 5)).unwrap();
                let bias = data(n, 13);
                let mut serial = vec![0.0; n];
                matmul::linear_f32_weights(&x, 1, &w, n, k, Some(&bias), &mut serial, backend)
                    .unwrap();
                let mut team = vec![f32::NAN; n];
                pool.install(|| {
                    matvec_f32_reference(&x, &w, n, k, Some(&bias), &mut team, backend)
                })
                .unwrap();
                assert_eq!(bits(&serial), bits(&team));

                let q = matmul::quantize_rows(&x, 1, k).unwrap();
                let wq =
                    matmul::Q8Weights::new(matmul::quantize_rows(&data(n * k, 17), n, k).unwrap())
                        .unwrap();
                matmul::linear_q8_weights(&q, &wq, Some(&bias), &mut serial, backend).unwrap();
                team.fill(f32::NAN);
                pool.install(|| matvec_q8(&q, &wq, &bias, &mut team, backend))
                    .unwrap();
                assert_eq!(bits(&serial), bits(&team));
            }
        }
    }
}
