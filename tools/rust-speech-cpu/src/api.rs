use crate::weights::models::{ModelPins, MODELS};
use crate::{frontend::ReferenceMode, kernels::matmul, parakeet, text::Tokenizer};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, TryLockError};

const ABI: u32 = 1;
const MAX_SAMPLES: u32 = 16_000 * 60;
const OK: u32 = 0;

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Pending = 1,
    Buffer = 2,
    Cancelled = 3,
    Argument = 4,
    Version = 5,
    Model = 6,
    Backend = 7,
    Limit = 8,
    State = 9,
    Numerical = 10,
    Tokenizer = 11,
    Internal = 12,
    Generation = 13,
    Busy = 14,
    Frontend = 15,
    FloatingPoint = 16,
}

impl From<parakeet::Error> for Error {
    fn from(value: parakeet::Error) -> Self {
        match value {
            parakeet::Error::Weights => Self::Model,
            parakeet::Error::Shape | parakeet::Error::Numerical => Self::Numerical,
            parakeet::Error::Frontend => Self::Frontend,
            parakeet::Error::Cancelled => Self::Cancelled,
            parakeet::Error::State => Self::State,
            parakeet::Error::Limit => Self::Limit,
            parakeet::Error::UnsupportedBackend => Self::Backend,
        }
    }
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Precision {
    F32 = 1,
    RowQ8 = 2,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frontend {
    GgmlPinned = 1,
    Nemo240 = 2,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Auto = 0,
    Scalar = 1,
    Avx2 = 2,
    AvxVnni = 3,
    NeonDotprod = 4,
}

impl Backend {
    fn parse(raw: u32) -> Result<Self, Error> {
        Ok(match raw {
            0 => Self::Auto,
            1 => Self::Scalar,
            2 => Self::Avx2,
            3 => Self::AvxVnni,
            4 => Self::NeonDotprod,
            _ => return Err(Error::Backend),
        })
    }

    fn kernel(self) -> matmul::Backend {
        match self {
            Self::Auto => matmul::Backend::Auto,
            Self::Scalar => matmul::Backend::Scalar,
            Self::Avx2 => matmul::Backend::Avx2,
            Self::AvxVnni => matmul::Backend::AvxVnni,
            Self::NeonDotprod => matmul::Backend::NeonDotprod,
        }
    }

    fn resolve(self, precision: Precision) -> Result<Self, Error> {
        if self == Self::Auto {
            let candidates = if precision == Precision::F32 {
                &[Self::Avx2, Self::NeonDotprod, Self::Scalar][..]
            } else {
                &[Self::AvxVnni, Self::Avx2, Self::NeonDotprod, Self::Scalar][..]
            };
            candidates
                .iter()
                .copied()
                .find(|b| b.kernel().is_supported())
                .ok_or(Error::Backend)
        } else if !self.kernel().is_supported() {
            Err(Error::Backend)
        } else if self == Self::AvxVnni && precision == Precision::F32 {
            Ok(Self::Avx2)
        } else {
            Ok(self)
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct LoadOptions {
    pub precision: Precision,
    pub frontend: Frontend,
    pub backend: Backend,
    pub max_samples: u32,
    pub threads: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct OptionsV1 {
    size: u32,
    version: u32,
    precision: u32,
    frontend: u32,
    backend: u32,
    max_samples: u32,
}

#[repr(C)]
struct OptionsV2 {
    base: OptionsV1,
    threads: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Info {
    size: u32,
    version: u32,
    backend: u32,
    precision: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Summary {
    size: u32,
    version: u32,
    generation: u64,
    text_bytes: u32,
    token_count: u32,
    step_count: u32,
    reserved: u32,
    stage_ns: [u64; 3],
}

#[repr(C)]
#[cfg_attr(feature = "host", derive(serde::Serialize))]
#[derive(Clone, Copy, Debug, Default)]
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

#[derive(Debug)]
pub struct Output {
    pub text: String,
    pub tokens: Vec<u32>,
    pub steps: Vec<Step>,
    pub generation: u64,
    pub stage_ns: [u64; 3],
}

struct ReadyModel {
    graph: parakeet::Model,
    tokenizer: Tokenizer,
}

enum Progress {
    Feeding(Vec<f32>),
    Final(Output),
    Failed(Error),
}
struct Run {
    model: Arc<ReadyModel>,
    generation: u64,
    cancelled: AtomicBool,
    progress: Mutex<Progress>,
}
enum Handle {
    Model(Arc<ReadyModel>),
    Session(Run),
}

fn bounded<T>(len: usize) -> bool {
    len <= isize::MAX as usize / size_of::<T>()
}

unsafe fn input<'a, T>(ptr: *const T, len: usize) -> Result<&'a [T], Error> {
    if len == 0 {
        return Ok(&[]);
    }
    if ptr.is_null() || !ptr.is_aligned() || !bounded::<T>(len) {
        return Err(Error::Argument);
    }
    Ok(unsafe { std::slice::from_raw_parts(ptr, len) })
}

fn guard(f: impl FnOnce() -> Result<(), Error>) -> u32 {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(())) => OK,
        Ok(Err(e)) => e as u32,
        Err(_) => Error::Internal as u32,
    }
}

fn version<T>(size: u32, version: u32) -> Result<(), Error> {
    if size as usize == size_of::<T>() && version == ABI {
        Ok(())
    } else {
        Err(Error::Version)
    }
}

fn hex_digest(bytes: &[u8]) -> String {
    crate::weights::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn check_source(graph: &parakeet::Model, model: &ModelPins) -> Result<(), Error> {
    if graph.metadata("source.txt") == Some(model.source_txt.as_bytes()) {
        Ok(())
    } else {
        Err(Error::Model)
    }
}

unsafe fn run<'a>(handle: *const Handle, generation: u64) -> Result<&'a Run, Error> {
    match unsafe { handle.as_ref() } {
        Some(Handle::Session(s)) if s.generation == generation => Ok(s),
        Some(Handle::Session(_)) => Err(Error::Generation),
        _ => Err(Error::Argument),
    }
}

#[no_mangle]
unsafe extern "C" fn vt_speech_v1_load(
    bytes: *const u8,
    len: u64,
    options: *const OptionsV1,
    out: *mut *mut Handle,
    info: *mut Info,
) -> u32 {
    guard(|| {
        if !crate::math::environment_supported() {
            return Err(Error::FloatingPoint);
        }
        let out = unsafe { out.as_mut() }.ok_or(Error::Argument)?;
        *out = ptr::null_mut();
        let info = unsafe { info.as_mut() }.ok_or(Error::Argument)?;
        version::<Info>(info.size, info.version)?;
        let opt = unsafe { options.as_ref() }.ok_or(Error::Argument)?;
        let threads = if opt.version == 2 && opt.size as usize == size_of::<OptionsV2>() {
            unsafe { (*(options.cast::<OptionsV2>())).threads }
        } else {
            version::<OptionsV1>(opt.size, opt.version)?;
            1
        };
        if !matches!(threads, 1 | 2 | 4 | 8) {
            return Err(Error::Argument);
        }
        #[cfg(not(feature = "host"))]
        if threads != 1 {
            return Err(Error::Backend);
        }
        if !(320..=MAX_SAMPLES).contains(&opt.max_samples) {
            return Err(Error::Limit);
        }
        let (precision, graph_precision) = match opt.precision {
            1 => (Precision::F32, parakeet::Precision::F32),
            2 => (
                Precision::RowQ8,
                parakeet::Precision::RowQ8WeightsAndActivationsExperimental,
            ),
            _ => return Err(Error::Argument),
        };
        let frontend = match opt.frontend {
            1 => ReferenceMode::GgmlPinned,
            2 => ReferenceMode::Nemo240,
            _ => return Err(Error::Argument),
        };
        let backend = Backend::parse(opt.backend)?.resolve(precision)?;
        let artifact = |model: &ModelPins| match precision {
            Precision::F32 => (model.f32.bytes, model.f32.sha256),
            Precision::RowQ8 => (model.rowq8.bytes, model.rowq8.sha256),
        };
        if !MODELS.iter().any(|&m| artifact(m).0 as u64 == len) {
            return Err(Error::Model);
        }
        let bytes = unsafe { input(bytes, usize::try_from(len).map_err(|_| Error::Limit)?)? };
        let hash = hex_digest(bytes);
        let model = MODELS
            .into_iter()
            .find(|&m| artifact(m) == (bytes.len(), hash.as_str()))
            .ok_or(Error::Model)?;
        let mut graph = parakeet::Model::load(
            bytes,
            parakeet::Options {
                precision: graph_precision,
                backend: backend.kernel(),
                frontend,
                max_samples: opt.max_samples as usize,
                max_weight_bytes: bytes.len(),
            },
        )?;
        graph.set_threads(threads)?;
        check_source(&graph, model)?;
        let tokenizer = Tokenizer::load(graph.metadata("tokenizer.model").ok_or(Error::Model)?)
            .map_err(|_| Error::Tokenizer)?;
        info.backend = backend as u32;
        info.precision = precision as u32;
        *out = Box::into_raw(Box::new(Handle::Model(Arc::new(ReadyModel {
            graph,
            tokenizer,
        }))));
        Ok(())
    })
}

#[no_mangle]
unsafe extern "C" fn vt_speech_v1_session(
    model: *const Handle,
    generation: u64,
    out: *mut *mut Handle,
) -> u32 {
    guard(|| {
        let out = unsafe { out.as_mut() }.ok_or(Error::Argument)?;
        *out = ptr::null_mut();
        let Some(Handle::Model(m)) = (unsafe { model.as_ref() }) else {
            return Err(Error::Argument);
        };
        *out = Box::into_raw(Box::new(Handle::Session(Run {
            model: m.clone(),
            generation,
            cancelled: AtomicBool::new(false),
            progress: Mutex::new(Progress::Feeding(Vec::new())),
        })));
        Ok(())
    })
}

fn timed<T>(f: impl FnOnce() -> Result<T, parakeet::Error>) -> Result<(T, u64), Error> {
    #[cfg(feature = "host")]
    let start = std::time::Instant::now();
    let value = f()?;
    #[cfg(feature = "host")]
    let elapsed = u64::try_from(start.elapsed().as_nanos()).map_err(|_| Error::Limit)?;
    #[cfg(not(feature = "host"))]
    let elapsed = 0;
    Ok((value, elapsed))
}

impl Run {
    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Progress>, Error> {
        self.progress.try_lock().map_err(|e| match e {
            TryLockError::Poisoned(_) => Error::Internal,
            TryLockError::WouldBlock => Error::Busy,
        })
    }
    fn finish(&self, pcm: &[f32]) -> Result<Output, Error> {
        let m = &self.model.graph;
        let (mel, t0) = timed(|| m.frontend(pcm))?;
        let (encoded, t1) = timed(|| {
            m.encode(&mel.data, mel.padded_frames, mel.valid_frames, &|| {
                self.cancelled()
            })
        })?;
        drop(mel);
        let (result, t2) = timed(|| m.decode(&encoded, &|| self.cancelled()))?;
        let text = self
            .model
            .tokenizer
            .decode(&result.tokens)
            .map_err(|_| Error::Tokenizer)?;
        let steps = result
            .steps
            .into_iter()
            .map(|s| Step {
                frame: s.frame as u32,
                token: s.token as u32,
                token_runner_up: s.token_runner_up as u32,
                token_margin: s.token_margin,
                duration: s.duration as u32,
                duration_runner_up: s.duration_runner_up as u32,
                duration_margin: s.duration_margin,
                advanced_frames: s.advanced_frames as u32,
                forced_symbol_limit: s.forced_symbol_limit.into(),
            })
            .collect();
        if self.cancelled() {
            return Err(Error::Cancelled);
        }
        Ok(Output {
            text,
            tokens: result.tokens,
            steps,
            generation: self.generation,
            stage_ns: [t0, t1, t2],
        })
    }
}

#[no_mangle]
unsafe extern "C" fn vt_speech_v1_feed(
    handle: *const Handle,
    generation: u64,
    samples: *const f32,
    n: u32,
    end: u32,
) -> u32 {
    guard(|| {
        let s = unsafe { run(handle, generation) }?;
        if end > 1 {
            return Err(Error::Argument);
        }
        if s.cancelled() {
            return Err(Error::Cancelled);
        }
        let mut p = s.lock()?;
        let Progress::Feeding(pcm) = &mut *p else {
            return Err(Error::State);
        };
        if !crate::math::environment_supported() {
            if end == 1 {
                pcm.fill(0.);
                *p = Progress::Failed(Error::FloatingPoint);
            }
            return Err(Error::FloatingPoint);
        }
        let append = (|| {
            if pcm.len().checked_add(n as usize).ok_or(Error::Limit)?
                > s.model.graph.options().max_samples
            {
                return Err(Error::Limit);
            }
            let samples = unsafe { input(samples, n as usize) }?;
            if samples.iter().any(|v| !v.is_finite()) {
                return Err(Error::Numerical);
            }
            pcm.try_reserve(n as usize).map_err(|_| Error::Limit)?;
            pcm.extend_from_slice(samples);
            Ok(())
        })();
        if let Err(error) = append {
            if end == 1 {
                pcm.fill(0.0);
                *p = Progress::Failed(error);
            }
            return Err(error);
        }
        if end == 0 {
            return Ok(());
        }
        let result = s.finish(pcm);
        pcm.fill(0.);
        match result {
            Ok(r) => *p = Progress::Final(r),
            Err(e) => {
                *p = Progress::Failed(e);
                return Err(e);
            }
        }
        Ok(())
    })
}

#[no_mangle]
unsafe extern "C" fn vt_speech_v1_cancel(handle: *const Handle, generation: u64) -> u32 {
    guard(|| {
        let s = unsafe { run(handle, generation) }?;
        s.cancelled.store(true, Ordering::Release);
        if let Ok(mut p) = s.lock() {
            if let Progress::Feeding(pcm) = &mut *p {
                pcm.fill(0.);
            }
            *p = Progress::Failed(Error::Cancelled);
        }
        Ok(())
    })
}

#[no_mangle]
unsafe extern "C" fn vt_speech_v1_result(
    handle: *const Handle,
    generation: u64,
    summary: *mut Summary,
    text: *mut u8,
    tc: u32,
    tokens: *mut u32,
    nc: u32,
    steps: *mut Step,
    sc: u32,
) -> u32 {
    guard(|| {
        let s = unsafe { run(handle, generation) }?;
        let info = unsafe { summary.as_mut() }.ok_or(Error::Argument)?;
        version::<Summary>(info.size, info.version)?;
        if s.cancelled() {
            return Err(Error::Cancelled);
        }
        let p = s.lock()?;
        let r = match &*p {
            Progress::Feeding(_) => return Err(Error::Pending),
            Progress::Failed(e) => return Err(*e),
            Progress::Final(r) => r,
        };
        info.generation = r.generation;
        info.text_bytes = u32::try_from(r.text.len()).map_err(|_| Error::Limit)?;
        info.token_count = u32::try_from(r.tokens.len()).map_err(|_| Error::Limit)?;
        info.step_count = u32::try_from(r.steps.len()).map_err(|_| Error::Limit)?;
        info.reserved = 0;
        info.stage_ns = r.stage_ns;
        if tc < info.text_bytes || nc < info.token_count || sc < info.step_count {
            return Err(Error::Buffer);
        }
        if (!r.text.is_empty() && text.is_null())
            || (!r.tokens.is_empty() && (tokens.is_null() || !tokens.is_aligned()))
            || (!r.steps.is_empty() && (steps.is_null() || !steps.is_aligned()))
        {
            return Err(Error::Argument);
        }
        unsafe {
            if !r.text.is_empty() {
                ptr::copy_nonoverlapping(r.text.as_ptr(), text, r.text.len());
            }
            if !r.tokens.is_empty() {
                ptr::copy_nonoverlapping(r.tokens.as_ptr(), tokens, r.tokens.len());
            }
            if !r.steps.is_empty() {
                ptr::copy_nonoverlapping(r.steps.as_ptr(), steps, r.steps.len());
            }
        }
        Ok(())
    })
}

#[no_mangle]
unsafe extern "C" fn vt_speech_v1_free(handle: *mut Handle) {
    if !handle.is_null() {
        unsafe { drop(Box::from_raw(handle)) }
    }
}

fn check(status: u32) -> Result<(), Error> {
    Err(match status {
        OK => return Ok(()),
        1 => Error::Pending,
        2 => Error::Buffer,
        3 => Error::Cancelled,
        4 => Error::Argument,
        5 => Error::Version,
        6 => Error::Model,
        7 => Error::Backend,
        8 => Error::Limit,
        9 => Error::State,
        10 => Error::Numerical,
        11 => Error::Tokenizer,
        13 => Error::Generation,
        14 => Error::Busy,
        15 => Error::Frontend,
        16 => Error::FloatingPoint,
        _ => Error::Internal,
    })
}

struct Owned(NonNull<Handle>);
unsafe impl Send for Owned where Handle: Send {}
unsafe impl Sync for Owned where Handle: Sync {}
impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { vt_speech_v1_free(self.0.as_ptr()) }
    }
}
pub struct Model {
    owned: Owned,
    backend: Backend,
}
impl Model {
    #[cfg(feature = "affine-bench")]
    pub fn load_compact_w7(bytes: &[u8], options: LoadOptions) -> Result<Self, Error> {
        if !crate::math::environment_supported() {
            return Err(Error::FloatingPoint);
        }
        if options.precision != Precision::RowQ8
            || options.frontend != Frontend::GgmlPinned
            || !matches!(options.backend, Backend::Auto | Backend::Avx2)
            || !matches!(options.threads, 1 | 2 | 4 | 8)
            || !(320..=MAX_SAMPLES).contains(&options.max_samples)
        {
            return Err(Error::Argument);
        }
        if !MODELS.iter().any(|m| m.compact_w7.bytes == bytes.len()) {
            return Err(Error::Model);
        }
        let hash = hex_digest(bytes);
        let model = MODELS
            .into_iter()
            .find(|m| (m.compact_w7.bytes, m.compact_w7.sha256) == (bytes.len(), hash.as_str()))
            .ok_or(Error::Model)?;
        let backend = Backend::Avx2.resolve(options.precision)?;
        let mut graph = parakeet::Model::load_compact_w7(
            bytes,
            parakeet::Options {
                precision: parakeet::Precision::RowQ8WeightsAndActivationsExperimental,
                backend: backend.kernel(),
                frontend: ReferenceMode::GgmlPinned,
                max_samples: options.max_samples as usize,
                max_weight_bytes: bytes.len(),
            },
        )?;
        graph.set_math_mode(parakeet::MathMode::Fast)?;
        graph.set_threads(options.threads)?;
        check_source(&graph, model)?;
        let tokenizer = Tokenizer::load(graph.metadata("tokenizer.model").ok_or(Error::Model)?)
            .map_err(|_| Error::Tokenizer)?;
        let model = Box::new(Handle::Model(Arc::new(ReadyModel { graph, tokenizer })));
        Ok(Self {
            owned: Owned(NonNull::from(Box::leak(model))),
            backend,
        })
    }

    pub fn load(bytes: &[u8], options: LoadOptions) -> Result<Self, Error> {
        let opt = OptionsV2 {
            base: OptionsV1 {
                size: size_of::<OptionsV2>() as u32,
                version: 2,
                precision: options.precision as u32,
                frontend: options.frontend as u32,
                backend: options.backend as u32,
                max_samples: options.max_samples,
            },
            threads: options.threads,
        };
        let mut info = Info {
            size: size_of::<Info>() as u32,
            version: ABI,
            ..Info::default()
        };
        let mut out = ptr::null_mut();
        check(unsafe {
            vt_speech_v1_load(
                bytes.as_ptr(),
                bytes.len() as u64,
                &opt.base,
                &mut out,
                &mut info,
            )
        })?;
        Ok(Self {
            owned: Owned(NonNull::new(out).ok_or(Error::Internal)?),
            backend: Backend::parse(info.backend)?,
        })
    }

    #[cfg(feature = "affine-bench")]
    pub fn load_affine_benchmark(
        bytes: &[u8],
        options: LoadOptions,
        weights: &std::path::Path,
    ) -> Result<(Self, std::time::Duration), Error> {
        if options.precision != Precision::RowQ8 {
            return Err(Error::Argument);
        }
        let start = std::time::Instant::now();
        let fixture = crate::affine_bench::load(weights)?;
        let fixture_load = start.elapsed();
        let mut model = Self::load(bytes, options)?;
        let Handle::Model(ready) = (unsafe { model.owned.0.as_mut() }) else {
            return Err(Error::Internal);
        };
        Arc::get_mut(ready)
            .ok_or(Error::Internal)?
            .graph
            .set_affine_fixture(fixture)?;
        Ok((model, fixture_load))
    }

    #[cfg(feature = "affine-bench")]
    pub fn set_benchmark_layer17(&mut self, weights: &std::path::Path) -> Result<(), Error> {
        self.mutable_benchmark_graph()?
            .set_layer17_policy(weights)?;
        Ok(())
    }

    #[cfg(feature = "affine-bench")]
    pub fn set_benchmark_math(&mut self, mode: parakeet::MathMode) -> Result<(), Error> {
        self.mutable_benchmark_graph()?.set_math_mode(mode)?;
        Ok(())
    }

    #[cfg(feature = "affine-bench")]
    fn mutable_benchmark_graph(&mut self) -> Result<&mut parakeet::Model, Error> {
        let Handle::Model(ready) = (unsafe { self.owned.0.as_mut() }) else {
            return Err(Error::Internal);
        };
        Ok(&mut Arc::get_mut(ready).ok_or(Error::Internal)?.graph)
    }

    #[cfg(feature = "affine-bench")]
    pub fn affine_benchmark_kernel(&self) -> &'static str {
        if matmul::affine::uses_avx2(self.backend.kernel()) {
            let Handle::Model(model) = (unsafe { self.owned.0.as_ref() }) else {
                return "invalid";
            };
            if model.graph.benchmark_uses_k4() {
                "avx2-vpmaddubsw-k4"
            } else {
                "avx2-vpmaddwd"
            }
        } else {
            "scalar"
        }
    }

    #[cfg(feature = "affine-bench")]
    pub fn benchmark_worker_affinity(&self) -> &[usize] {
        let Handle::Model(model) = (unsafe { self.owned.0.as_ref() }) else {
            return &[];
        };
        model.graph.benchmark_worker_affinity()
    }

    pub fn backend(&self) -> Backend {
        self.backend
    }
    pub fn session(&self, generation: u64) -> Result<Session, Error> {
        let mut out = ptr::null_mut();
        check(unsafe { vt_speech_v1_session(self.owned.0.as_ptr(), generation, &mut out) })?;
        Ok(Session {
            owned: Owned(NonNull::new(out).ok_or(Error::Internal)?),
            generation,
        })
    }
}

pub struct Session {
    owned: Owned,
    generation: u64,
}
impl Session {
    pub fn cancel(&self) -> Result<(), Error> {
        check(unsafe { vt_speech_v1_cancel(self.owned.0.as_ptr(), self.generation) })
    }
    pub fn feed(&self, samples: &[f32], end: bool) -> Result<(), Error> {
        check(unsafe {
            vt_speech_v1_feed(
                self.owned.0.as_ptr(),
                self.generation,
                samples.as_ptr(),
                u32::try_from(samples.len()).map_err(|_| Error::Limit)?,
                end.into(),
            )
        })
    }
    pub fn result(&self) -> Result<Output, Error> {
        let mut info = Summary {
            size: size_of::<Summary>() as u32,
            version: ABI,
            ..Summary::default()
        };
        let read = |info: &mut Summary, text: &mut [u8], tokens: &mut [u32], steps: &mut [Step]| {
            check(unsafe {
                vt_speech_v1_result(
                    self.owned.0.as_ptr(),
                    self.generation,
                    info,
                    text.as_mut_ptr(),
                    text.len() as u32,
                    tokens.as_mut_ptr(),
                    tokens.len() as u32,
                    steps.as_mut_ptr(),
                    steps.len() as u32,
                )
            })
        };
        match read(&mut info, &mut [], &mut [], &mut []) {
            Ok(()) | Err(Error::Buffer) => {}
            Err(e) => return Err(e),
        }
        let mut text = vec![0; info.text_bytes as usize];
        let mut tokens = vec![0; info.token_count as usize];
        let mut steps = vec![Step::default(); info.step_count as usize];
        read(&mut info, &mut text, &mut tokens, &mut steps)?;
        Ok(Output {
            text: String::from_utf8(text).map_err(|_| Error::Internal)?,
            tokens,
            steps,
            generation: info.generation,
            stage_ns: info.stage_ns,
        })
    }
}
