use crate::frontend::{Config as FrontendConfig, Frontend, ReferenceMode};
use crate::kernels::{matmul, ops};
use crate::weights::{TensorData, Weights};

#[path = "parakeet/biased.rs"]
mod biased;
#[path = "parakeet/fast_attention.rs"]
mod fast_attention;
#[path = "parakeet/gate_memo.rs"]
mod gate_memo;
#[path = "parakeet/layer_team.rs"]
mod layer_team;
#[cfg(feature = "arm-bench")]
#[path = "parakeet/reference_attention.rs"]
mod reference_attention;
#[cfg(kleidiai_sme)]
#[path = "parakeet/sme_attention.rs"]
mod sme_attention;

pub const WIDTH: usize = 1024;
pub const HIDDEN: usize = 640;
pub const VOCAB: usize = 8192;
pub const BLANK: usize = VOCAB;
pub const MAX_SYMBOLS: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Weights,
    Shape,
    Numerical,
    Frontend,
    Cancelled,
    Limit,
    UnsupportedBackend,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Weights => "parakeet_weights",
            Self::Shape => "parakeet_shape",
            Self::Numerical => "parakeet_numerical",
            Self::Frontend => "parakeet_frontend",
            Self::Cancelled => "parakeet_cancelled",
            Self::Limit => "parakeet_limit",
            Self::UnsupportedBackend => "parakeet_unsupported_backend",
        })
    }
}
impl std::error::Error for Error {}
impl From<ops::Error> for Error {
    fn from(_: ops::Error) -> Self {
        Self::Numerical
    }
}
impl From<matmul::Error> for Error {
    fn from(error: matmul::Error) -> Self {
        match error {
            matmul::Error::UnsupportedBackend => Self::UnsupportedBackend,
            matmul::Error::Allocation => Self::Limit,
            _ => Self::Numerical,
        }
    }
}

#[path = "parakeet/worker_pool.rs"]
mod worker_pool;
use worker_pool::Pool;
pub use worker_pool::WorkerPoolInfo;
pub(crate) use worker_pool::MAX_WORKERS;

pub struct Model {
    weights: Weights,
    max_samples: usize,
    pool: Pool,
    #[cfg(feature = "arm-bench")]
    w8_backend: Option<matmul::Backend>,
    #[cfg(feature = "arm-bench")]
    int8_sme: bool,
    f32_tier: matmul::F32Tier,
    gate_memo: gate_memo::GateMemo,
    positions: layer_team::PositionCache,
}

const BACKEND: matmul::Backend = matmul::Backend::Avx2;

#[derive(Debug, Clone)]
pub struct Encoded {
    pub data: Vec<f32>,
    pub frames: usize,
    pub valid_frames: usize,
}

#[derive(Debug, Clone)]
pub struct PredictorState {
    pub hidden: [Vec<f32>; 2],
    pub cell: [Vec<f32>; 2],
}
impl Default for PredictorState {
    fn default() -> Self {
        Self {
            hidden: std::array::from_fn(|_| vec![0.0; HIDDEN]),
            cell: std::array::from_fn(|_| vec![0.0; HIDDEN]),
        }
    }
}

#[derive(Debug, Clone)]
pub struct StepMargin {
    pub frame: usize,
    pub token: usize,
    pub token_runner_up: usize,
    pub token_margin: f32,
    pub duration: usize,
    pub duration_runner_up: usize,
    pub duration_margin: f32,
    pub advanced_frames: usize,
    pub forced_symbol_limit: bool,
}

#[derive(Debug, Clone, Default)]
pub struct DecodeResult {
    pub tokens: Vec<u32>,
    pub steps: Vec<StepMargin>,
}

fn add_scaled(x: &mut [f32], y: &[f32], factor: f32) -> Result<(), Error> {
    if x.len() != y.len() {
        return Err(Error::Shape);
    }
    for (a, b) in x.iter_mut().zip(y) {
        *a += factor * b;
    }
    Ok(())
}

pub fn winning_margin(values: &[f32]) -> Result<(usize, usize, f32), Error> {
    if values.len() < 2 || values.iter().any(|x| !x.is_finite()) {
        return Err(Error::Numerical);
    }
    let mut first = 0;
    for i in 1..values.len() {
        if values[i] > values[first] {
            first = i;
        }
    }
    let mut second = if first == 0 { 1 } else { 0 };
    for i in 0..values.len() {
        if i != first && values[i] > values[second] {
            second = i;
        }
    }
    Ok((first, second, values[first] - values[second]))
}

#[cfg(test)]
fn relative_position_index(frames: usize, query: usize, key: usize) -> Result<usize, Error> {
    if frames == 0 || query >= frames || key >= frames {
        return Err(Error::Shape);
    }
    Ok(frames - 1 - query + key)
}

impl Model {
    pub(crate) fn require_cpu() -> Result<(), Error> {
        if matmul::fast::available(BACKEND) {
            Ok(())
        } else {
            Err(Error::UnsupportedBackend)
        }
    }

    pub(crate) fn load_compact_w7(
        bytes: &[u8],
        max_samples: usize,
        max_workers: u32,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, Error> {
        Self::require_cpu()?;
        let weights = Weights::load_compact_w7(bytes, cancelled).map_err(|error| match error {
            crate::weights::Error::Allocation => Error::Limit,
            crate::weights::Error::Cancelled => Error::Cancelled,
            _ => Error::Weights,
        })?;
        if cancelled() {
            return Err(Error::Cancelled);
        }
        let pool = Pool::new(max_workers)?;
        Ok(Self {
            weights,
            max_samples,
            pool,
            #[cfg(feature = "arm-bench")]
            w8_backend: None,
            #[cfg(feature = "arm-bench")]
            int8_sme: false,
            f32_tier: matmul::F32Tier::Neon,
            gate_memo: gate_memo::GateMemo::new(gate_memo::DECODER_MEMO_CAP),
            positions: layer_team::PositionCache::default(),
        })
    }

    #[cfg(feature = "arm-bench")]
    pub(crate) fn load_rowq8(
        bytes: &[u8],
        max_samples: usize,
        max_workers: u32,
        backend: matmul::Backend,
        f32_tier: matmul::F32Tier,
        int8_sme: bool,
        neutral_placement: bool,
    ) -> Result<(Self, crate::weights::compact::RowQ8Model), Error> {
        let (weights, source) = Weights::load_rowq8(bytes, backend, int8_sme, &|| false).map_err(
            |error| match error {
                crate::weights::Error::Allocation => Error::Limit,
                _ => Error::Weights,
            },
        )?;
        let model = Self {
            weights,
            max_samples,
            pool: if neutral_placement {
                Pool::neutral(max_workers)?
            } else {
                Pool::new(max_workers)?
            },
            w8_backend: Some(backend),
            int8_sme,
            f32_tier,
            gate_memo: gate_memo::GateMemo::new(gate_memo::DECODER_MEMO_CAP),
            positions: layer_team::PositionCache::default(),
        };
        Ok((model, source))
    }

    pub(crate) fn run<T: Send>(&self, f: impl FnOnce() -> T + Send) -> T {
        self.pool.install(f)
    }

    pub(crate) fn worker_pool_info(&self) -> WorkerPoolInfo {
        self.pool.info()
    }

    #[cfg(feature = "arm-bench")]
    pub(crate) fn worker_qos_applied(&self) -> bool {
        self.pool.qos_applied()
    }

    fn in_layer_team(&self) -> bool {
        !self.pinned_non_affine() && self.parallel()
    }

    fn parallel(&self) -> bool {
        self.pool.info().workers > 1
    }

    fn pinned_non_affine(&self) -> bool {
        #[cfg(feature = "arm-bench")]
        if self.w8_backend == Some(matmul::Backend::Scalar) {
            return true;
        }
        false
    }

    #[cfg(feature = "arm-bench")]
    pub(crate) fn int8_sme(&self) -> bool {
        self.int8_sme
    }

    pub(crate) fn f32_tier(&self) -> matmul::F32Tier {
        self.f32_tier
    }

    fn backend(&self) -> matmul::Backend {
        #[cfg(feature = "arm-bench")]
        if let Some(backend) = self.w8_backend {
            return backend;
        }
        BACKEND
    }

    pub fn metadata(&self, name: &str) -> Option<&[u8]> {
        self.weights.metadata(name)
    }

    fn f32(&self, name: &str) -> Result<&[f32], Error> {
        self.weights.f32(name).map_err(|_| Error::Weights)
    }

    fn linear(
        &self,
        name: &str,
        input: &[f32],
        rows: usize,
        bias: bool,
    ) -> Result<Vec<f32>, Error> {
        let tensor = self
            .weights
            .tensor(&format!("{name}.weight"))
            .map_err(|_| Error::Weights)?;
        let output_width = tensor.shape[0];
        let input_width = tensor.shape[1..]
            .iter()
            .try_fold(1usize, |a, &b| a.checked_mul(b))
            .ok_or(Error::Shape)?;
        let output_len = rows.checked_mul(output_width).ok_or(Error::Shape)?;
        if input.len() != rows.checked_mul(input_width).ok_or(Error::Shape)? {
            return Err(Error::Shape);
        }
        let bias = if bias {
            Some(self.f32(&format!("{name}.bias"))?)
        } else {
            None
        };
        #[cfg(kleidiai_sme)]
        if name == "encoder.pre_encode.out"
            && self.f32_tier() == matmul::F32Tier::Sme2
            && matmul::exact_sme::available()
        {
            if let TensorData::F32(weights) = &tensor.data {
                let mut output = vec![0.0; output_len];
                matmul::exact_sme::linear(
                    input,
                    rows,
                    weights,
                    output_width,
                    input_width,
                    bias,
                    &mut output,
                )?;
                return Ok(output);
            }
        }
        let team_projection = if self.pinned_non_affine() {
            rows > 1
        } else {
            name == "encoder.pre_encode.out"
        };
        if self.parallel() && team_projection {
            if let TensorData::F32(weights) = &tensor.data {
                return layer_team::input_projection(
                    input,
                    weights,
                    output_width,
                    input_width,
                    bias,
                    self.backend(),
                );
            }
        }
        let mut output = vec![0.0; output_len];
        match &tensor.data {
            TensorData::F32(weights)
                if name != "encoder.pre_encode.out" && !self.pinned_non_affine() =>
            {
                matmul::fast::linear(
                    input,
                    rows,
                    weights,
                    output_width,
                    input_width,
                    bias,
                    &mut output,
                    self.backend(),
                    self.f32_tier(),
                )?
            }
            TensorData::F32(weights) => matmul::linear_f32_weights(
                input,
                rows,
                weights,
                output_width,
                input_width,
                bias,
                &mut output,
                self.backend(),
            )?,
            TensorData::RowQ8(weights) => matmul::linear_q8_weights(
                &matmul::quantize_rows(input, rows, input_width)?,
                weights,
                bias,
                &mut output,
                self.backend(),
            )?,
            TensorData::PackedAffine(weight) => {
                #[cfg(feature = "arm-bench")]
                if let Some(backend) = self.w8_backend {
                    use matmul::affine::{linear_affine_widened, quantize_shared_chunks, TILE_M};
                    use rayon::prelude::*;
                    let chunk_rows = TILE_M * if rows >= 48 { 2 } else { 1 };
                    #[cfg(kleidiai_sme)]
                    if weight.uses_sme() {
                        let chunks = matmul::affine::quantize_shared_chunks_rows(
                            input,
                            rows,
                            input_width,
                            chunk_rows,
                            backend,
                            255,
                        )?;
                        matmul::affine::linear_affine_sme_chunks(
                            &chunks,
                            weight,
                            bias,
                            &mut output,
                        )?;
                        return Ok(output);
                    }
                    let chunks = quantize_shared_chunks(
                        input,
                        rows,
                        input_width,
                        chunk_rows,
                        backend,
                        255,
                        weight.uses_k4(),
                    )?;
                    chunks
                        .par_iter()
                        .zip_eq(output.par_chunks_mut(chunk_rows * output_width))
                        .try_for_each(|(x, out)| {
                            linear_affine_widened(
                                x,
                                weight,
                                0..out.len() / output_width,
                                bias,
                                out,
                                backend,
                            )
                        })?;
                    return Ok(output);
                }
                let activations = matmul::affine::AffineActivations::quantize_range(
                    input,
                    rows,
                    input_width,
                    false,
                    self.backend(),
                    255,
                    true,
                )?;
                matmul::affine::linear_affine_widened(
                    &activations,
                    weight,
                    0..rows,
                    bias,
                    &mut output,
                    self.backend(),
                )?;
            }
            _ => return Err(Error::Weights),
        }
        Ok(output)
    }

    fn norm(&self, name: &str, input: &[f32]) -> Result<Vec<f32>, Error> {
        let weight = self.f32(&format!("{name}.weight"))?;
        let bias = self.f32(&format!("{name}.bias"))?;
        if self.pinned_non_affine() {
            return Ok(ops::layer_norm(input, WIDTH, weight, bias, 1e-5)?);
        }
        let fast = ops::fast::FastOps::new().ok_or(Error::UnsupportedBackend)?;
        Ok(fast.layer_norm(input, WIDTH, weight, bias, 1e-5)?)
    }

    fn conv_glu(&self, input: &[f32]) -> Result<Vec<f32>, Error> {
        #[cfg(feature = "arm-bench")]
        if self.pinned_non_affine() {
            return Ok(ops::glu(input, WIDTH * 2)?);
        }
        let fast = ops::fast::FastOps::new().ok_or(Error::UnsupportedBackend)?;
        Ok(fast.glu(input, WIDTH * 2)?)
    }

    fn activate_silu(&self, input: &mut [f32]) -> Result<(), Error> {
        if self.pinned_non_affine() {
            input.iter_mut().for_each(|x| *x = ops::silu(*x));
            return Ok(());
        }
        let fast = ops::fast::FastOps::new().ok_or(Error::UnsupportedBackend)?;
        fast.silu_in_place(input);
        Ok(())
    }

    pub fn frontend(&self, samples: &[f32]) -> Result<crate::frontend::Features, Error> {
        if !crate::math::environment_supported() {
            return Err(Error::Numerical);
        }
        if samples.len() > self.max_samples {
            return Err(Error::Limit);
        }
        let mut frontend = Frontend::new(
            FrontendConfig::parakeet(ReferenceMode::GgmlPinned),
            self.f32("preprocessor.featurizer.window")?,
            self.f32("preprocessor.featurizer.fb")?,
        )
        .map_err(|_| Error::Frontend)?;
        frontend.process(samples).map_err(|_| Error::Frontend)
    }

    pub fn subsample(
        &self,
        features: &[f32],
        frames: usize,
        valid: usize,
    ) -> Result<Encoded, Error> {
        if frames == 0
            || valid == 0
            || valid > frames
            || features.len() != frames.checked_mul(128).ok_or(Error::Shape)?
            || frames > self.max_samples / 160 + 1
        {
            return Err(Error::Shape);
        }
        let fused = if self.in_layer_team() {
            layer_team::frontend(features, frames, &self.frontend_weights()?)?
        } else {
            None
        };
        let (flattened, time) = match fused {
            Some(fused) => fused,
            None => self.stagewise_subsample(features, frames)?,
        };
        Ok(Encoded {
            data: self.linear("encoder.pre_encode.out", &flattened, time, true)?,
            frames: time,
            valid_frames: valid.div_ceil(8),
        })
    }

    fn frontend_weights(&self) -> Result<layer_team::Frontend<'_>, Error> {
        Ok(layer_team::Frontend {
            conv: self.conv_pair(0)?,
            depthwise: [self.conv_pair(2)?, self.conv_pair(5)?],
            pointwise: [self.pointwise_pair(3)?, self.pointwise_pair(6)?],
            backend: self.backend(),
            tier: self.f32_tier(),
        })
    }

    fn conv_pair(&self, index: usize) -> Result<(&[f32], &[f32]), Error> {
        Ok((
            self.f32(&format!("encoder.pre_encode.conv.{index}.weight"))?,
            self.f32(&format!("encoder.pre_encode.conv.{index}.bias"))?,
        ))
    }

    fn pointwise_pair(&self, index: usize) -> Result<(&matmul::F32Weights, &[f32]), Error> {
        let name = format!("encoder.pre_encode.conv.{index}.weight");
        let tensor = self.weights.tensor(&name).map_err(|_| Error::Weights)?;
        let TensorData::F32(weights) = &tensor.data else {
            return Err(Error::Weights);
        };
        Ok((
            weights,
            self.f32(&format!("encoder.pre_encode.conv.{index}.bias"))?,
        ))
    }

    fn stagewise_subsample(
        &self,
        features: &[f32],
        frames: usize,
    ) -> Result<(Vec<f32>, usize), Error> {
        let mut x = features.to_vec();
        let mut shape = ops::Shape2d {
            time: frames,
            frequency: 128,
            channels: 1,
        };
        for index in [0, 2, 3, 5, 6] {
            let depthwise = index == 2 || index == 5;
            let strided = index == 0 || depthwise;
            let config = ops::Conv2d {
                kernel: if strided { [3, 3] } else { [1, 1] },
                stride: if strided { [2, 2] } else { [1, 1] },
                padding: if strided {
                    [[1, 1], [1, 1]]
                } else {
                    [[0, 0], [0, 0]]
                },
            };
            let bias = self.f32(&format!("encoder.pre_encode.conv.{index}.bias"))?;
            let weights = self.f32(&format!("encoder.pre_encode.conv.{index}.weight"))?;
            let team = self.parallel() && strided;
            x = if team {
                layer_team::strided_conv2d(&x, shape, weights, bias, config, depthwise)?
            } else if depthwise {
                ops::depthwise_conv2d(&x, shape, weights, Some(bias), config)?
            } else if !strided && !self.pinned_non_affine() {
                let name = format!("encoder.pre_encode.conv.{index}.weight");
                let tensor = self.weights.tensor(&name).map_err(|_| Error::Weights)?;
                let TensorData::F32(weights) = &tensor.data else {
                    return Err(Error::Weights);
                };
                let rows = shape
                    .time
                    .checked_mul(shape.frequency)
                    .ok_or(Error::Shape)?;
                let result = if self.in_layer_team() {
                    self.team_subsample(&x, shape, weights, bias)
                } else {
                    let mut out = vec![0.0; x.len()];
                    matmul::fast::linear(
                        &x,
                        rows,
                        weights,
                        256,
                        256,
                        Some(bias),
                        &mut out,
                        self.backend(),
                        self.f32_tier(),
                    )
                    .map(|()| out)
                };
                match result {
                    Ok(out) => out,
                    Err(matmul::Error::NonFinite) => {
                        ops::conv2d(&x, shape, weights, Some(bias), 256, config)?
                    }
                    Err(error) => return Err(error.into()),
                }
            } else {
                ops::conv2d(&x, shape, weights, Some(bias), 256, config)?
            };
            shape = config.output_shape(shape, 256)?;
            if !depthwise {
                for value in &mut x {
                    *value = value.max(0.0);
                }
            }
        }
        let mut flattened = vec![0.0; x.len()];
        for t in 0..shape.time {
            for c in 0..256 {
                for f in 0..16 {
                    flattened[t * 4096 + c * 16 + f] = x[(t * 16 + f) * 256 + c];
                }
            }
        }
        Ok((flattened, shape.time))
    }

    pub fn encode(
        &self,
        features: &[f32],
        frames: usize,
        valid: usize,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<Encoded, Error> {
        if cancelled() {
            return Err(Error::Cancelled);
        }
        let _scratch = self.in_layer_team().then(layer_team::ScratchScope::new);
        let mut encoded = self.subsample(features, frames, valid)?;
        if self.in_layer_team() {
            check_encoded(&encoded)?;
            let table;
            let positions = match self.positions.positions(self, encoded.frames, cancelled) {
                Some(projected) => projected,
                None => {
                    table = layer_team::position_encoding(encoded.frames)?;
                    check_layer_input(&encoded, &table)?;
                    layer_team::Positions::Table(&table)
                }
            };
            encoded.data = layer_team::layers(self, &encoded, positions, cancelled)?;
            return Ok(encoded);
        }
        let positions = position_encoding(encoded.frames)?;
        for layer in 0..24 {
            if cancelled() {
                return Err(Error::Cancelled);
            }
            encoded.data = self.encoder_layer(layer, &encoded, &positions, cancelled)?;
        }
        Ok(encoded)
    }

    pub fn encoder_layer(
        &self,
        layer: usize,
        input: &Encoded,
        positions: &[f32],
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<Vec<f32>, Error> {
        if layer >= 24 {
            return Err(Error::Shape);
        }
        check_layer_input(input, positions)?;
        if self.in_layer_team() {
            return layer_team::layer(self, layer, input, positions, cancelled);
        }
        self.encoder_layer_inner(layer, input, positions, cancelled)
    }

    fn encoder_layer_inner(
        &self,
        layer: usize,
        input: &Encoded,
        positions: &[f32],
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<Vec<f32>, Error> {
        let prefix = format!("encoder.layers.{layer}");
        let mut x = input.data.clone();
        let y = self.norm(&format!("{prefix}.norm_feed_forward1"), &x)?;
        let y = self.ffn(&format!("{prefix}.feed_forward1"), &y, input.frames)?;
        add_scaled(&mut x, &y, 0.5)?;
        let y = self.norm(&format!("{prefix}.norm_self_att"), &x)?;
        let y = self.attention(
            &prefix,
            &y,
            input.frames,
            input.valid_frames,
            positions,
            cancelled,
        )?;
        add_scaled(&mut x, &y, 1.0)?;
        let y = self.norm(&format!("{prefix}.norm_conv"), &x)?;
        let y = self.linear(
            &format!("{prefix}.conv.pointwise_conv1"),
            &y,
            input.frames,
            false,
        )?;
        let mut y = self.conv_glu(&y)?;
        y[input.valid_frames * WIDTH..].fill(0.0);
        let y = ops::depthwise_conv1d(
            &y,
            input.frames,
            WIDTH,
            self.f32(&format!("{prefix}.conv.depthwise_conv.weight"))?,
            None,
            ops::Conv1d {
                kernel: 9,
                stride: 1,
                padding: [4, 4],
            },
        )?;
        let bn = format!("{prefix}.conv.batch_norm");
        let mut y = ops::batch_norm(
            &y,
            WIDTH,
            self.f32(&format!("{bn}.weight"))?,
            self.f32(&format!("{bn}.bias"))?,
            self.f32(&format!("{bn}.running_mean"))?,
            self.f32(&format!("{bn}.running_var"))?,
            1e-5,
        )?;
        self.activate_silu(&mut y)?;
        let y = self.linear(
            &format!("{prefix}.conv.pointwise_conv2"),
            &y,
            input.frames,
            false,
        )?;
        add_scaled(&mut x, &y, 1.0)?;
        let y = self.norm(&format!("{prefix}.norm_feed_forward2"), &x)?;
        let y = self.ffn(&format!("{prefix}.feed_forward2"), &y, input.frames)?;
        add_scaled(&mut x, &y, 0.5)?;
        self.norm(&format!("{prefix}.norm_out"), &x)
    }

    fn ffn(&self, name: &str, x: &[f32], frames: usize) -> Result<Vec<f32>, Error> {
        let mut hidden = self.linear(&format!("{name}.linear1"), x, frames, false)?;
        self.activate_silu(&mut hidden)?;
        self.linear(&format!("{name}.linear2"), &hidden, frames, false)
    }

    fn attention(
        &self,
        prefix: &str,
        x: &[f32],
        frames: usize,
        valid: usize,
        positions: &[f32],
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<Vec<f32>, Error> {
        let name = format!("{prefix}.self_attn");
        let project = |part| self.linear(&format!("{name}.{part}"), x, frames, false);
        let (q, k, v) = if prefix != "encoder.layers.17" && !self.pinned_non_affine() {
            let activations = matmul::affine::AffineActivations::quantize_range(
                x,
                frames,
                WIDTH,
                false,
                self.backend(),
                255,
                true,
            )?;
            let project_affine = |part| {
                let tensor = self
                    .weights
                    .tensor(&format!("{name}.{part}.weight"))
                    .map_err(|_| Error::Weights)?;
                let TensorData::PackedAffine(weight) = &tensor.data else {
                    return Err(Error::Weights);
                };
                let mut out = vec![0.0; x.len()];
                matmul::affine::linear_affine_widened(
                    &activations,
                    weight,
                    0..frames,
                    None,
                    &mut out,
                    self.backend(),
                )?;
                Ok::<_, Error>(out)
            };
            (
                project_affine("linear_q")?,
                project_affine("linear_k")?,
                project_affine("linear_v")?,
            )
        } else {
            (
                project("linear_q")?,
                project("linear_k")?,
                project("linear_v")?,
            )
        };
        let p = self.linear(
            &format!("{name}.linear_pos"),
            positions,
            frames * 2 - 1,
            false,
        )?;
        let u = self.f32(&format!("{name}.pos_bias_u"))?;
        let b = self.f32(&format!("{name}.pos_bias_v"))?;
        #[cfg(feature = "arm-bench")]
        if self.pinned_non_affine() {
            let context =
                reference_attention::context(&q, &k, &v, &p, u, b, frames, valid, cancelled)?;
            return self.linear(&format!("{name}.linear_out"), &context, frames, false);
        }
        let mut context = vec![0.0; frames * WIDTH];

        use fast_attention::{FastAttention, QUERY_TILE};
        let fast = ops::fast::FastOps::new().ok_or(Error::UnsupportedBackend)?;
        #[cfg(kleidiai_sme)]
        if self.f32_tier() == matmul::F32Tier::Sme2 {
            use sme_attention::{SmeAttention, HEADS, HEAD_DIM};
            let packed = SmeAttention::new(&k, &p, &v, frames, valid)?;
            let mut scratch = sme_attention::Scratch::default();
            let mut head_context = vec![0.0; valid * HEAD_DIM];
            for head in 0..HEADS {
                if cancelled() {
                    return Err(Error::Cancelled);
                }
                packed.head(&q, u, b, head, &fast, &mut scratch, &mut head_context)?;
                for (row, source) in context
                    .chunks_exact_mut(WIDTH)
                    .zip(head_context.chunks_exact(HEAD_DIM))
                {
                    row[head * HEAD_DIM..(head + 1) * HEAD_DIM].copy_from_slice(source);
                }
            }
            return self.linear(&format!("{name}.linear_out"), &context, frames, false);
        }
        let packed = FastAttention::new(&k, &p, &v, frames, valid).ok_or(Error::Shape)?;
        let mut scores = vec![0.0; QUERY_TILE * frames];
        let mut probabilities = vec![0.0; scores.len()];
        for t in (0..valid).step_by(QUERY_TILE) {
            if cancelled() {
                return Err(Error::Cancelled);
            }
            let elements = (valid - t).min(QUERY_TILE) * frames;
            let scores = &mut scores[..elements];
            let probabilities = &mut probabilities[..elements];
            for head in 0..8 {
                packed.scores(&q, u, b, t, head, scores);
                for row in scores.chunks_exact_mut(frames) {
                    row[valid..].fill(f32::NEG_INFINITY);
                }
                fast.softmax_into(scores, frames, probabilities)?;
                packed.av(probabilities, t, head, &mut context);
            }
        }
        self.linear(&format!("{name}.linear_out"), &context, frames, false)
    }

    pub fn predict(
        &self,
        token: usize,
        state: &PredictorState,
    ) -> Result<(Vec<f32>, PredictorState), Error> {
        if token > BLANK
            || state
                .hidden
                .iter()
                .chain(&state.cell)
                .any(|x| x.len() != HIDDEN)
        {
            return Err(Error::Shape);
        }
        if state
            .hidden
            .iter()
            .chain(&state.cell)
            .flatten()
            .any(|x| !x.is_finite())
        {
            return Err(Error::Numerical);
        }
        let embedding = self.f32("decoder.prediction.embed.weight")?;
        let mut x = embedding[token * HIDDEN..(token + 1) * HIDDEN].to_vec();
        let mut next = state.clone();
        if self.in_layer_team() {
            let prefix = "decoder.prediction.dec_rnn.lstm";
            let mut gates = vec![0.0; 4 * HIDDEN];
            let mut recurrent = [vec![0.0; 4 * HIDDEN], vec![0.0; 4 * HIDDEN]];
            let [r0, r1] = &mut recurrent;
            let (input, (first, second)) =
                crate::handoff_trace::region(crate::handoff_trace::Site::DecoderJoin, || {
                    rayon::join(
                        || {
                            crate::handoff_trace::task(|| {
                                self.layer0_input_gates(token, &x, &mut gates)
                            })
                        },
                        || {
                            rayon::join(
                                || {
                                    crate::handoff_trace::task(|| {
                                        self.lstm_linear(
                                            &format!("{prefix}.weight_hh_l0"),
                                            &format!("{prefix}.bias_hh_l0"),
                                            &state.hidden[0],
                                            r0,
                                        )
                                    })
                                },
                                || {
                                    crate::handoff_trace::task(|| {
                                        self.lstm_linear(
                                            &format!("{prefix}.weight_hh_l1"),
                                            &format!("{prefix}.bias_hh_l1"),
                                            &state.hidden[1],
                                            r1,
                                        )
                                    })
                                },
                            )
                        },
                    )
                });
            input?;
            first?;
            second?;
            let [cell, hidden] = [&mut next.cell[0], &mut next.hidden[0]];
            layer_team::lstm_cells(&gates, r0, &state.cell[0], cell, hidden);
            x.clone_from(&next.hidden[0]);
            self.lstm_linear(
                &format!("{prefix}.weight_ih_l1"),
                &format!("{prefix}.bias_ih_l1"),
                &x,
                &mut gates,
            )?;
            let [cell, hidden] = [&mut next.cell[1], &mut next.hidden[1]];
            layer_team::lstm_cells(&gates, r1, &state.cell[1], cell, hidden);
            x.clone_from(&next.hidden[1]);
            return Ok((x, next));
        }
        for layer in 0..2 {
            let prefix = "decoder.prediction.dec_rnn.lstm";
            let mut gates = vec![0.0; 4 * HIDDEN];
            let mut recurrent = vec![0.0; 4 * HIDDEN];
            self.lstm_linear(
                &format!("{prefix}.weight_ih_l{layer}"),
                &format!("{prefix}.bias_ih_l{layer}"),
                &x,
                &mut gates,
            )?;
            self.lstm_linear(
                &format!("{prefix}.weight_hh_l{layer}"),
                &format!("{prefix}.bias_hh_l{layer}"),
                &state.hidden[layer],
                &mut recurrent,
            )?;
            lstm_cell(
                &gates,
                &recurrent,
                &state.cell[layer],
                0,
                &mut next.cell[layer],
                &mut next.hidden[layer],
            );
            x.clone_from(&next.hidden[layer]);
        }
        Ok((x, next))
    }

    fn layer0_input_gates(
        &self,
        token: usize,
        embedding: &[f32],
        gates: &mut [f32],
    ) -> Result<(), Error> {
        if self.gate_memo.get(token, gates) {
            return Ok(());
        }
        self.lstm_linear(
            "decoder.prediction.dec_rnn.lstm.weight_ih_l0",
            "decoder.prediction.dec_rnn.lstm.bias_ih_l0",
            embedding,
            gates,
        )?;
        self.gate_memo.insert(token, gates);
        Ok(())
    }

    fn lstm_linear(
        &self,
        weight: &str,
        bias: &str,
        input: &[f32],
        output: &mut [f32],
    ) -> Result<(), Error> {
        let tensor = self.weights.tensor(weight).map_err(|_| Error::Weights)?;
        let bias = Some(self.f32(bias)?);
        match &tensor.data {
            TensorData::F32(w) if self.in_layer_team() => layer_team::matvec_f32_reference(
                input,
                w,
                4 * HIDDEN,
                HIDDEN,
                bias,
                output,
                self.backend(),
            )?,
            TensorData::F32(w) => matmul::linear_f32_weights(
                input,
                1,
                w,
                4 * HIDDEN,
                HIDDEN,
                bias,
                output,
                self.backend(),
            )?,
            TensorData::RowQ8(w) => matmul::linear_q8_weights(
                &matmul::quantize_rows(input, 1, HIDDEN)?,
                w,
                bias,
                output,
                self.backend(),
            )?,
            _ => return Err(Error::Weights),
        }
        Ok(())
    }

    fn joint_projected(&self, encoder: &[f32], predictor: &[f32]) -> Result<Vec<f32>, Error> {
        let input: Vec<f32> = encoder
            .iter()
            .zip(predictor)
            .map(|(a, b)| (a + b).max(0.0))
            .collect();
        self.joint_row("joint.joint_net.2", &input)
    }

    fn joint_row(&self, name: &str, input: &[f32]) -> Result<Vec<f32>, Error> {
        if self.in_layer_team() {
            let tensor = self
                .weights
                .tensor(&format!("{name}.weight"))
                .map_err(|_| Error::Weights)?;
            let bias = self.f32(&format!("{name}.bias"))?;
            if let (TensorData::RowQ8(weights), &[n, k]) = (&tensor.data, tensor.shape.as_slice()) {
                if k != input.len() {
                    return Err(Error::Shape);
                }
                let mut output = vec![0.0; n];
                layer_team::matvec_q8(
                    &matmul::quantize_rows(input, 1, input.len())?,
                    weights,
                    bias,
                    &mut output,
                    self.backend(),
                )?;
                return Ok(output);
            }
        }
        self.linear(name, input, 1, true)
    }

    pub fn decode(
        &self,
        encoded: &Encoded,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<DecodeResult, Error> {
        if encoded.valid_frames > encoded.frames
            || encoded.data.len() != encoded.frames.checked_mul(WIDTH).ok_or(Error::Shape)?
        {
            return Err(Error::Shape);
        }
        if cancelled() {
            return Err(Error::Cancelled);
        }
        let encoder = self.linear("joint.enc", &encoded.data, encoded.frames, true)?;
        let (prediction, mut state) = self.predict(BLANK, &PredictorState::default())?;
        let mut prediction = self.joint_row("joint.pred", &prediction)?;
        let mut walk = GreedyWalk::default();
        let mut result = DecodeResult::default();
        while walk.frame < encoded.valid_frames {
            if cancelled() {
                return Err(Error::Cancelled);
            }
            let logits = self.joint_projected(
                &encoder[walk.frame * HIDDEN..(walk.frame + 1) * HIDDEN],
                &prediction,
            )?;
            let step = walk.step(&logits[..=BLANK], &logits[BLANK + 1..])?;
            let token = step.token;
            result.steps.push(step);
            if token != BLANK {
                result.tokens.push(token as u32);
                let (next_prediction, next_state) = self.predict(token, &state)?;
                state = next_state;
                prediction = self.joint_row("joint.pred", &next_prediction)?;
            }
        }
        Ok(result)
    }
}

fn lstm_cell(
    gates: &[f32],
    recurrent: &[f32],
    previous: &[f32],
    start: usize,
    cell: &mut [f32],
    hidden: &mut [f32],
) {
    for (offset, (cell, hidden)) in cell.iter_mut().zip(hidden).enumerate() {
        let i = start + offset;
        let input = ops::sigmoid(gates[i] + recurrent[i]);
        let forget = ops::sigmoid(gates[HIDDEN + i] + recurrent[HIDDEN + i]);
        let candidate = crate::math::tanhf(gates[2 * HIDDEN + i] + recurrent[2 * HIDDEN + i]);
        let output = ops::sigmoid(gates[3 * HIDDEN + i] + recurrent[3 * HIDDEN + i]);
        *cell = forget * previous[i] + input * candidate;
        *hidden = output * crate::math::tanhf(*cell);
    }
}

fn check_encoded(input: &Encoded) -> Result<(), Error> {
    if input.frames == 0
        || input.valid_frames == 0
        || input.valid_frames > input.frames
        || input.data.len() != input.frames.checked_mul(WIDTH).ok_or(Error::Shape)?
    {
        return Err(Error::Shape);
    }
    Ok(())
}

fn check_layer_input(input: &Encoded, positions: &[f32]) -> Result<(), Error> {
    check_encoded(input)?;
    if positions.len() != (2 * input.frames - 1) * WIDTH {
        return Err(Error::Shape);
    }
    Ok(())
}

pub fn position_encoding(frames: usize) -> Result<Vec<f32>, Error> {
    if frames == 0 {
        return Err(Error::Shape);
    }
    let count = frames
        .checked_mul(2)
        .and_then(|x| x.checked_sub(1))
        .and_then(|x| x.checked_mul(WIDTH))
        .ok_or(Error::Shape)?;
    let mut result = vec![0.0; count];
    for (p, row) in result.chunks_exact_mut(WIDTH).enumerate() {
        position_row(frames, p, row);
    }
    Ok(result)
}

fn position_row(frames: usize, p: usize, row: &mut [f32]) {
    let position = frames as f32 - 1.0 - p as f32;
    for d in (0..WIDTH).step_by(2) {
        let angle = position * crate::math::expf(d as f32 * -(10000.0_f32.ln() / WIDTH as f32));
        row[d] = crate::math::sinf(angle);
        row[d + 1] = crate::math::cosf(angle);
    }
}

#[derive(Default, Debug, Clone)]
pub struct GreedyWalk {
    pub frame: usize,
    last_label_frame: Option<usize>,
    same_frame_labels: usize,
}
impl GreedyWalk {
    pub(crate) fn step(
        &mut self,
        token_logits: &[f32],
        duration_logits: &[f32],
    ) -> Result<StepMargin, Error> {
        if duration_logits.len() != 5 {
            return Err(Error::Shape);
        }
        let (token, token_runner_up, token_margin) = winning_margin(token_logits)?;
        let (duration, duration_runner_up, duration_margin) = winning_margin(duration_logits)?;
        let frame = self.frame;
        let blank = token == token_logits.len() - 1;
        let (advanced_frames, forced_symbol_limit) = self.advance(blank, duration)?;
        Ok(StepMargin {
            frame,
            token,
            token_runner_up,
            token_margin,
            duration,
            duration_runner_up,
            duration_margin,
            advanced_frames,
            forced_symbol_limit,
        })
    }

    fn advance(&mut self, blank: bool, duration: usize) -> Result<(usize, bool), Error> {
        let old = self.frame;
        let mut advance = duration;
        if blank {
            advance = advance.max(1);
        } else if self.last_label_frame == Some(old) {
            self.same_frame_labels += 1;
        } else {
            self.same_frame_labels = 1;
            self.last_label_frame = Some(old);
        }
        let forced = !blank && advance == 0 && self.same_frame_labels >= MAX_SYMBOLS;
        if forced {
            advance = 1;
        }
        self.frame = self.frame.checked_add(advance).ok_or(Error::Limit)?;
        Ok((advance, forced))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(len: usize, seed: u32) -> Vec<f32> {
        let mut state = seed;
        (0..len)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((state >> 8) as f32 / (1 << 24) as f32 - 0.5) * 0.25
            })
            .collect()
    }

    fn decoder_model(memo_cap: usize) -> Model {
        use crate::weights::Tensor;
        use std::sync::Arc;
        let f32_tensor = |shape: Vec<usize>, seed: u32| {
            let len = shape.iter().product();
            Tensor {
                shape,
                data: TensorData::F32(Arc::new(matmul::F32Weights::new(data(len, seed)).unwrap())),
            }
        };
        let q8_tensor = |n: usize, k: usize, seed: u32| Tensor {
            shape: vec![n, k],
            data: TensorData::RowQ8(Arc::new(
                matmul::Q8Weights::new(matmul::quantize_rows(&data(n * k, seed), n, k).unwrap())
                    .unwrap(),
            )),
        };
        let mut tensors = std::collections::BTreeMap::new();
        let lstm = "decoder.prediction.dec_rnn.lstm";
        tensors.insert(
            "decoder.prediction.embed.weight".into(),
            f32_tensor(vec![BLANK + 1, HIDDEN], 3),
        );
        for (index, name) in ["ih_l0", "hh_l0", "ih_l1", "hh_l1"].iter().enumerate() {
            let seed = 10 + index as u32;
            tensors.insert(
                format!("{lstm}.weight_{name}"),
                f32_tensor(vec![4 * HIDDEN, HIDDEN], seed),
            );
            tensors.insert(
                format!("{lstm}.bias_{name}"),
                f32_tensor(vec![4 * HIDDEN], seed + 20),
            );
        }
        tensors.insert("joint.enc.weight".into(), q8_tensor(HIDDEN, WIDTH, 40));
        tensors.insert("joint.enc.bias".into(), f32_tensor(vec![HIDDEN], 41));
        tensors.insert("joint.pred.weight".into(), q8_tensor(HIDDEN, HIDDEN, 42));
        tensors.insert("joint.pred.bias".into(), f32_tensor(vec![HIDDEN], 43));
        let outputs = BLANK + 1 + 5;
        tensors.insert(
            "joint.joint_net.2.weight".into(),
            q8_tensor(outputs, HIDDEN, 44),
        );
        let mut bias = data(outputs, 45);
        for (token, value) in bias.iter_mut().enumerate().take(BLANK) {
            *value += if token % 211 == 1 { 6.0 } else { -6.0 };
        }
        tensors.insert(
            "joint.joint_net.2.bias".into(),
            Tensor {
                shape: vec![outputs],
                data: TensorData::F32(Arc::new(matmul::F32Weights::new(bias).unwrap())),
            },
        );
        Model {
            weights: Weights::from_tensors(tensors),
            max_samples: 0,
            pool: Pool::new(4).unwrap(),
            #[cfg(feature = "arm-bench")]
            w8_backend: None,
            #[cfg(feature = "arm-bench")]
            int8_sme: false,
            f32_tier: matmul::F32Tier::Neon,
            gate_memo: gate_memo::GateMemo::new(memo_cap),
            positions: layer_team::PositionCache::default(),
        }
    }

    fn decode_bits(model: &Model, encoded: &Encoded) -> (Vec<u32>, Vec<[u64; 9]>) {
        let result = model.run(|| model.decode(encoded, &|| false)).unwrap();
        let steps = result
            .steps
            .iter()
            .map(|s| {
                [
                    s.frame as u64,
                    s.token as u64,
                    s.token_runner_up as u64,
                    u64::from(s.token_margin.to_bits()),
                    s.duration as u64,
                    s.duration_runner_up as u64,
                    u64::from(s.duration_margin.to_bits()),
                    s.advanced_frames as u64,
                    u64::from(s.forced_symbol_limit),
                ]
            })
            .collect();
        (result.tokens, steps)
    }

    fn encoded(frames: usize) -> Encoded {
        Encoded {
            data: data(frames * WIDTH, 7).iter().map(|x| x * 8.0).collect(),
            frames,
            valid_frames: frames,
        }
    }

    #[test]
    fn decoder_memo_on_off_bit_identical() {
        if !matmul::fast::available(BACKEND) {
            return;
        }
        let encoded = encoded(16);
        let off = decoder_model(0);
        if !off.in_layer_team() {
            return;
        }
        let reference = decode_bits(&off, &encoded);
        assert_eq!(off.gate_memo.len(), 0);
        let emitted = reference.0.len();
        let distinct = reference
            .0
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len();
        assert!(emitted > distinct && distinct > 3, "{emitted} {distinct}");
        for cap in [2, gate_memo::DECODER_MEMO_CAP] {
            let on = decoder_model(cap);
            assert_eq!(
                decode_bits(&on, &encoded),
                reference,
                "first pass cap {cap}"
            );
            assert_eq!(on.gate_memo.len(), (distinct + 1).min(cap));
            assert_eq!(decode_bits(&on, &encoded), reference, "warm pass cap {cap}");
        }
    }

    #[test]
    fn decoder_memo_never_exceeds_cap() {
        let memo = gate_memo::GateMemo::new(4);
        let mut out = [0.0f32; 3];
        for token in 0..64 {
            memo.insert(token, &[token as f32, 1.0, 2.0]);
            assert!(memo.len() <= 4);
            assert!(memo.get(token, &mut out));
            assert_eq!(out, [token as f32, 1.0, 2.0]);
            if token >= 4 {
                assert!(!memo.get(token - 4, &mut out));
            }
        }
        assert!(memo.get(61, &mut out));
        memo.insert(64, &[64.0, 1.0, 2.0]);
        assert!(memo.get(61, &mut out) && !memo.get(60, &mut out));
        assert_eq!(memo.len(), 4);
        let off = gate_memo::GateMemo::new(0);
        off.insert(1, &[1.0, 2.0, 3.0]);
        assert_eq!(off.len(), 0);
        assert!(!off.get(1, &mut out));

        if !matmul::fast::available(BACKEND) {
            return;
        }
        let model = decoder_model(3);
        if !model.in_layer_team() {
            return;
        }
        let (tokens, _) = decode_bits(&model, &encoded(16));
        assert!(
            tokens
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                > 3
        );
        assert_eq!(model.gate_memo.len(), 3);
    }
    #[test]
    fn tdt_blank_zero_skips_and_symbol_limit_counts_only_current_frame() {
        let mut walk = GreedyWalk::default();
        assert_eq!(walk.advance(true, 0), Ok((1, false)));
        for _ in 0..9 {
            assert_eq!(walk.advance(false, 0), Ok((0, false)));
        }
        assert_eq!(walk.advance(false, 0), Ok((1, true)));
        for _ in 0..9 {
            assert_eq!(walk.advance(false, 0), Ok((0, false)));
        }
        assert_eq!(walk.advance(false, 4), Ok((4, false)));
        assert_eq!(walk.frame, 6);
        assert_eq!(walk.advance(false, 0), Ok((0, false)));
    }
    #[test]
    fn relative_shift_matches_padded_reshape() {
        for t in 1..12 {
            let width = 2 * t - 1;
            let mut padded = Vec::new();
            for q in 0..t {
                padded.push(usize::MAX);
                for p in 0..width {
                    padded.push(q * width + p);
                }
            }
            let shifted = &padded[t..];
            for q in 0..t {
                for k in 0..t {
                    assert_eq!(
                        shifted[q * width + k],
                        q * width + relative_position_index(t, q, k).unwrap()
                    );
                }
            }
        }
    }
    #[test]
    fn winning_margin_preserves_first_index_ties() {
        assert_eq!(winning_margin(&[2.0, 2.0, 1.0]), Ok((0, 1, 0.0)));
        assert_eq!(winning_margin(&[0.0, 2.0, 1.0]), Ok((1, 2, 1.0)));
        assert_eq!(winning_margin(&[f32::NAN, 0.0]), Err(Error::Numerical));
    }

    #[cfg(all(target_arch = "aarch64", feature = "arm-bench"))]
    #[test]
    #[ignore = "native microbenchmark; QEMU timings are not evidence"]
    fn arm_encoder_op_throughput() {
        use std::time::Instant;
        let fill = |len: usize, seed: u32| -> Vec<f32> {
            let mut state = seed;
            (0..len)
                .map(|_| {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    ((state >> 8) as f32 / 8_388_608.0 - 1.0) * 0.5
                })
                .collect()
        };
        let median_ms = |f: &mut dyn FnMut()| {
            f();
            let mut samples: Vec<f64> = (0..7)
                .map(|_| {
                    let start = Instant::now();
                    f();
                    start.elapsed().as_secs_f64() * 1e3
                })
                .collect();
            samples.sort_by(f64::total_cmp);
            samples[3]
        };
        let report = |op: &str, reference: f64, fast: f64| {
            println!(
                "arm_encoder_op op={op} frames=136 workers=1 exact_ms={reference:.3} fast_ms={fast:.3} speedup={:.2}",
                reference / fast
            );
        };
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap();
        pool.install(|| {
            let frames = 136;
            let backend = matmul::Backend::Neon;
            for (op, m, n, k) in [
                ("pointwise_conv1", frames, 2048, WIDTH),
                ("pointwise_conv2", frames, WIDTH, WIDTH),
                ("subsample_conv3", 64 * frames, 256, 256),
                ("subsample_conv6", 16 * frames, 256, 256),
            ] {
                let x = fill(m * k, 3);
                let w = matmul::F32Weights::new(fill(n * k, 5)).unwrap();
                let mut y = vec![0.0; m * n];
                let reference = median_ms(&mut || {
                    matmul::linear_f32_weights(&x, m, &w, n, k, None, &mut y, backend).unwrap()
                });
                let fast = median_ms(&mut || {
                    matmul::fast::linear(
                        &x,
                        m,
                        &w,
                        n,
                        k,
                        None,
                        &mut y,
                        backend,
                        matmul::F32Tier::Neon,
                    )
                    .unwrap()
                });
                report(op, reference, fast);
            }
            if matmul::F32Tier::sme2_supported() {
                for (op, m, n, k) in [
                    ("pointwise_conv1", frames, 2048, WIDTH),
                    ("pointwise_conv2", frames, WIDTH, WIDTH),
                    ("ffn_linear1", frames, 4096, WIDTH),
                    ("ffn_linear2", frames, WIDTH, 4096),
                    ("pre_encode_out", frames, WIDTH, 4096),
                    ("subsample_conv6", 16 * frames, 256, 256),
                ] {
                    let x = fill(m * k, 3);
                    let w = matmul::F32Weights::new(fill(n * k, 5)).unwrap();
                    let mut y = vec![0.0; m * n];
                    let mut time = |tier| {
                        median_ms(&mut || {
                            matmul::fast::linear(&x, m, &w, n, k, None, &mut y, backend, tier)
                                .unwrap()
                        })
                    };
                    let neon = time(matmul::F32Tier::Neon);
                    let sme = time(matmul::F32Tier::Sme2);
                    let gmac = (m * n * k) as f64 / 1e9;
                    println!(
                        "arm_sme_op op={op} m={m} n={n} k={k} workers=1 neon_ms={neon:.3} sme2_ms={sme:.3} neon_gmacs={:.1} sme2_gmacs={:.1}",
                        gmac / neon * 1e3,
                        gmac / sme * 1e3
                    );
                }
            }
            #[cfg(kleidiai_sme)]
            if matmul::exact_sme::available() {
                let (m, n, k) = (frames, WIDTH, 4096);
                let x = fill(m * k, 3);
                let w = matmul::F32Weights::new(fill(n * k, 5)).unwrap();
                let mut y = vec![0.0; m * n];
                let neon = median_ms(&mut || {
                    matmul::linear_f32_weights(&x, m, &w, n, k, None, &mut y, backend).unwrap()
                });
                let sme = median_ms(&mut || {
                    matmul::exact_sme::linear(&x, m, &w, n, k, None, &mut y).unwrap()
                });
                let gmac = (m * n * k) as f64 / 1e9;
                println!(
                    "arm_sme_op op=pre_encode_out_exact m={m} n={n} k={k} workers=1 neon_ms={neon:.3} sme2_f64_ms={sme:.3} neon_gmacs={:.1} sme2_f64_gmacs={:.1}",
                    gmac / neon * 1e3,
                    gmac / sme * 1e3
                );
            }
            let [q, k, v] = [7, 11, 13].map(|seed| fill(frames * WIDTH, seed));
            let p = fill((2 * frames - 1) * WIDTH, 17);
            let [u, b] = [19, 23].map(|seed| fill(WIDTH, seed));
            let reference = median_ms(&mut || {
                reference_attention::context(&q, &k, &v, &p, &u, &b, frames, frames, &|| false)
                    .unwrap();
            });
            let ops = ops::fast::FastOps::new().unwrap();
            let fast = median_ms(&mut || {
                use fast_attention::{FastAttention, QUERY_TILE};
                let packed = FastAttention::new(&k, &p, &v, frames, frames).unwrap();
                let mut context = vec![0.0; frames * WIDTH];
                let mut scores = vec![0.0; QUERY_TILE * frames];
                let mut probabilities = vec![0.0; scores.len()];
                for t in (0..frames).step_by(QUERY_TILE) {
                    let len = (frames - t).min(QUERY_TILE) * frames;
                    for head in 0..8 {
                        packed.scores(&q, &u, &b, t, head, &mut scores[..len]);
                        ops.softmax_into(&scores[..len], frames, &mut probabilities[..len])
                            .unwrap();
                        packed.av(&probabilities[..len], t, head, &mut context);
                    }
                }
            });
            report("attention_context", reference, fast);
            #[cfg(kleidiai_sme)]
            if matmul::F32Tier::sme2_supported() {
                use sme_attention::{Scratch, SmeAttention, HEADS, HEAD_DIM};
                let sme = median_ms(&mut || {
                    let packed = SmeAttention::new(&k, &p, &v, frames, frames).unwrap();
                    let mut scratch = Scratch::default();
                    let mut out = vec![0.0; frames * HEAD_DIM];
                    for head in 0..HEADS {
                        packed
                            .head(&q, &u, &b, head, &ops, &mut scratch, &mut out)
                            .unwrap();
                    }
                });
                println!(
                    "arm_sme_op op=attention_context frames={frames} workers=1 neon_ms={fast:.3} sme2_ms={sme:.3}"
                );
            }
        });
    }
}
