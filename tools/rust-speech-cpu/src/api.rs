#[cfg(feature = "arm-bench")]
use crate::RowQ8Model;
use crate::{
    kernels::matmul::affine::K4Dot, parakeet, text::Tokenizer, BiasOptions, BiasStats, Vocabulary,
    WordSpan, WorkerPoolInfo,
};
use std::time::Instant;

const MAX_SAMPLES: u32 = 16_000 * 60;
pub const ENCODER_FRAME_SECONDS: f32 = 0.08;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Avx2,
    AvxVnni,
    Avx512VnniVl,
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

impl From<K4Dot> for Backend {
    fn from(tier: K4Dot) -> Self {
        match tier {
            K4Dot::Avx2 => Self::Avx2,
            K4Dot::AvxVnni => Self::AvxVnni,
            K4Dot::Avx512VnniVl => Self::Avx512VnniVl,
        }
    }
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

/// Where FAST dense f32 GEMMs run. `Auto` takes SME2 when the host reports it.
#[cfg(feature = "arm-bench")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum F32Tier {
    Auto,
    Neon,
    Sme2,
}

/// Where FAST int8 GEMMs run. Exact integer dot products, so every tier gives the same bits.
/// `Auto` stays on NEON until SME2 int8 is measured ahead on hardware.
#[cfg(feature = "arm-bench")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Int8Tier {
    Auto,
    Neon,
    Sme2,
}

#[cfg(feature = "arm-bench")]
#[derive(Clone, Copy, Debug)]
pub struct RowQ8Options {
    pub max_samples: u32,
    pub max_workers: u32,
    pub math: Math,
    pub backend: Backend,
    pub f32_tier: F32Tier,
    pub int8_tier: Int8Tier,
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
    #[cfg(feature = "arm-bench")]
    rowq8_model: Option<RowQ8Model>,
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
            #[cfg(feature = "arm-bench")]
            rowq8_model: None,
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
        let f32_tier = resolve_f32_tier(options.math, options.f32_tier)?;
        let int8_sme = resolve_int8_sme(options.math, options.int8_tier)?;
        let (graph, rowq8_model) = parakeet::Model::load_rowq8(
            bytes,
            options.max_samples as usize,
            options.max_workers,
            kernel,
            f32_tier,
            int8_sme,
            options.neutral_placement,
        )?;
        let tokenizer = Tokenizer::load(graph.metadata("tokenizer.model").ok_or(Error::Model)?)
            .map_err(|_| Error::Tokenizer)?;
        Ok(Self {
            graph,
            tokenizer,
            backend,
            rowq8_model: Some(rowq8_model),
        })
    }

    #[cfg(feature = "arm-bench")]
    pub fn rowq8_model(&self) -> Option<RowQ8Model> {
        self.rowq8_model
    }

    #[cfg(feature = "arm-bench")]
    pub fn int8_tier(&self) -> Int8Tier {
        if self.graph.int8_sme() {
            Int8Tier::Sme2
        } else {
            Int8Tier::Neon
        }
    }

    #[cfg(feature = "arm-bench")]
    pub fn f32_tier(&self) -> F32Tier {
        match self.graph.f32_tier() {
            crate::kernels::matmul::F32Tier::Neon => F32Tier::Neon,
            crate::kernels::matmul::F32Tier::Sme2 => F32Tier::Sme2,
        }
    }

    pub fn backend(&self) -> Backend {
        #[cfg(feature = "arm-bench")]
        if self.rowq8_model.is_some() {
            return self.backend;
        }
        K4Dot::active().into()
    }

    pub fn worker_pool_info(&self) -> WorkerPoolInfo {
        self.graph.worker_pool_info()
    }

    #[cfg(feature = "arm-bench")]
    pub fn worker_qos_applied(&self) -> bool {
        self.graph.worker_qos_applied()
    }

    /// Compiles a word list into this model's token trie. Words that cannot be
    /// spelled with the model's pieces are counted in `Vocabulary::skipped`.
    pub fn vocabulary<S: AsRef<str>>(&self, words: &[S]) -> Vocabulary {
        Vocabulary::compile(&self.tokenizer, words)
    }

    pub fn transcribe_compact(
        &self,
        samples: &[f32],
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<CompactOutput, Error> {
        self.transcribe(samples, None, cancelled)
            .map(|(output, _)| output)
    }

    /// Like [`Self::transcribe_compact`], with shallow-fusion biasing toward
    /// `vocabulary`. With an empty vocabulary the result equals the plain one.
    pub fn transcribe_compact_biased(
        &self,
        samples: &[f32],
        vocabulary: &Vocabulary,
        options: BiasOptions,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<(CompactOutput, BiasStats), Error> {
        if !options.valid() {
            return Err(Error::Argument);
        }
        self.transcribe(samples, Some((vocabulary, options)), cancelled)
    }

    /// Biased decode of an encoder output produced elsewhere (a Core ML
    /// encoder): `data` is `frames` x 1024, row-major, after subsampling, with
    /// `valid_frames` in `1..=frames`. With an empty vocabulary the output is
    /// the plain greedy decode's.
    pub fn decode_encoder_output_biased(
        &self,
        data: Vec<f32>,
        frames: usize,
        valid_frames: usize,
        vocabulary: &Vocabulary,
        options: BiasOptions,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<(CompactOutput, BiasStats), Error> {
        if !options.valid()
            || !(1..=frames).contains(&valid_frames)
            || frames.checked_mul(parakeet::WIDTH) != Some(data.len())
        {
            return Err(Error::Argument);
        }
        check_cancelled(cancelled)?;
        let encoded = parakeet::Encoded {
            data,
            frames,
            valid_frames,
        };
        self.graph
            .run(|| self.decode_stage(&encoded, [0, 0], Some((vocabulary, options)), cancelled))
    }

    fn transcribe(
        &self,
        samples: &[f32],
        bias: Option<(&Vocabulary, BiasOptions)>,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<(CompactOutput, BiasStats), Error> {
        check_cancelled(cancelled)?;
        self.graph.run(|| {
            let (encoded, ns) = self.encode_stage(samples, cancelled)?;
            self.decode_stage(&encoded, ns, bias, cancelled)
        })
    }

    fn encode_stage(
        &self,
        samples: &[f32],
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<(parakeet::Encoded, [u64; 2]), Error> {
        check_cancelled(cancelled)?;
        let (mel, frontend_ns) = timed(|| self.graph.frontend(samples))?;
        let (encoded, encoder_ns) = timed(|| {
            self.graph
                .encode(&mel.data, mel.padded_frames, mel.valid_frames, cancelled)
        })?;
        Ok((encoded, [frontend_ns, encoder_ns]))
    }

    fn decode_stage(
        &self,
        encoded: &parakeet::Encoded,
        [frontend_ns, encoder_ns]: [u64; 2],
        bias: Option<(&Vocabulary, BiasOptions)>,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<(CompactOutput, BiasStats), Error> {
        let ((decoded, stats), decoder_ns) = timed(|| match bias {
            None => self
                .graph
                .decode(encoded, cancelled)
                .map(|decoded| (decoded, BiasStats::default())),
            Some((vocabulary, options)) => self
                .graph
                .decode_biased(encoded, vocabulary, options, cancelled),
        })?;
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
        Ok((
            CompactOutput {
                text,
                tokens: decoded.tokens,
                timestamps: token_spans.into_iter().map(|(start, _)| start).collect(),
                words,
                steps: decoded.steps.into_iter().map(Step::from).collect(),
                stage_ns: [frontend_ns, encoder_ns, decoder_ns],
            },
            stats,
        ))
    }
}

/// Encoder output kept for repeated decodes in benchmarks and corpus tests.
#[cfg(feature = "test-fixtures")]
pub struct EncodedFixture {
    encoded: parakeet::Encoded,
    stage_ns: [u64; 2],
}

#[cfg(feature = "test-fixtures")]
impl Model {
    pub fn encode_fixture(&self, samples: &[f32]) -> Result<EncodedFixture, Error> {
        let (encoded, stage_ns) = self.graph.run(|| self.encode_stage(samples, &|| false))?;
        Ok(EncodedFixture { encoded, stage_ns })
    }

    /// The encoder output as `decode_encoder_output_biased` takes it.
    pub fn encoder_output_fixture(fixture: &EncodedFixture) -> (Vec<f32>, usize, usize) {
        let e = &fixture.encoded;
        (e.data.clone(), e.frames, e.valid_frames)
    }

    /// The SentencePiece model inside the pack, for tokenizer checks.
    pub fn tokenizer_model_fixture(&self) -> &[u8] {
        self.graph.metadata("tokenizer.model").unwrap_or_default()
    }

    /// Token ids the bias trie would use for one phrase.
    pub fn encode_fixture_phrase(&self, phrase: &str) -> Option<Vec<u32>> {
        self.tokenizer.encode(phrase)
    }

    /// Decodes exactly as \`transcribe_compact\` (bias \`None\`) or
    /// \`transcribe_compact_biased\` would after the same encoder pass.
    pub fn decode_fixture(
        &self,
        fixture: &EncodedFixture,
        bias: Option<(&Vocabulary, BiasOptions)>,
    ) -> Result<(CompactOutput, BiasStats), Error> {
        if bias.is_some_and(|(_, options)| !options.valid()) {
            return Err(Error::Argument);
        }
        self.graph
            .run(|| self.decode_stage(&fixture.encoded, fixture.stage_ns, bias, &|| false))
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

#[cfg(feature = "arm-bench")]
fn resolve_f32_tier(math: Math, tier: F32Tier) -> Result<crate::kernels::matmul::F32Tier, Error> {
    use crate::kernels::matmul::F32Tier as Kernel;
    let sme2 = Kernel::sme2_supported();
    match (math, tier) {
        (Math::Reference, F32Tier::Auto | F32Tier::Neon) => Ok(Kernel::Neon),
        (Math::Fast, F32Tier::Neon) => Ok(Kernel::Neon),
        (Math::Fast, F32Tier::Auto) => Ok(if sme2 { Kernel::Sme2 } else { Kernel::Neon }),
        (Math::Fast, F32Tier::Sme2) if sme2 => Ok(Kernel::Sme2),
        _ => Err(Error::Backend),
    }
}

#[cfg(feature = "arm-bench")]
fn resolve_int8_sme(math: Math, tier: Int8Tier) -> Result<bool, Error> {
    let sme2 = crate::kernels::matmul::F32Tier::sme2_supported();
    match (math, tier) {
        (_, Int8Tier::Auto | Int8Tier::Neon) => Ok(false),
        (Math::Fast, Int8Tier::Sme2) if sme2 => Ok(true),
        _ => Err(Error::Backend),
    }
}

#[cfg(all(test, feature = "arm-bench"))]
mod f32_tier_tests {
    use super::{resolve_f32_tier, resolve_int8_sme, Error, F32Tier, Int8Tier, Math};
    use crate::kernels::matmul::F32Tier as Kernel;

    #[test]
    fn no_sme_host_resolves_without_sigill() {
        if Kernel::sme2_supported() {
            return;
        }
        assert_eq!(
            resolve_f32_tier(Math::Fast, F32Tier::Auto),
            Ok(Kernel::Neon)
        );
        assert_eq!(
            resolve_f32_tier(Math::Fast, F32Tier::Neon),
            Ok(Kernel::Neon)
        );
        assert_eq!(
            resolve_f32_tier(Math::Fast, F32Tier::Sme2),
            Err(Error::Backend)
        );
    }

    #[test]
    fn forced_f32_tiers_resolve_on_sme_hosts() {
        if !Kernel::sme2_supported() {
            return;
        }
        assert_eq!(
            resolve_f32_tier(Math::Fast, F32Tier::Auto),
            Ok(Kernel::Sme2)
        );
        assert_eq!(
            resolve_f32_tier(Math::Fast, F32Tier::Sme2),
            Ok(Kernel::Sme2)
        );
        assert_eq!(
            resolve_f32_tier(Math::Fast, F32Tier::Neon),
            Ok(Kernel::Neon)
        );
    }

    #[test]
    fn int8_tiers_take_sme2_only_when_forced_on_an_sme2_host() {
        let sme2 = Kernel::sme2_supported();
        assert_eq!(resolve_int8_sme(Math::Fast, Int8Tier::Auto), Ok(false));
        assert_eq!(resolve_int8_sme(Math::Fast, Int8Tier::Neon), Ok(false));
        assert_eq!(
            resolve_int8_sme(Math::Fast, Int8Tier::Sme2),
            if sme2 { Ok(true) } else { Err(Error::Backend) }
        );
        assert_eq!(
            resolve_int8_sme(Math::Reference, Int8Tier::Sme2),
            Err(Error::Backend)
        );
    }

    #[test]
    fn reference_math_never_takes_sme2() {
        assert_eq!(
            resolve_f32_tier(Math::Reference, F32Tier::Auto),
            Ok(Kernel::Neon)
        );
        assert_eq!(
            resolve_f32_tier(Math::Reference, F32Tier::Sme2),
            Err(Error::Backend)
        );
    }
}

#[cfg(feature = "test-fixtures")]
pub fn force_backend(backend: Backend) -> Result<(), Error> {
    match backend {
        Backend::Avx2 => K4Dot::Avx2,
        Backend::AvxVnni => K4Dot::AvxVnni,
        Backend::Avx512VnniVl => K4Dot::Avx512VnniVl,
        #[cfg(feature = "arm-bench")]
        _ => return Err(Error::Backend),
    }
    .force()
    .map_err(|_| Error::Backend)
}

#[cfg(all(test, feature = "test-fixtures", target_arch = "x86_64"))]
mod backend_fixture_tests {
    use super::*;

    #[test]
    fn force_backend_maps_unsupported_tiers_to_backend_error() {
        let avx2 = std::is_x86_feature_detected!("avx2");
        let vnni = avx2 && std::is_x86_feature_detected!("avxvnni");
        let evex = avx2
            && std::is_x86_feature_detected!("avx512f")
            && std::is_x86_feature_detected!("avx512vl")
            && std::is_x86_feature_detected!("avx512vnni");
        for (tier, supported) in [(Backend::AvxVnni, vnni), (Backend::Avx512VnniVl, evex)] {
            if !supported {
                assert_eq!(force_backend(tier), Err(Error::Backend));
            }
        }
        if !avx2 {
            assert_eq!(force_backend(Backend::Avx2), Err(Error::Backend));
            return;
        }
        let best = K4Dot::active();
        assert_eq!(force_backend(best.into()), Ok(()));
        assert_eq!(K4Dot::active(), best);
    }
}
