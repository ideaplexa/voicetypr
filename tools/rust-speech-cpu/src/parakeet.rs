use crate::frontend::{Config as FrontendConfig, Frontend, ReferenceMode};
use crate::kernels::{matmul, ops};
use crate::weights::{TensorData, Weights};
use std::sync::Arc;

#[cfg(feature = "affine-bench")]
#[path = "parakeet/fast_attention.rs"]
mod fast_attention;
#[cfg(feature = "affine-bench")]
#[path = "parakeet/layer_team.rs"]
mod layer_team;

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
    State,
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
            Self::State => "parakeet_state",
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Precision {
    F32,
    RowQ8WeightsAndActivationsExperimental,
}

#[cfg(feature = "affine-bench")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MathMode {
    Reference,
    Fast,
}

#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub precision: Precision,
    pub backend: matmul::Backend,
    pub frontend: ReferenceMode,
    pub max_samples: usize,
    pub max_weight_bytes: usize,
}

pub struct Model {
    weights: Weights,
    options: Options,
    #[cfg(feature = "host")]
    executor: Option<crate::executor::Executor>,
    #[cfg(feature = "affine-bench")]
    affine_fixture: Option<Arc<crate::affine_bench::Fixture>>,
    #[cfg(feature = "affine-bench")]
    math_mode: MathMode,
    #[cfg(feature = "affine-bench")]
    layer17_policy: bool,
    #[cfg(feature = "affine-bench")]
    layer_pool: Option<layer_team::Pool>,
    #[cfg(feature = "affine-bench")]
    threads: u32,
}

#[allow(clippy::too_many_arguments)]
fn dense_f32(
    input: &[f32],
    rows: usize,
    weights: &matmul::F32Weights,
    output_width: usize,
    input_width: usize,
    bias: Option<&[f32]>,
    output: &mut [f32],
    backend: matmul::Backend,
    fast: bool,
) -> Result<(), matmul::Error> {
    #[cfg(feature = "affine-bench")]
    if fast {
        return matmul::fast::linear(
            input,
            rows,
            weights,
            output_width,
            input_width,
            bias,
            output,
            backend,
        );
    }
    let _ = fast;
    matmul::linear_f32_weights(
        input,
        rows,
        weights,
        output_width,
        input_width,
        bias,
        output,
        backend,
    )
}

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
    pub timestamps: Vec<usize>,
    pub durations: Vec<usize>,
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

pub fn relative_position_index(frames: usize, query: usize, key: usize) -> Result<usize, Error> {
    if frames == 0 || query >= frames || key >= frames {
        return Err(Error::Shape);
    }
    Ok(frames - 1 - query + key)
}

impl Model {
    pub fn load(bytes: &[u8], options: Options) -> Result<Self, Error> {
        if !options.backend.is_supported() {
            return Err(Error::UnsupportedBackend);
        }
        if options.max_samples < 320 || options.max_samples > 16_000 * 60 * 30 {
            return Err(Error::Limit);
        }
        let weights =
            Weights::load(bytes, options.max_weight_bytes).map_err(|error| match error {
                crate::weights::Error::Limit | crate::weights::Error::Allocation => Error::Limit,
                _ => Error::Weights,
            })?;
        Self::from_weights(weights, options)
    }

    fn from_weights(weights: Weights, options: Options) -> Result<Self, Error> {
        weights.validate_parakeet().map_err(|_| Error::Weights)?;
        if weights.has_q8()
            != (options.precision == Precision::RowQ8WeightsAndActivationsExperimental)
        {
            return Err(Error::Weights);
        }
        Ok(Self {
            weights,
            options,
            #[cfg(feature = "host")]
            executor: None,
            #[cfg(feature = "affine-bench")]
            affine_fixture: None,
            #[cfg(feature = "affine-bench")]
            math_mode: MathMode::Reference,
            #[cfg(feature = "affine-bench")]
            layer17_policy: false,
            #[cfg(feature = "affine-bench")]
            layer_pool: None,
            #[cfg(feature = "affine-bench")]
            threads: 1,
        })
    }

    #[cfg(feature = "affine-bench")]
    pub(crate) fn load_compact_w7(bytes: &[u8], options: Options) -> Result<Self, Error> {
        if options.backend != matmul::Backend::Avx2 || !matmul::fast::available(options.backend) {
            return Err(Error::UnsupportedBackend);
        }
        if options.max_samples < 320 || options.max_samples > 16_000 * 60 * 30 {
            return Err(Error::Limit);
        }
        let (weights, fixture) = Weights::load_compact_w7(bytes).map_err(|error| match error {
            crate::weights::Error::Limit | crate::weights::Error::Allocation => Error::Limit,
            _ => Error::Weights,
        })?;
        let mut model = Self::from_weights(weights, options)?;
        model.set_affine_fixture(fixture)?;
        model.layer17_policy = true;
        Ok(model)
    }

    #[cfg(feature = "affine-bench")]
    pub(crate) fn set_layer17_policy(&mut self, weights: &std::path::Path) -> Result<(), Error> {
        if self.affine_fixture.is_none() {
            return Err(Error::Weights);
        }
        self.weights
            .apply_benchmark_layer17(
                Weights::benchmark_layer17(weights).map_err(|_| Error::Weights)?,
            )
            .map_err(|_| Error::Weights)?;
        self.layer17_policy = true;
        Ok(())
    }

    #[cfg(feature = "affine-bench")]
    pub(crate) fn set_math_mode(&mut self, mode: MathMode) -> Result<(), Error> {
        if mode == MathMode::Fast && !matmul::fast::available(self.options.backend) {
            return Err(Error::UnsupportedBackend);
        }
        if self.math_mode != mode && self.threads > 1 {
            if mode == MathMode::Fast {
                let pool = layer_team::Pool::new(self.threads)?;
                self.executor = None;
                self.layer_pool = Some(pool);
            } else {
                let executor =
                    crate::executor::Executor::new(self.threads).map_err(|_| Error::Limit)?;
                self.layer_pool = None;
                self.executor = Some(executor);
            }
        }
        self.math_mode = mode;
        Ok(())
    }

    fn fast_math(&self) -> bool {
        #[cfg(feature = "affine-bench")]
        {
            self.math_mode == MathMode::Fast
        }
        #[cfg(not(feature = "affine-bench"))]
        {
            false
        }
    }

    #[cfg(feature = "affine-bench")]
    fn in_layer_team(&self) -> bool {
        self.layer_pool
            .as_ref()
            .is_some_and(layer_team::Pool::owns_current_thread)
    }

    #[cfg(feature = "affine-bench")]
    pub(crate) fn benchmark_worker_affinity(&self) -> &[usize] {
        self.layer_pool
            .as_ref()
            .map_or(&[], layer_team::Pool::affinity_masks)
    }

    #[cfg(feature = "affine-bench")]
    pub(crate) fn benchmark_uses_k4(&self) -> bool {
        self.affine_fixture.as_ref().is_some_and(|f| f.uses_k4())
    }

    #[cfg(feature = "affine-bench")]
    fn affine_applies(&self, name: &str) -> bool {
        self.affine_fixture.is_some()
            && (!self.layer17_policy || name.starts_with("encoder.layers."))
    }

    #[cfg(feature = "affine-bench")]
    pub(crate) fn set_affine_fixture(
        &mut self,
        fixture: Arc<crate::affine_bench::Fixture>,
    ) -> Result<(), Error> {
        if self.options.precision != Precision::RowQ8WeightsAndActivationsExperimental {
            return Err(Error::Weights);
        }
        self.affine_fixture = Some(fixture);
        Ok(())
    }

    pub fn set_threads(&mut self, count: u32) -> Result<(), Error> {
        #[cfg(feature = "affine-bench")]
        {
            if !matches!(count, 1 | 2 | 4 | 8) {
                return Err(Error::Limit);
            }
            if self.fast_math() {
                self.layer_pool = if count == 1 {
                    None
                } else {
                    Some(layer_team::Pool::new(count)?)
                };
                self.executor = None;
                self.threads = count;
                return Ok(());
            }
            self.threads = count;
        }
        if count == 1 {
            #[cfg(feature = "host")]
            {
                self.executor = None;
            }
            return Ok(());
        }
        #[cfg(feature = "host")]
        {
            self.executor = Some(crate::executor::Executor::new(count).map_err(|_| Error::Limit)?);
            Ok(())
        }
        #[cfg(not(feature = "host"))]
        {
            Err(Error::UnsupportedBackend)
        }
    }

    pub fn options(&self) -> Options {
        self.options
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
        self.linear_with_q8(name, input, rows, bias, None)
    }

    fn linear_with_q8(
        &self,
        name: &str,
        input: &[f32],
        rows: usize,
        bias: bool,
        quantized: Option<&matmul::Q8Rows>,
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
        if let Some(q) = quantized {
            if q.rows != rows
                || q.cols != input_width
                || q.values.len() != input.len()
                || q.scales.len() != rows
            {
                return Err(Error::Shape);
            }
        }
        let bias = if bias {
            Some(self.f32(&format!("{name}.bias"))?)
        } else {
            None
        };
        #[cfg(feature = "affine-bench")]
        if let Some(fixture) = self.affine_fixture.as_ref().filter(|_| {
            (tensor.data.affine_projection()
                || self
                    .affine_fixture
                    .as_ref()
                    .is_some_and(|f| f.pointwise(name)))
                && (!self.layer17_policy || name.starts_with("encoder.layers."))
        }) {
            let weight = fixture.weight(name).ok_or(Error::Weights)?;
            if weight.rows() != output_width || weight.cols() != input_width {
                return Err(Error::Weights);
            }
            let a = Arc::new(matmul::affine::AffineActivations::quantize_range(
                input,
                rows,
                input_width,
                name == "joint.enc",
                self.options.backend,
                fixture.activation_max(name),
                fixture.k4(name),
            )?);
            return self.affine_dense(a, weight, rows, bias, output_len);
        }
        let fast = self.fast_math() && name != "encoder.pre_encode.out";
        #[cfg(feature = "affine-bench")]
        if self.in_layer_team() && name == "encoder.pre_encode.out" {
            if let TensorData::F32(weights) = &tensor.data {
                return layer_team::input_projection(
                    input,
                    weights,
                    output_width,
                    input_width,
                    bias,
                    self.options.backend,
                );
            }
        }
        #[cfg(feature = "host")]
        if rows >= 2 {
            if let Some(executor) = &self.executor {
                let input: Arc<[f32]> = input.into();
                let bias: Option<Arc<[f32]>> = bias.map(Into::into);
                let backend = self.options.backend;
                let values = match &tensor.data {
                    TensorData::F32(weights) => {
                        #[cfg(feature = "affine-bench")]
                        if fast {
                            matmul::fast::prepare(weights, output_width, input_width)?;
                        }
                        let weights = weights.clone();
                        executor.run(move |index, count| {
                            let tiles = rows.div_ceil(2);
                            let start = (tiles * index / count) * 2;
                            let end = ((tiles * (index + 1) / count) * 2).min(rows);
                            let mut out = vec![0.; (end - start) * output_width];
                            dense_f32(
                                &input[start * input_width..end * input_width],
                                end - start,
                                &weights,
                                output_width,
                                input_width,
                                bias.as_deref(),
                                &mut out,
                                backend,
                                fast,
                            )?;
                            Ok::<_, matmul::Error>(out)
                        })
                    }
                    TensorData::RowQ8(weights) => {
                        let weights = weights.clone();
                        let q = Arc::new(if let Some(q) = quantized {
                            q.clone()
                        } else {
                            matmul::quantize_rows(&input, rows, input_width)?
                        });
                        executor.run(move |index, count| {
                            let tiles = rows.div_ceil(2);
                            let start = (tiles * index / count) * 2;
                            let end = ((tiles * (index + 1) / count) * 2).min(rows);
                            let a = matmul::Q8Rows {
                                rows: end - start,
                                cols: input_width,
                                values: q.values[start * input_width..end * input_width].to_vec(),
                                scales: q.scales[start..end].to_vec(),
                            };
                            let mut out = vec![0.; (end - start) * output_width];
                            matmul::linear_q8_weights(
                                &a,
                                &weights,
                                bias.as_deref(),
                                &mut out,
                                backend,
                            )?;
                            Ok::<_, matmul::Error>(out)
                        })
                    }
                    _ => return Err(Error::Weights),
                }
                .map_err(|e| match e {
                    crate::executor::RunError::Job(e) => Error::from(e),
                    crate::executor::RunError::Worker => Error::State,
                })?;
                return Ok(values.into_iter().flatten().collect());
            }
        }
        let mut output = vec![0.0; output_len];
        match &tensor.data {
            TensorData::F32(weights) => dense_f32(
                input,
                rows,
                weights,
                output_width,
                input_width,
                bias,
                &mut output,
                self.options.backend,
                fast,
            )?,
            TensorData::RowQ8(weights) => {
                let owned;
                let activations = if let Some(q) = quantized {
                    q
                } else {
                    owned = matmul::quantize_rows(input, rows, input_width)?;
                    &owned
                };
                matmul::linear_q8_weights(
                    activations,
                    weights,
                    bias,
                    &mut output,
                    self.options.backend,
                )?;
            }
            _ => return Err(Error::Weights),
        }
        Ok(output)
    }

    #[cfg(feature = "affine-bench")]
    fn affine_dense(
        &self,
        a: Arc<matmul::affine::AffineActivations>,
        weight: Arc<matmul::affine::AffineWeights>,
        rows: usize,
        bias: Option<&[f32]>,
        output_len: usize,
    ) -> Result<Vec<f32>, Error> {
        use matmul::affine::TILE_M;

        let backend = self.options.backend;
        if rows >= 2 * TILE_M {
            if let Some(executor) = &self.executor {
                let tiles = rows.div_ceil(TILE_M);
                let bias: Option<Arc<[f32]>> = bias.map(Into::into);
                let chunks = executor
                    .run(move |index, count| {
                        if tiles * index / count == tiles * (index + 1) / count {
                            return Ok(Vec::new());
                        }
                        let start = (tiles * index / count) * TILE_M;
                        let end = ((tiles * (index + 1) / count) * TILE_M).min(rows);
                        let mut out = vec![0.0; (end - start) * weight.rows()];
                        matmul::affine::linear_affine_widened(
                            &a,
                            &weight,
                            start..end,
                            bias.as_deref(),
                            &mut out,
                            backend,
                        )?;
                        Ok::<_, matmul::Error>(out)
                    })
                    .map_err(|e| match e {
                        crate::executor::RunError::Job(e) => Error::from(e),
                        crate::executor::RunError::Worker => Error::State,
                    })?;
                return Ok(chunks.into_iter().flatten().collect());
            }
        }
        let mut output = vec![0.0; output_len];
        matmul::affine::linear_affine_widened(&a, &weight, 0..rows, bias, &mut output, backend)?;
        Ok(output)
    }

    fn norm(&self, name: &str, input: &[f32]) -> Result<Vec<f32>, Error> {
        let weight = self.f32(&format!("{name}.weight"))?;
        let bias = self.f32(&format!("{name}.bias"))?;
        #[cfg(feature = "affine-bench")]
        if self.fast_math() {
            let fast = ops::fast::FastOps::new().ok_or(Error::UnsupportedBackend)?;
            return Ok(fast.layer_norm(input, WIDTH, weight, bias, 1e-5)?);
        }
        Ok(ops::layer_norm(input, WIDTH, weight, bias, 1e-5)?)
    }

    fn conv_glu(&self, input: &[f32]) -> Result<Vec<f32>, Error> {
        #[cfg(feature = "affine-bench")]
        if self.fast_math() {
            let fast = ops::fast::FastOps::new().ok_or(Error::UnsupportedBackend)?;
            return Ok(fast.glu(input, WIDTH * 2)?);
        }
        Ok(ops::glu(input, WIDTH * 2)?)
    }

    fn activate_silu(&self, input: &mut [f32]) -> Result<(), Error> {
        #[cfg(feature = "affine-bench")]
        if self.fast_math() {
            let fast = ops::fast::FastOps::new().ok_or(Error::UnsupportedBackend)?;
            fast.silu_in_place(input);
            return Ok(());
        }
        for value in input {
            *value = ops::silu(*value);
        }
        Ok(())
    }

    pub fn frontend(&self, samples: &[f32]) -> Result<crate::frontend::Features, Error> {
        if !crate::math::environment_supported() {
            return Err(Error::Numerical);
        }
        if samples.len() > self.options.max_samples {
            return Err(Error::Limit);
        }
        let mut frontend = Frontend::new(
            FrontendConfig::parakeet(self.options.frontend),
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
            || frames > self.options.max_samples / 160 + 1
        {
            return Err(Error::Shape);
        }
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
            #[cfg(feature = "affine-bench")]
            let team = self.in_layer_team() && strided;
            #[cfg(not(feature = "affine-bench"))]
            let team = false;
            x = if team {
                #[cfg(feature = "affine-bench")]
                {
                    layer_team::strided_conv2d(&x, shape, weights, bias, config, depthwise)?
                }
                #[cfg(not(feature = "affine-bench"))]
                unreachable!()
            } else if depthwise {
                ops::depthwise_conv2d(&x, shape, weights, Some(bias), config)?
            } else {
                #[cfg(feature = "affine-bench")]
                if self.fast_math() && !strided {
                    let name = format!("encoder.pre_encode.conv.{index}.weight");
                    let tensor = self.weights.tensor(&name).map_err(|_| Error::Weights)?;
                    let TensorData::F32(weights) = &tensor.data else {
                        return Err(Error::Weights);
                    };
                    let rows = shape
                        .time
                        .checked_mul(shape.frequency)
                        .ok_or(Error::Shape)?;
                    let result = if let Some(pool) = &self.layer_pool {
                        pool.install(|| self.team_subsample(&x, shape, weights, bias))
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
                            self.options.backend,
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
                }
                #[cfg(not(feature = "affine-bench"))]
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
        Ok(Encoded {
            data: self.linear("encoder.pre_encode.out", &flattened, shape.time, true)?,
            frames: shape.time,
            valid_frames: valid.div_ceil(8),
        })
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
        #[cfg(feature = "affine-bench")]
        if let Some(pool) = self
            .layer_pool
            .as_ref()
            .filter(|p| !p.owns_current_thread())
        {
            return pool.install(|| self.encode(features, frames, valid, cancelled));
        }
        #[cfg(feature = "affine-bench")]
        let _scratch = self.in_layer_team().then(layer_team::ScratchScope::new);
        let mut encoded = self.subsample(features, frames, valid)?;
        #[cfg(feature = "affine-bench")]
        let positions = if self.in_layer_team() {
            layer_team::position_encoding(encoded.frames)?
        } else {
            position_encoding(encoded.frames)?
        };
        #[cfg(not(feature = "affine-bench"))]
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
        if layer >= 24
            || input.frames == 0
            || input.valid_frames == 0
            || input.valid_frames > input.frames
            || input.data.len() != input.frames.checked_mul(WIDTH).ok_or(Error::Shape)?
            || positions.len() != (2 * input.frames - 1) * WIDTH
        {
            return Err(Error::Shape);
        }
        #[cfg(feature = "affine-bench")]
        if let Some(pool) = &self.layer_pool {
            return pool.install(|| layer_team::layer(self, layer, input, positions, cancelled));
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
        #[cfg(feature = "affine-bench")]
        let affine = self.affine_fixture.is_some();
        #[cfg(not(feature = "affine-bench"))]
        let affine = false;
        let quantized = if !affine
            && self.options.precision == Precision::RowQ8WeightsAndActivationsExperimental
        {
            Some(matmul::quantize_rows(x, frames, WIDTH)?)
        } else {
            None
        };
        let project = |part| {
            self.linear_with_q8(
                &format!("{name}.{part}"),
                x,
                frames,
                false,
                quantized.as_ref(),
            )
        };
        let ordinary = || {
            Ok::<_, Error>((
                project("linear_q")?,
                project("linear_k")?,
                project("linear_v")?,
            ))
        };
        #[cfg(not(feature = "affine-bench"))]
        let (q, k, v) = ordinary()?;
        #[cfg(feature = "affine-bench")]
        let (q, k, v) = if let Some(fixture) = self
            .affine_fixture
            .as_ref()
            .filter(|_| !self.layer17_policy || prefix != "encoder.layers.17")
        {
            let activations = Arc::new(matmul::affine::AffineActivations::quantize_range(
                x,
                frames,
                WIDTH,
                false,
                self.options.backend,
                fixture.activation_max(prefix),
                fixture.k4(prefix),
            )?);
            let project_affine = |part| {
                let weight = fixture
                    .weight(&format!("{name}.{part}"))
                    .ok_or(Error::Weights)?;
                if weight.rows() != WIDTH || weight.cols() != WIDTH {
                    return Err(Error::Weights);
                }
                self.affine_dense(activations.clone(), weight, frames, None, x.len())
            };
            (
                project_affine("linear_q")?,
                project_affine("linear_k")?,
                project_affine("linear_v")?,
            )
        } else {
            ordinary()?
        };
        let p = self.linear(
            &format!("{name}.linear_pos"),
            positions,
            frames * 2 - 1,
            false,
        )?;
        let u = self.f32(&format!("{name}.pos_bias_u"))?;
        let b = self.f32(&format!("{name}.pos_bias_v"))?;
        let mut context = vec![0.0; frames * WIDTH];
        #[cfg(feature = "affine-bench")]
        if self.fast_math() {
            use fast_attention::{FastAttention, QUERY_TILE};
            let fast = ops::fast::FastOps::new().ok_or(Error::UnsupportedBackend)?;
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
            return self.linear(&format!("{name}.linear_out"), &context, frames, false);
        }
        let mut scores = vec![-10000.0; frames];
        let mut probabilities = vec![0.0; frames];
        let mut kt = vec![0.0; k.len()];
        let mut pt = vec![0.0; p.len()];
        for d in 0..WIDTH {
            for s in 0..frames {
                kt[d * frames + s] = k[s * WIDTH + d];
            }
            for s in 0..frames * 2 - 1 {
                pt[d * (frames * 2 - 1) + s] = p[s * WIDTH + d];
            }
        }
        let mut ac = vec![0.0; valid];
        let mut bd = vec![0.0; valid];
        for t in 0..valid {
            if cancelled() {
                return Err(Error::Cancelled);
            }
            for head in 0..8 {
                let start = head * 128;
                ac.fill(0.0);
                bd.fill(0.0);
                for d in start..start + 128 {
                    let qa = q[t * WIDTH + d] + u[d];
                    let qb = q[t * WIDTH + d] + b[d];
                    let ks = &kt[d * frames..d * frames + valid];
                    let ps = &pt[d * (frames * 2 - 1) + frames - 1 - t
                        ..d * (frames * 2 - 1) + frames - 1 - t + valid];
                    for s in 0..valid {
                        ac[s] += qa * ks[s];
                        bd[s] += qb * ps[s];
                    }
                }
                for s in 0..valid {
                    scores[s] = (ac[s] + bd[s]) / (128.0_f32).sqrt();
                }
                ops::softmax_into(&scores, frames, &mut probabilities)?;
                let dst = &mut context[t * WIDTH + start..t * WIDTH + start + 128];
                for s in 0..valid {
                    let src = &v[s * WIDTH + start..s * WIDTH + start + 128];
                    for d in 0..128 {
                        dst[d] += probabilities[s] * src[d];
                    }
                }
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
        #[cfg(feature = "affine-bench")]
        if self.in_layer_team() {
            let prefix = "decoder.prediction.dec_rnn.lstm";
            let mut gates = vec![0.0; 4 * HIDDEN];
            let mut recurrent = [vec![0.0; 4 * HIDDEN], vec![0.0; 4 * HIDDEN]];
            let [r0, r1] = &mut recurrent;
            let (input, (first, second)) = rayon::join(
                || {
                    self.lstm_linear(
                        &format!("{prefix}.weight_ih_l0"),
                        &format!("{prefix}.bias_ih_l0"),
                        &x,
                        &mut gates,
                    )
                },
                || {
                    rayon::join(
                        || {
                            self.lstm_linear(
                                &format!("{prefix}.weight_hh_l0"),
                                &format!("{prefix}.bias_hh_l0"),
                                &state.hidden[0],
                                r0,
                            )
                        },
                        || {
                            self.lstm_linear(
                                &format!("{prefix}.weight_hh_l1"),
                                &format!("{prefix}.bias_hh_l1"),
                                &state.hidden[1],
                                r1,
                            )
                        },
                    )
                },
            );
            input?;
            first?;
            second?;
            for (layer, recurrent) in recurrent.iter().enumerate() {
                if layer == 1 {
                    self.lstm_linear(
                        &format!("{prefix}.weight_ih_l1"),
                        &format!("{prefix}.bias_ih_l1"),
                        &x,
                        &mut gates,
                    )?;
                }
                let [cell, hidden] = [&mut next.cell[layer], &mut next.hidden[layer]];
                layer_team::lstm_cells(&gates, recurrent, &state.cell[layer], cell, hidden);
                x.clone_from(&next.hidden[layer]);
            }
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
            #[cfg(feature = "affine-bench")]
            TensorData::F32(w) if self.in_layer_team() => layer_team::matvec_f32_reference(
                input,
                w,
                4 * HIDDEN,
                HIDDEN,
                bias,
                output,
                self.options.backend,
            )?,
            TensorData::F32(w) => matmul::linear_f32_weights(
                input,
                1,
                w,
                4 * HIDDEN,
                HIDDEN,
                bias,
                output,
                self.options.backend,
            )?,
            TensorData::RowQ8(w) => matmul::linear_q8_weights(
                &matmul::quantize_rows(input, 1, HIDDEN)?,
                w,
                bias,
                output,
                self.options.backend,
            )?,
            _ => return Err(Error::Weights),
        }
        Ok(())
    }

    pub fn joint(&self, encoder: &[f32], predictor: &[f32]) -> Result<Vec<f32>, Error> {
        let encoder = self.linear("joint.enc", encoder, 1, true)?;
        let predictor = self.linear("joint.pred", predictor, 1, true)?;
        self.joint_projected(&encoder, &predictor)
    }

    fn joint_projected(&self, encoder: &[f32], predictor: &[f32]) -> Result<Vec<f32>, Error> {
        let input: Vec<f32> = encoder
            .iter()
            .zip(predictor)
            .map(|(a, b)| (a + b).max(0.0))
            .collect();
        #[cfg(feature = "affine-bench")]
        if self.in_layer_team() && !self.affine_applies("joint.joint_net.2") {
            let tensor = self
                .weights
                .tensor("joint.joint_net.2.weight")
                .map_err(|_| Error::Weights)?;
            let bias = self.f32("joint.joint_net.2.bias")?;
            if let (TensorData::RowQ8(weights), &[n, k]) = (&tensor.data, tensor.shape.as_slice()) {
                if k != input.len() {
                    return Err(Error::Shape);
                }
                let mut output = vec![0.0; n];
                layer_team::matvec_q8(
                    &matmul::quantize_rows(&input, 1, input.len())?,
                    weights,
                    bias,
                    &mut output,
                    self.options.backend,
                )?;
                return Ok(output);
            }
        }
        self.linear("joint.joint_net.2", &input, 1, true)
    }

    pub fn decode(
        &self,
        encoded: &Encoded,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<DecodeResult, Error> {
        #[cfg(feature = "affine-bench")]
        if let Some(pool) = self
            .layer_pool
            .as_ref()
            .filter(|p| !p.owns_current_thread())
        {
            return pool.install(|| self.decode(encoded, cancelled));
        }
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
        let mut prediction = self.linear("joint.pred", &prediction, 1, true)?;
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
            let (token, runner, margin) = winning_margin(&logits[..=BLANK])?;
            let (duration, duration_runner, duration_margin) =
                winning_margin(&logits[BLANK + 1..])?;
            let frame = walk.frame;
            let (advanced, forced) = walk.advance(token, duration)?;
            result.steps.push(StepMargin {
                frame,
                token,
                token_runner_up: runner,
                token_margin: margin,
                duration,
                duration_runner_up: duration_runner,
                duration_margin,
                advanced_frames: advanced,
                forced_symbol_limit: forced,
            });
            if token != BLANK {
                result.tokens.push(token as u32);
                result.timestamps.push(frame);
                result.durations.push(duration);
                let (next_prediction, next_state) = self.predict(token, &state)?;
                state = next_state;
                prediction = self.linear("joint.pred", &next_prediction, 1, true)?;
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

#[derive(Default, Debug)]
pub struct GreedyWalk {
    pub frame: usize,
    last_label_frame: Option<usize>,
    same_frame_labels: usize,
}
impl GreedyWalk {
    pub fn advance(&mut self, token: usize, duration: usize) -> Result<(usize, bool), Error> {
        if token > BLANK || duration > 4 {
            return Err(Error::Shape);
        }
        let old = self.frame;
        let mut advance = duration;
        if token == BLANK {
            advance = advance.max(1);
        } else if self.last_label_frame == Some(old) {
            self.same_frame_labels += 1;
        } else {
            self.same_frame_labels = 1;
            self.last_label_frame = Some(old);
        }
        let forced = token != BLANK && advance == 0 && self.same_frame_labels >= MAX_SYMBOLS;
        if forced {
            advance = 1;
        }
        self.frame = self.frame.checked_add(advance).ok_or(Error::Limit)?;
        Ok((advance, forced))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionStatus {
    Feeding,
    Complete,
    Cancelled,
    Failed,
}

pub struct Session {
    model: Arc<Model>,
    samples: Vec<f32>,
    status: SessionStatus,
    result: Option<DecodeResult>,
}
impl Session {
    pub fn new(model: Arc<Model>) -> Self {
        Self {
            model,
            samples: Vec::new(),
            status: SessionStatus::Feeding,
            result: None,
        }
    }
    pub fn status(&self) -> SessionStatus {
        self.status
    }
    pub fn feed(&mut self, samples: &[f32]) -> Result<(), Error> {
        if self.status != SessionStatus::Feeding {
            return Err(Error::State);
        }
        if samples.iter().any(|x| !x.is_finite()) {
            return Err(Error::Numerical);
        }
        if self
            .samples
            .len()
            .checked_add(samples.len())
            .ok_or(Error::Limit)?
            > self.model.options.max_samples
        {
            return Err(Error::Limit);
        }
        self.samples
            .try_reserve(samples.len())
            .map_err(|_| Error::Limit)?;
        self.samples.extend_from_slice(samples);
        Ok(())
    }
    pub fn finish(
        &mut self,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<&DecodeResult, Error> {
        if self.status != SessionStatus::Feeding {
            return Err(Error::State);
        }
        let run = (|| {
            if cancelled() {
                return Err(Error::Cancelled);
            }
            let mel = self.model.frontend(&self.samples)?;
            let encoded =
                self.model
                    .encode(&mel.data, mel.padded_frames, mel.valid_frames, cancelled)?;
            self.model.decode(&encoded, cancelled)
        })();
        self.samples.fill(0.0);
        self.samples.clear();
        match run {
            Ok(result) => {
                self.result = Some(result);
                self.status = SessionStatus::Complete;
            }
            Err(error) => {
                self.status = if error == Error::Cancelled {
                    SessionStatus::Cancelled
                } else {
                    SessionStatus::Failed
                };
                return Err(error);
            }
        }
        self.result.as_ref().ok_or(Error::State)
    }
    pub fn result(&self) -> Result<&DecodeResult, Error> {
        self.result.as_ref().ok_or(Error::State)
    }
    pub fn cancel(&mut self) {
        self.samples.fill(0.0);
        self.samples.clear();
        self.result = None;
        self.status = SessionStatus::Cancelled;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tdt_blank_zero_skips_and_symbol_limit_counts_only_current_frame() {
        let mut walk = GreedyWalk::default();
        assert_eq!(walk.advance(BLANK, 0), Ok((1, false)));
        for _ in 0..9 {
            assert_eq!(walk.advance(7, 0), Ok((0, false)));
        }
        assert_eq!(walk.advance(7, 0), Ok((1, true)));
        for _ in 0..9 {
            assert_eq!(walk.advance(7, 0), Ok((0, false)));
        }
        assert_eq!(walk.advance(7, 4), Ok((4, false)));
        assert_eq!(walk.frame, 6);
        assert_eq!(walk.advance(7, 0), Ok((0, false)));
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
}
