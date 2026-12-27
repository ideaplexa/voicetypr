//! Cohere Transcribe 2 Nano on Apple Metal: Rust frontend and tokenizer around
//! the native runtime (resident encoder, GPU greedy N8, spec-v1 prefix drafter).
//! The native runtime exists only on macOS arm64 with the `metal` feature;
//! elsewhere `Runtime::load` reports `UnsupportedBackend`.

#[allow(dead_code)]
mod frontend;
mod gguf;
mod native;
mod tokenizer;

use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::AtomicU32;
use std::time::Instant;

pub use frontend::{MAX_SAMPLES, SAMPLE_RATE};
pub use native::Stats;
pub use tokenizer::LANGUAGES;

/// Exact byte size of the admitted `nano-decoder-q4.gguf`.
pub const MODEL_BYTES: u64 = 798_780_288;
const TOKENIZER_PREFIX: usize = 4 << 20;
const EOS: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    UnsupportedBackend,
    LoadFailed,
    UnsupportedLanguage,
    InvalidAudio,
    InputTooLarge,
    Memory,
    DecodeFailed,
    DecodeLimit,
    Cancelled,
}

impl Failure {
    pub fn code(self) -> &'static str {
        match self {
            Self::UnsupportedBackend => "unsupported_backend",
            Self::LoadFailed => "load_failed",
            Self::UnsupportedLanguage => "unsupported_language",
            Self::InvalidAudio => "invalid_audio",
            Self::InputTooLarge => "input_too_large",
            Self::Memory => "memory",
            Self::DecodeFailed => "decode_failed",
            Self::DecodeLimit => "decode_limit",
            Self::Cancelled => "cancelled",
        }
    }
}

/// A take that failed, and whether the decoder had produced a token by then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TakeError {
    pub failure: Failure,
    pub first_token: bool,
}

impl TakeError {
    fn early(failure: Failure) -> Self {
        Self {
            failure,
            first_token: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decode {
    /// Spec-v1 when the CTC head loaded, else greedy N8.
    Auto,
    /// Greedy N8 only; the reference the spec path must match.
    Plain,
}

#[derive(Debug, Clone)]
pub struct Take {
    pub text: String,
    pub tokens: Vec<u32>,
    pub stats: Stats,
    pub frontend_us: u64,
}

/// Mel features for one take, as the native encoder consumes them.
pub struct Features {
    pub data: Vec<f32>,
    pub frames: u32,
    pub valid: u32,
}

/// True when this build carries the native Metal runtime.
pub fn native_available() -> bool {
    native::AVAILABLE
}

pub struct Runtime {
    frontend: frontend::Frontend,
    tokenizer: tokenizer::CohereTokenizer,
    nano: native::Nano,
}

fn floats(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(4)
        .map(|v| f32::from_le_bytes([v[0], v[1], v[2], v[3]]))
        .collect()
}

pub fn frontend_features(pcm: &[f32]) -> Result<Features, Failure> {
    let frontend = new_frontend()?;
    features(&frontend, pcm)
}

fn new_frontend() -> Result<frontend::Frontend, Failure> {
    frontend::Frontend::new(
        &floats(include_bytes!("../include/processor/window.bin")),
        &floats(include_bytes!("../include/processor/mel_filters.bin")),
    )
    .map_err(|_| Failure::LoadFailed)
}

fn features(frontend: &frontend::Frontend, pcm: &[f32]) -> Result<Features, Failure> {
    let f = frontend.process(pcm).map_err(|e| match e {
        frontend::FrontendError::TooLong => Failure::InputTooLarge,
        _ => Failure::InvalidAudio,
    })?;
    Ok(Features {
        frames: u32::try_from(f.frames).map_err(|_| Failure::InputTooLarge)?,
        valid: u32::try_from(f.valid_frames).map_err(|_| Failure::InputTooLarge)?,
        data: f.data,
    })
}

impl Runtime {
    /// Loads the model and, when both head files are given, the CTC draft head.
    /// A head that does not load leaves the runtime on greedy N8.
    pub fn load(model: &Path, head: Option<(&Path, &Path)>) -> Result<Self, Failure> {
        if !native::AVAILABLE {
            return Err(Failure::UnsupportedBackend);
        }
        let mut file = File::open(model).map_err(|_| Failure::LoadFailed)?;
        let meta = file.metadata().map_err(|_| Failure::LoadFailed)?;
        if !meta.is_file() || meta.len() != MODEL_BYTES {
            return Err(Failure::LoadFailed);
        }
        let mut prefix = vec![0u8; TOKENIZER_PREFIX];
        file.read_exact(&mut prefix)
            .map_err(|_| Failure::LoadFailed)?;
        drop(file);
        let json =
            gguf::meta_text(&prefix, "cohere.tokenizer.json").map_err(|_| Failure::LoadFailed)?;
        let tokenizer = tokenizer::CohereTokenizer::from_bytes(json.as_bytes())
            .map_err(|_| Failure::LoadFailed)?;
        if tokenizer.eos != EOS {
            return Err(Failure::LoadFailed);
        }
        let frontend = new_frontend()?;
        let nano = native::Nano::open(model, head)?;
        Ok(Self {
            frontend,
            tokenizer,
            nano,
        })
    }

    pub fn spec(&self) -> bool {
        self.nano.spec()
    }

    /// Runs one second of silence through every stage so Metal compiles the
    /// encoder and decoder pipelines before the first real take.
    pub fn warm(&mut self) -> Result<(), Failure> {
        let silence = vec![0.0f32; SAMPLE_RATE];
        self.transcribe(&silence, "en", Decode::Auto, &AtomicU32::new(0), &mut || {})
            .map(drop)
            .map_err(|e| e.failure)
    }

    pub fn features(&self, pcm: &[f32]) -> Result<Features, Failure> {
        features(&self.frontend, pcm)
    }

    /// PCM is mono 16 kHz f32 in [-1, 1], at most `MAX_SAMPLES` samples.
    /// `cancel` nonzero stops the take between decoder passes.
    pub fn transcribe(
        &mut self,
        pcm: &[f32],
        language: &str,
        decode: Decode,
        cancel: &AtomicU32,
        on_first_token: &mut dyn FnMut(),
    ) -> Result<Take, TakeError> {
        let prompt = self.prompt(language)?;
        let start = Instant::now();
        let features = self.features(pcm).map_err(TakeError::early)?;
        let frontend_us = start.elapsed().as_micros() as u64;
        let (tokens, stats) = self.decode(&features, &prompt, decode, cancel, on_first_token)?;
        let text = self.tokenizer.decode(&tokens).map_err(|_| TakeError {
            failure: Failure::DecodeFailed,
            first_token: true,
        })?;
        Ok(Take {
            text,
            tokens,
            stats,
            frontend_us,
        })
    }

    /// Test hook: cached against rebuild-per-pass verifier records on this
    /// take's encoding. Returns how many matched, or the native status.
    #[doc(hidden)]
    pub fn verify_parity(&mut self, features: &Features, prompt: &[i32; 6]) -> Result<u32, i32> {
        self.nano.verify_parity(features, prompt)
    }

    pub fn prompt(&self, language: &str) -> Result<[i32; 6], TakeError> {
        let prompt = self
            .tokenizer
            .prompt(language)
            .map_err(|_| TakeError::early(Failure::UnsupportedLanguage))?;
        Ok(prompt.map(|t| t as i32))
    }

    pub fn decode(
        &mut self,
        features: &Features,
        prompt: &[i32; 6],
        decode: Decode,
        cancel: &AtomicU32,
        on_first_token: &mut dyn FnMut(),
    ) -> Result<(Vec<u32>, Stats), TakeError> {
        self.nano.transcribe(
            features,
            prompt,
            decode == Decode::Plain,
            cancel,
            on_first_token,
        )
    }
}
