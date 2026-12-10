use crate::{parakeet, text::Tokenizer, WordSpan, WorkerPoolInfo};
use std::time::Instant;

const MAX_SAMPLES: u32 = 16_000 * 60;
pub const ENCODER_FRAME_SECONDS: f32 = 0.08;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Avx2,
    #[cfg(feature = "arm-bench")]
    Auto,
    #[cfg(feature = "arm-bench")]
    Scalar,
    #[cfg(feature = "arm-bench")]
    Neon,
    #[cfg(feature = "arm-bench")]
    NeonDotprod,
    #[cfg(feature = "arm-bench")]
    NeonI8mm,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Argument,
    Backend,
    Cancelled,
    FloatingPoint,
    Frontend,
    Limit,
    Model,
    Numerical,
    Tokenizer,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Argument => "invalid local speech runtime options",
            Self::Backend => "unsupported local speech runtime backend",
            Self::Cancelled => "local speech transcription cancelled",
            Self::FloatingPoint => "unsupported floating-point mode",
            Self::Frontend => "invalid local speech audio features",
            Self::Limit => "local speech runtime limit exceeded",
            Self::Model => "invalid local speech model",
            Self::Numerical => "invalid local speech inference result",
            Self::Tokenizer => "invalid local speech tokenizer data",
        })
    }
}

impl std::error::Error for Error {}

impl From<parakeet::Error> for Error {
    fn from(error: parakeet::Error) -> Self {
        match error {
            parakeet::Error::Weights => Self::Model,
            parakeet::Error::Shape | parakeet::Error::Numerical => Self::Numerical,
            parakeet::Error::Frontend => Self::Frontend,
            parakeet::Error::Cancelled => Self::Cancelled,
            parakeet::Error::Limit => Self::Limit,
            parakeet::Error::UnsupportedBackend => Self::Backend,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct CompactW7Options {
    pub max_samples: u32,
    pub max_workers: u32,
}

#[cfg(feature = "arm-bench")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Math {
    Reference,
    Fast,
}

#[cfg(feature = "arm-bench")]
#[derive(Clone, Copy, Debug)]
pub struct RowQ8Options {
    pub max_samples: u32,
    pub max_workers: u32,
    pub math: Math,
    pub backend: Backend,
    pub neutral_placement: bool,
}

impl Default for CompactW7Options {
    fn default() -> Self {
        Self {
            max_samples: MAX_SAMPLES,
            max_workers: parakeet::MAX_WORKERS,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Step {
    pub frame: u32,
    pub token: u32,
    pub token_runner_up: u32,
    pub token_margin: f32,
    pub duration: u32,
    pub duration_runner_up: u32,
    pub duration_margin: f32,
    pub advanced_frames: u32,
    pub forced_symbol_limit: u32,
}

impl From<parakeet::StepMargin> for Step {
    fn from(step: parakeet::StepMargin) -> Self {
        Self {
            frame: step.frame as u32,
            token: step.token as u32,
            token_runner_up: step.token_runner_up as u32,
            token_margin: step.token_margin,
            duration: step.duration as u32,
            duration_runner_up: step.duration_runner_up as u32,
            duration_margin: step.duration_margin,
            advanced_frames: step.advanced_frames as u32,
            forced_symbol_limit: step.forced_symbol_limit.into(),
        }
    }
}

#[derive(Debug)]
pub struct CompactOutput {
    pub text: String,
    pub tokens: Vec<u32>,
    pub timestamps: Vec<i64>,
    pub words: Vec<WordSpan>,
    pub steps: Vec<Step>,
    pub stage_ns: [u64; 3],
}

pub struct Model {
    graph: parakeet::Model,
    tokenizer: Tokenizer,
    #[cfg(feature = "arm-bench")]
    backend: Backend,
}

impl Model {
    pub fn require_cpu() -> Result<(), Error> {
        parakeet::Model::require_cpu().map_err(Error::from)
    }

    pub fn load_compact_w7(bytes: &[u8], options: CompactW7Options) -> Result<Self, Error> {
        Self::load_compact_w7_cancelable(bytes, options, &|| false)
    }

    pub fn load_compact_w7_cancelable(
        bytes: &[u8],
        options: CompactW7Options,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, Error> {
        check_cancelled(cancelled)?;
        if !(320..=MAX_SAMPLES).contains(&options.max_samples)
            || !(1..=parakeet::MAX_WORKERS).contains(&options.max_workers)
        {
            return Err(Error::Argument);
        }
        if !crate::math::environment_supported() {
            return Err(Error::FloatingPoint);
        }
        let graph = parakeet::Model::load_compact_w7(
            bytes,
            options.max_samples as usize,
            options.max_workers,
            cancelled,
        )?;
        let tokenizer = Tokenizer::load(graph.metadata("tokenizer.model").ok_or(Error::Model)?)
            .map_err(|_| Error::Tokenizer)?;
        check_cancelled(cancelled)?;
        Ok(Self {
            graph,
            tokenizer,
            #[cfg(feature = "arm-bench")]
            backend: Backend::Avx2,
        })
    }

    #[cfg(feature = "arm-bench")]
    pub fn load_rowq8(bytes: &[u8], options: RowQ8Options) -> Result<Self, Error> {
        use crate::kernels::matmul::Backend as Kernel;
        if !(320..=MAX_SAMPLES).contains(&options.max_samples)
            || !(1..=parakeet::MAX_WORKERS).contains(&options.max_workers)
        {
            return Err(Error::Argument);
        }
        if !crate::math::environment_supported() {
            return Err(Error::FloatingPoint);
        }
        let (backend, kernel) = match (options.math, options.backend) {
            (Math::Reference, Backend::Auto | Backend::Scalar) => (Backend::Scalar, Kernel::Scalar),
            (Math::Fast, backend) => {
                let requested = match backend {
                    Backend::Auto => Kernel::Auto,
                    Backend::Neon => Kernel::Neon,
                    Backend::NeonDotprod => Kernel::NeonDotprod,
                    Backend::NeonI8mm => Kernel::NeonI8mm,
                    _ => return Err(Error::Backend),
                };
                match requested.resolve().map_err(|_| Error::Backend)? {
                    Kernel::Neon => (Backend::Neon, Kernel::Neon),
                    Kernel::NeonDotprod => (Backend::NeonDotprod, Kernel::NeonDotprod),
                    Kernel::NeonI8mm => (Backend::NeonI8mm, Kernel::NeonI8mm),
                    _ => return Err(Error::Backend),
                }
            }
            _ => return Err(Error::Backend),
        };
        let graph = parakeet::Model::load_rowq8(
            bytes,
            options.max_samples as usize,
            options.max_workers,
            kernel,
            options.neutral_placement,
        )?;
        let tokenizer = Tokenizer::load(graph.metadata("tokenizer.model").ok_or(Error::Model)?)
            .map_err(|_| Error::Tokenizer)?;
        Ok(Self {
            graph,
            tokenizer,
            backend,
        })
    }

    pub fn backend(&self) -> Backend {
        #[cfg(feature = "arm-bench")]
        return self.backend;
        #[cfg(not(feature = "arm-bench"))]
        Backend::Avx2
    }

    pub fn worker_pool_info(&self) -> WorkerPoolInfo {
        self.graph.worker_pool_info()
    }

    #[cfg(feature = "arm-bench")]
    pub fn worker_qos_applied(&self) -> bool {
        self.graph.worker_qos_applied()
    }

    pub fn transcribe_compact(
        &self,
        samples: &[f32],
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<CompactOutput, Error> {
        check_cancelled(cancelled)?;
        self.graph.run(|| {
            check_cancelled(cancelled)?;
            let (mel, frontend_ns) = timed(|| self.graph.frontend(samples))?;
            let (encoded, encoder_ns) = timed(|| {
                self.graph
                    .encode(&mel.data, mel.padded_frames, mel.valid_frames, cancelled)
            })?;
            drop(mel);
            let (decoded, decoder_ns) = timed(|| self.graph.decode(&encoded, cancelled))?;
            check_cancelled(cancelled)?;
            let token_spans: Vec<_> = decoded
                .steps
                .iter()
                .filter(|s| s.token != parakeet::BLANK)
                .map(|s| (s.frame as i64, (s.frame + s.advanced_frames) as i64))
                .collect();
            let (text, words) = self
                .tokenizer
                .decode(&decoded.tokens, &token_spans)
                .map_err(|_| Error::Tokenizer)?;
            check_cancelled(cancelled)?;
            Ok(CompactOutput {
                text,
                tokens: decoded.tokens,
                timestamps: token_spans.into_iter().map(|(start, _)| start).collect(),
                words,
                steps: decoded.steps.into_iter().map(Step::from).collect(),
                stage_ns: [frontend_ns, encoder_ns, decoder_ns],
            })
        })
    }
}

#[cfg(feature = "arm-bench")]
pub fn parakeet_features(
    window: &[f32],
    filterbank: &[f32],
    samples: &[f32],
) -> Result<(Vec<f32>, usize), Error> {
    use crate::frontend::{Config, Frontend, ReferenceMode};
    if !crate::math::environment_supported() {
        return Err(Error::FloatingPoint);
    }
    if samples.len() > MAX_SAMPLES as usize {
        return Err(Error::Limit);
    }
    let features = Frontend::new(
        Config::parakeet(ReferenceMode::GgmlPinned),
        window,
        filterbank,
    )
    .and_then(|mut frontend| frontend.process(samples))
    .map_err(|_| Error::Frontend)?;
    if features.padded_frames != features.valid_frames {
        return Err(Error::Frontend);
    }
    Ok((features.data, features.valid_frames))
}

#[cfg(feature = "arm-bench")]
impl Model {
    pub fn frontend_tables(&self) -> Result<(&[f32], &[f32]), Error> {
        self.graph.frontend_tables().map_err(Error::from)
    }

    pub fn features(&self, samples: &[f32]) -> Result<(Vec<f32>, usize), Error> {
        let (window, filterbank) = self.frontend_tables()?;
        parakeet_features(window, filterbank, samples)
    }

    pub fn decode_encoder_output(
        &self,
        data: Vec<f32>,
        frames: usize,
        valid_frames: usize,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<CompactOutput, Error> {
        check_cancelled(cancelled)?;
        if valid_frames == 0 || valid_frames > frames {
            return Err(Error::Argument);
        }
        let encoded = parakeet::Encoded {
            data,
            frames,
            valid_frames,
        };
        self.graph.run(|| {
            let (decoded, decoder_ns) = timed(|| self.graph.decode(&encoded, cancelled))?;
            check_cancelled(cancelled)?;
            let token_spans: Vec<_> = decoded
                .steps
                .iter()
                .filter(|s| s.token != parakeet::BLANK)
                .map(|s| (s.frame as i64, (s.frame + s.advanced_frames) as i64))
                .collect();
            let (text, words) = self
                .tokenizer
                .decode(&decoded.tokens, &token_spans)
                .map_err(|_| Error::Tokenizer)?;
            Ok(CompactOutput {
                text,
                tokens: decoded.tokens,
                timestamps: token_spans.into_iter().map(|(start, _)| start).collect(),
                words,
                steps: decoded.steps.into_iter().map(Step::from).collect(),
                stage_ns: [0, 0, decoder_ns],
            })
        })
    }
}

fn check_cancelled(cancelled: &dyn Fn() -> bool) -> Result<(), Error> {
    if cancelled() {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}

fn timed<T, E>(run: impl FnOnce() -> Result<T, E>) -> Result<(T, u64), E> {
    let start = Instant::now();
    let value = run()?;
    Ok((
        value,
        start.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64,
    ))
}

#[cfg(feature = "test-fixtures")]
pub fn decode_step_logits(
    rows: impl IntoIterator<Item = (Vec<f32>, [f32; 5])>,
) -> Result<Vec<Step>, Error> {
    let mut walk = parakeet::GreedyWalk::default();
    let mut blank = None;
    rows.into_iter()
        .map(|(tokens, durations)| {
            let last = tokens.len().checked_sub(1).ok_or(Error::Argument)?;
            if *blank.get_or_insert(last) != last || last > parakeet::BLANK {
                return Err(Error::Argument);
            }
            Ok(walk.step(&tokens, &durations)?.into())
        })
        .collect()
}
