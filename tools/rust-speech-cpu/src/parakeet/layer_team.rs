use super::{
    add_scaled, fast_attention::FastAttention, matmul, ops, Encoded, Error, Model, TensorData,
    WIDTH,
};
use rayon::prelude::*;
use std::{mem::size_of, thread};

const AFFINE_TILE: usize = matmul::affine::TILE_M;
const QUERY_TILE: usize = super::fast_attention::QUERY_TILE;
const LINE_FLOATS: usize = 16;

struct Aligned {
    values: Vec<f32>,
    start: usize,
    len: usize,
}

impl Aligned {
    fn new(len: usize) -> Self {
        let values = vec![0.0; len + LINE_FLOATS - 1];
        let start = (values.as_ptr() as usize).wrapping_neg() % 64 / size_of::<f32>();
        Self { values, start, len }
    }

    fn as_slice(&self) -> &[f32] {
        &self.values[self.start..self.start + self.len]
    }

    fn as_mut(&mut self) -> &mut [f32] {
        &mut self.values[self.start..self.start + self.len]
    }

    fn into_vec(mut self) -> Vec<f32> {
        if self.start != 0 {
            self.values
                .copy_within(self.start..self.start + self.len, 0);
        }
        self.values.truncate(self.len);
        self.values
    }
}

pub(super) struct Pool {
    inner: Option<rayon::ThreadPool>,
    workers: Vec<thread::JoinHandle<()>>,
}

impl Pool {
    pub(super) fn new(count: u32) -> Result<Self, Error> {
        if !crate::math::environment_supported() {
            return Err(Error::Numerical);
        }
        let mut workers = Vec::with_capacity(count as usize);
        let built = rayon::ThreadPoolBuilder::new()
            .num_threads(count as usize)
            .thread_name(|index| format!("speech-layer-{index}"))
            .spawn_handler(|worker| {
                let mut builder = thread::Builder::new();
                if let Some(name) = worker.name() {
                    builder = builder.name(name.to_owned());
                }
                workers.push(builder.spawn(move || worker.run())?);
                Ok(())
            })
            .build();
        let this = Self {
            inner: built.ok(),
            workers,
        };
        let pool = this.inner.as_ref().ok_or(Error::Limit)?;
        if !pool
            .broadcast(|_| crate::math::environment_supported())
            .into_iter()
            .all(|ok| ok)
        {
            return Err(Error::Numerical);
        }
        Ok(this)
    }

    pub(super) fn install<T: Send>(&self, f: impl FnOnce() -> T + Send) -> T {
        self.inner.as_ref().expect("live layer pool").install(f)
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        drop(self.inner.take());
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

struct Team<'a> {
    model: &'a Model,
    prefix: String,
    fast: ops::fast::FastOps,
}

enum Shared {
    Affine(Vec<matmul::affine::AffineActivations>),
    RowQ8(Vec<matmul::Q8Rows>),
}

pub(super) fn layer(
    model: &Model,
    layer: usize,
    input: &Encoded,
    positions: &[f32],
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<Vec<f32>, Error> {
    let team = Team {
        model,
        prefix: format!("encoder.layers.{layer}"),
        fast: ops::fast::FastOps::new().ok_or(Error::UnsupportedBackend)?,
    };
    let mut x = Aligned::new(input.data.len());
    x.as_mut().copy_from_slice(&input.data);
    let y = team.ffn(
        "feed_forward1",
        &team.norm("norm_feed_forward1", x.as_slice())?,
    )?;
    residual(x.as_mut(), &y, 0.5)?;
    let y = team.attention(
        &team.norm("norm_self_att", x.as_slice())?,
        input.valid_frames,
        positions,
        cancelled,
    )?;
    residual(x.as_mut(), &y, 1.0)?;
    let y = team.conv(&team.norm("norm_conv", x.as_slice())?, input.valid_frames)?;
    residual(x.as_mut(), &y, 1.0)?;
    let y = team.ffn(
        "feed_forward2",
        &team.norm("norm_feed_forward2", x.as_slice())?,
    )?;
    residual(x.as_mut(), &y, 0.5)?;
    team.norm("norm_out", x.as_slice())
}

fn row_block(rows: usize, tile: usize) -> usize {
    rows.div_ceil(rayon::current_num_threads() * tile).max(1) * tile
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
        matmul::fast::prepare(weight, n, k)?;
        let mut output = Aligned::new(rows * n);
        let block = row_block(rows, 6);
        x.par_chunks(block * k)
            .zip(output.as_mut().par_chunks_mut(block * n))
            .try_for_each(|(x, y)| {
                matmul::fast::linear(
                    x,
                    x.len() / k,
                    weight,
                    n,
                    k,
                    Some(bias),
                    y,
                    self.options.backend,
                )
            })?;
        Ok(output.into_vec())
    }
}

fn residual(x: &mut [f32], y: &[f32], factor: f32) -> Result<(), Error> {
    let block = row_block(x.len() / WIDTH, 4) * WIDTH;
    x.par_chunks_mut(block)
        .zip(y.par_chunks(block))
        .try_for_each(|(x, y)| add_scaled(x, y, factor))
}

impl Team<'_> {
    fn get(&self, name: &str, suffix: &str) -> Result<&[f32], Error> {
        self.model.f32(&format!("{}.{name}.{suffix}", self.prefix))
    }

    fn norm(&self, name: &str, input: &[f32]) -> Result<Vec<f32>, Error> {
        let weight = self.get(name, "weight")?;
        let bias = self.get(name, "bias")?;
        let block = row_block(input.len() / WIDTH, 4) * WIDTH;
        let mut output = Aligned::new(input.len());
        output
            .as_mut()
            .par_chunks_mut(block)
            .zip(input.par_chunks(block))
            .try_for_each(|(dst, x)| {
                let y = self.fast.layer_norm(x, WIDTH, weight, bias, 1e-5)?;
                dst.copy_from_slice(&y);
                Ok::<_, Error>(())
            })?;
        Ok(output.into_vec())
    }

    fn affine(
        &self,
        input: &[f32],
        k: usize,
    ) -> Result<Vec<matmul::affine::AffineActivations>, Error> {
        let m = input.len() / k;
        let block = row_block(m, AFFINE_TILE);
        Ok(matmul::affine::quantize_shared_chunks(
            input,
            m,
            k,
            block,
            self.model.options.backend,
        )?)
    }

    fn project(
        &self,
        name: &str,
        input: &[f32],
        shared: Option<&Shared>,
    ) -> Result<Vec<f32>, Error> {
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
        let backend = self.model.options.backend;
        let mut output = Aligned::new(m * n);
        match &tensor.data {
            TensorData::F32(weights) => {
                matmul::fast::prepare(weights, n, k)?;
                let block = row_block(m, 6);
                input
                    .par_chunks(block * k)
                    .zip(output.as_mut().par_chunks_mut(block * n))
                    .try_for_each(|(x, y)| {
                        matmul::fast::linear(x, x.len() / k, weights, n, k, None, y, backend)
                    })?;
            }
            TensorData::RowQ8(weights) => {
                let block = row_block(m, AFFINE_TILE);
                if let Some(fixture) = &self.model.affine_fixture {
                    let weight = fixture.weight(&name).ok_or(Error::Weights)?;
                    if weight.rows() != n || weight.cols() != k {
                        return Err(Error::Weights);
                    }
                    let owned;
                    let input = match shared {
                        Some(Shared::Affine(a)) => a,
                        _ => {
                            owned = self.affine(input, k)?;
                            &owned
                        }
                    };
                    input
                        .par_iter()
                        .zip_eq(output.as_mut().par_chunks_mut(block * n))
                        .try_for_each(|(x, y)| {
                            matmul::affine::linear_affine_widened(
                                x,
                                &weight,
                                0..y.len() / n,
                                None,
                                y,
                                backend,
                            )
                        })?;
                } else if let Some(Shared::RowQ8(parts)) = shared {
                    parts
                        .par_iter()
                        .zip_eq(output.as_mut().par_chunks_mut(block * n))
                        .try_for_each(|(q, y)| {
                            matmul::linear_q8_weights(q, weights, None, y, backend)
                        })?;
                } else {
                    input
                        .par_chunks(block * k)
                        .zip(output.as_mut().par_chunks_mut(block * n))
                        .try_for_each(|(x, y)| {
                            let q = matmul::quantize_rows(x, x.len() / k, k)?;
                            matmul::linear_q8_weights(&q, weights, None, y, backend)
                        })?;
                }
            }
            TensorData::I64(_) => return Err(Error::Weights),
        }
        Ok(output.into_vec())
    }

    fn ffn(&self, name: &str, input: &[f32]) -> Result<Vec<f32>, Error> {
        let mut hidden = self.project(&format!("{name}.linear1"), input, None)?;
        self.silu(&mut hidden);
        self.project(&format!("{name}.linear2"), &hidden, None)
    }

    fn silu(&self, input: &mut [f32]) {
        let stride = row_block(input.len() / WIDTH, 4) * WIDTH;
        input
            .par_chunks_mut(stride)
            .for_each(|x| self.fast.silu_in_place(x));
    }

    fn attention(
        &self,
        input: &[f32],
        valid: usize,
        positions: &[f32],
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<Vec<f32>, Error> {
        let frames = input.len() / WIDTH;
        let quantized = if self.model.affine_fixture.is_some()
            && (!self.model.layer17_policy || self.prefix != "encoder.layers.17")
        {
            Some(Shared::Affine(self.affine(input, WIDTH)?))
        } else if self.model.affine_fixture.is_none()
            && self.model.options.precision
                == super::Precision::RowQ8WeightsAndActivationsExperimental
        {
            let block = row_block(frames, AFFINE_TILE) * WIDTH;
            let parts = input
                .par_chunks(block)
                .map(|x| matmul::quantize_rows(x, x.len() / WIDTH, WIDTH))
                .collect::<Result<Vec<_>, _>>()?;
            Some(Shared::RowQ8(parts))
        } else {
            None
        };
        let project = |name| self.project(name, input, quantized.as_ref());
        let q = project("self_attn.linear_q")?;
        let k = project("self_attn.linear_k")?;
        let v = project("self_attn.linear_v")?;
        let p = self.project("self_attn.linear_pos", positions, None)?;
        let u = self.get("self_attn", "pos_bias_u")?;
        let b = self.get("self_attn", "pos_bias_v")?;
        let pack = FastAttention::new(&k, &p, &v, frames, valid).ok_or(Error::Shape)?;
        let mut context = Aligned::new(input.len());
        context.as_mut()[..valid * WIDTH]
            .par_chunks_mut(QUERY_TILE * WIDTH)
            .enumerate()
            .try_for_each_init(
                || {
                    (
                        vec![0.0; QUERY_TILE * frames],
                        vec![0.0; QUERY_TILE * frames],
                    )
                },
                |(scores, probs), (block, dst)| {
                    if cancelled() {
                        return Err(Error::Cancelled);
                    }
                    let count = dst.len() / WIDTH * frames;
                    let scores = &mut scores[..count];
                    let probs = &mut probs[..count];
                    for head in 0..8 {
                        pack.scores(&q, u, b, block * QUERY_TILE, head, scores);
                        for row in scores.chunks_exact_mut(frames) {
                            row[valid..].fill(f32::NEG_INFINITY);
                        }
                        self.fast.softmax_into(scores, frames, probs)?;
                        pack.av_local(probs, head, dst);
                    }
                    Ok::<_, Error>(())
                },
            )?;
        self.project("self_attn.linear_out", context.as_slice(), None)
    }

    fn conv(&self, input: &[f32], valid: usize) -> Result<Vec<f32>, Error> {
        let x = self.project("conv.pointwise_conv1", input, None)?;
        let frames = input.len() / WIDTH;
        let block = row_block(frames, 4);
        let mut y = Aligned::new(input.len());
        y.as_mut()
            .par_chunks_mut(block * WIDTH)
            .zip(x.par_chunks(block * 2 * WIDTH))
            .try_for_each(|(dst, x)| {
                let z = self.fast.glu(x, 2 * WIDTH)?;
                dst.copy_from_slice(&z);
                Ok::<_, Error>(())
            })?;
        y.as_mut()[valid * WIDTH..].fill(0.0);
        let y = y.as_slice();
        let weight = self.get("conv.depthwise_conv", "weight")?;
        let gamma = self.get("conv.batch_norm", "weight")?;
        let beta = self.get("conv.batch_norm", "bias")?;
        let mean = self.get("conv.batch_norm", "running_mean")?;
        let var = self.get("conv.batch_norm", "running_var")?;
        let mut mixed = Aligned::new(y.len());
        mixed
            .as_mut()
            .par_chunks_mut(block * WIDTH)
            .enumerate()
            .try_for_each(|(i, dst)| {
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
            })?;
        self.project("conv.pointwise_conv2", mixed.as_slice(), None)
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
            assert_eq!(normal.install(rayon::current_num_threads),4);
        }).join().unwrap();
    }
}
