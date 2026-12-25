//! Pure package pinning, SHA-256 admission, the WAV PCM reader and the
//! routing and fallback definitions of the Nano Metal pilot.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::super::error::ParakeetError;
use super::super::messages::ParakeetResponse;

pub(super) const MODELS: [&str; 2] = [
    "cohere-transcribe-2-nano-8bit",
    "cohere-transcribe-2-nano-full",
];
const LANGUAGES: [&str; 14] = [
    "ar", "de", "el", "en", "es", "fr", "it", "ja", "ko", "nl", "pl", "pt", "vi", "zh",
];
pub(super) const SAMPLE_RATE: u32 = 16_000;
/// 30 minutes, the longest transcription watchdog; longer takes go to Core ML.
/// Takes over the encoder's 35 s are chunked (`long_take`).
pub(crate) const MAX_AUDIO_SAMPLES: usize = 30 * 60 * SAMPLE_RATE as usize;
const MIN_SAMPLES: usize = 320;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Pinned {
    pub(super) name: &'static str,
    pub(super) size: u64,
    pub(super) sha256: &'static str,
}

pub(super) const MODEL: Pinned = Pinned {
    name: "nano-decoder-q4.gguf",
    size: 798_780_288,
    sha256: "4b66294f4f5fee709151d5f15859972992a3f57a2afbb402f4a0e1ec08b3de6e",
};
pub(super) const HEAD_WEIGHTS: Pinned = Pinned {
    name: "ctc_head_w_f16_16385x1024.bin",
    size: 33_556_480,
    sha256: "a7d605ca3ae2c9fadf50e92050bdb46a9510bbcf6b029196fb885475f4300f14",
};
pub(super) const HEAD_BIAS: Pinned = Pinned {
    name: "ctc_head_b_f32_16385.bin",
    size: 65_540,
    sha256: "85196644ffc4724016f2e739504df34eef635beb2077daf200854080dadfe9ab",
};
pub(super) const PINS: Pins = Pins {
    model: MODEL,
    weights: HEAD_WEIGHTS,
    bias: HEAD_BIAS,
};
/// Hosting waits on MOI-1455; until then the pilot runs only from side-loaded files.
#[allow(dead_code)]
const PUBLISHED: Option<&str> = None;

#[derive(Clone, Copy, Debug)]
pub(super) struct Pins {
    pub(super) model: Pinned,
    pub(super) weights: Pinned,
    pub(super) bias: Pinned,
}

/// Why a pilot take went to Core ML. Never logged: the log carries counts.
/// `Language`, `Audio` and `TooLong` are routing (a take the worker cannot
/// serve by design); the rest are fallbacks (the worker failed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fallback {
    Language,
    Audio,
    TooLong,
    Package,
    Load,
    Lost,
    Refused,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Route {
    /// Flag off or another model: the existing Core ML path, untouched.
    Off,
    Own(String),
    CoreMl(Fallback),
}

/// The flag applies only to the two Cohere Nano models and needs one supported
/// language; Core ML's automatic language has no counterpart here.
pub(crate) fn route(enabled: bool, model: &str, language: Option<&str>) -> Route {
    if !enabled || !MODELS.contains(&model) {
        return Route::Off;
    }
    let code = language
        .and_then(|l| l.split(['-', '_']).next())
        .map(str::to_ascii_lowercase);
    match code {
        Some(code) if LANGUAGES.contains(&code.as_str()) => Route::Own(code),
        _ => Route::CoreMl(Fallback::Language),
    }
}

/// What a pilot take produced for the caller.
#[derive(Debug)]
pub(crate) enum Attempt {
    /// Not a pilot take: run Core ML exactly as before.
    Off,
    /// The pilot could not start this take before its first token: run Core ML.
    Fallback(#[allow(dead_code, reason = "read by tests; logs carry only a count")] Fallback),
    /// The take ran on our runtime: this is its final outcome.
    Done(Result<ParakeetResponse, ParakeetError>),
}

/// Mono 16 kHz audio as f32, or why it cannot go to the worker.
pub(super) fn read_audio(path: &Path) -> Result<Vec<f32>, Fallback> {
    let mut reader = hound::WavReader::open(path).map_err(|_| Fallback::Audio)?;
    let spec = reader.spec();
    if spec.channels != 1 || spec.sample_rate != SAMPLE_RATE {
        return Err(Fallback::Audio);
    }
    if reader.duration() as usize > MAX_AUDIO_SAMPLES {
        return Err(Fallback::TooLong);
    }
    let pcm: Vec<f32> = match (spec.sample_format, spec.bits_per_sample) {
        (hound::SampleFormat::Int, 16) => reader
            .samples::<i16>()
            .map(|s| s.map(|v| f32::from(v) / 32_768.0))
            .collect::<Result<_, _>>(),
        (hound::SampleFormat::Float, 32) => reader.samples::<f32>().collect::<Result<_, _>>(),
        _ => return Err(Fallback::Audio),
    }
    .map_err(|_| Fallback::Audio)?;
    if pcm.len() < MIN_SAMPLES || pcm.iter().any(|v| !v.is_finite()) {
        return Err(Fallback::Audio);
    }
    Ok(pcm)
}

fn admitted(path: &Path, pinned: Pinned) -> bool {
    use std::io::Read;
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() != pinned.size {
        return false;
    }
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    let mut length = 0u64;
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                length += n as u64;
                hash.update(&buffer[..n]);
            }
            Err(_) => return false,
        }
    }
    length == pinned.size && format!("{:x}", hash.finalize()) == pinned.sha256
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Package {
    pub(super) model: PathBuf,
    /// Absent or rejected head: plain greedy N8, same output, no fallback.
    pub(super) head: Option<(PathBuf, PathBuf)>,
}

/// Exact size and SHA-256 for every file, once per session.
pub(super) fn admit(directory: &Path, pins: Pins) -> Option<Package> {
    let model = directory.join(pins.model.name);
    if !admitted(&model, pins.model) {
        return None;
    }
    let weights = directory.join(pins.weights.name);
    let bias = directory.join(pins.bias.name);
    let head =
        (admitted(&weights, pins.weights) && admitted(&bias, pins.bias)).then_some((weights, bias));
    Some(Package { model, head })
}
