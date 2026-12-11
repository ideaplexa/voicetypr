//! Stock ONNX Runtime 1.28.0, CPU EP, through the incumbent's parakeet-rs path.

use crate::{
    corpus::file_sha256,
    engine::{ChunkOutput, Engine},
    failure::{Result, ARGUMENTS, ORT_LIB, ORT_MODEL, ORT_RUN},
};
use parakeet_rs::{ExecutionConfig, ExecutionProvider, ParakeetTDT, TimestampMode, Transcriber};
use serde_json::{json, Value};
use std::{path::Path, sync::Arc};

/// `git-commit-id` in the build info of every v1.28.0 release library (tag v1.28.0 = da9b5e364c46…).
pub const RELEASE_COMMIT_SHORT: &str = "da9b5e364c";

/// Official Microsoft release archives for v1.28.0 and the library inside each.
pub struct Pin {
    pub os: &'static str,
    pub arch: &'static str,
    pub archive: &'static str,
    pub archive_sha256: &'static str,
    pub library: &'static str,
    pub library_sha256: &'static str,
}

pub const PINS: [Pin; 4] = [
    Pin {
        os: "linux",
        arch: "aarch64",
        archive: "onnxruntime-linux-aarch64-1.28.0.tgz",
        archive_sha256: "e15ff8b5d85afe6c144d97c6fd432254bf76a219daaf17658087d6ecb3e8f0bb",
        library: "libonnxruntime.so.1.28.0",
        library_sha256: "f1ec1a08eb99bd6e5401340f0a2b101381bf4694415480291dc13bcaa30f9ec7",
    },
    Pin {
        os: "macos",
        arch: "aarch64",
        archive: "onnxruntime-osx-arm64-1.28.0.tgz",
        archive_sha256: "1268b359718099bde2cedb55787f182a130067bc4f31e8c88478c445b850d3d8",
        library: "libonnxruntime.1.28.0.dylib",
        library_sha256: "dc19bbcb2f5c9fb3c68b4f9248aa0a35065ff702c5dbeae75eac54a74da97b6d",
    },
    Pin {
        os: "windows",
        arch: "aarch64",
        archive: "onnxruntime-win-arm64-1.28.0.zip",
        archive_sha256: "cbe4547463ece092b505c3581376ed5896d22b5429f39d5e645e425ecdd369ad",
        library: "onnxruntime.dll",
        library_sha256: "102342326311ad62879b808840b4e3fd1372c41d8c871b59536d89a3c64d53f2",
    },
    Pin {
        os: "linux",
        arch: "x86_64",
        archive: "onnxruntime-linux-x64-1.28.0.tgz",
        archive_sha256: "a3e1b79d7bb1bf09696ce675f49e4064e6c81f6202b8225624fff0e93f8d6407",
        library: "libonnxruntime.so.1.28.0",
        library_sha256: "1461ef7cc3d9e49982591721683cc3e3a55580aeca9a5254e7aac47b75ee4bab",
    },
];

/// The incumbent int8 package (`src-tauri/src/parakeet/onnx/download.rs`, V3).
pub const MODEL_FILES: [(&str, u64, &str); 3] = [
    (
        "encoder-model.int8.onnx",
        894_357_607,
        "0874bc2b15de1b2211c73778b3529d53cf7ee9d2fbde7679951857a64eae59c8",
    ),
    (
        "decoder_joint-model.int8.onnx",
        53_648_619,
        "4b26676750d249071b24824d81744439e157a1771509d281403a4598db12be8d",
    ),
    (
        "vocab.txt",
        93_939,
        "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d",
    ),
];

/// Parakeet Ultra's int8 package (VOIC-40 export of `moondream/parakeet-ultra@73175eb7`).
pub const ULTRA_MODEL_FILES: [(&str, u64, &str); 3] = [
    (
        "encoder-model.int8.onnx",
        894_357_844,
        "99b3a2b1616e33638c2c42e80f4af14dad4d92e2966869d5d24012d928dacc1b",
    ),
    (
        "decoder_joint-model.int8.onnx",
        53_648_622,
        "7115c12838436296aefc3f2126b4ba1f54f55a8fcf13c9f0637103a60455141c",
    ),
    (
        "vocab.txt",
        93_939,
        "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d",
    ),
];

type ModelFiles = [(&'static str, u64, &'static str); 3];

pub const MODEL_PACKAGES: [(&str, ModelFiles); 2] = [
    ("parakeet-v3", MODEL_FILES),
    ("parakeet-ultra", ULTRA_MODEL_FILES),
];

#[derive(Clone, Copy, Debug)]
pub enum Spin {
    Default,
    On,
    Off,
}

#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub intra_threads: u32,
    pub spin: Spin,
    pub dynamic_block_base: Option<u32>,
}

pub struct OrtArm {
    model: ParakeetTDT,
}

pub fn pin() -> Result<&'static Pin> {
    PINS.iter()
        .find(|p| p.os == std::env::consts::OS && p.arch == std::env::consts::ARCH)
        .ok_or(ORT_LIB)
}

/// Loads the stock library for this target only if its name and SHA-256 match
/// the pin and it reports the v1.28.0 release commit. Telemetry off, no logs.
pub fn init_library(library: &Path) -> Result<(&'static Pin, bool)> {
    let pin = pin()?;
    if library.file_name().and_then(|n| n.to_str()) != Some(pin.library)
        || file_sha256(library).map_err(|_| ORT_LIB)?.1 != pin.library_sha256
    {
        return Err(ORT_LIB);
    }
    let committed = ort::init_from(library)
        .map_err(|_| ORT_LIB)?
        .with_telemetry(false)
        .with_logger(Arc::new(|_, _, _, _, _| {}))
        .commit();
    if !ort::info().contains(&format!("git-commit-id={RELEASE_COMMIT_SHORT},")) {
        return Err(ORT_LIB);
    }
    Ok((pin, committed))
}

/// Verifies the stock library and the package, then builds both ORT sessions.
pub fn load(library: &Path, models: &Path, config: Config) -> Result<(OrtArm, Value)> {
    if !(1..=64).contains(&config.intra_threads) || config.dynamic_block_base == Some(0) {
        return Err(ARGUMENTS);
    }
    for entry in std::fs::read_dir(models).map_err(|_| ORT_MODEL)? {
        let entry = entry.map_err(|_| ORT_MODEL)?;
        let known = MODEL_FILES
            .iter()
            .any(|(name, _, _)| entry.file_name() == *name);
        if !known || !entry.file_type().map_err(|_| ORT_MODEL)?.is_file() {
            return Err(ORT_MODEL);
        }
    }
    let mut found = Vec::with_capacity(MODEL_FILES.len());
    for (name, _, _) in MODEL_FILES {
        found.push(file_sha256(&models.join(name)).map_err(|_| ORT_MODEL)?);
    }
    let (package_model, files) = MODEL_PACKAGES
        .iter()
        .find(|(_, files)| {
            files
                .iter()
                .zip(&found)
                .all(|((_, length, sha), (len, digest))| len == length && digest == sha)
        })
        .ok_or(ORT_MODEL)?;
    let (pin, committed) = init_library(library)?;
    if !committed {
        return Err(ORT_LIB);
    }
    let Config {
        intra_threads,
        spin,
        dynamic_block_base,
    } = config;
    let execution = ExecutionConfig::new()
        .with_execution_provider(ExecutionProvider::Cpu)
        .with_intra_threads(intra_threads as usize)
        .with_inter_threads(1)
        .with_custom_configure(move |builder| {
            let builder = match spin {
                Spin::Default => builder,
                Spin::On => builder.with_intra_op_spinning(true)?,
                Spin::Off => builder.with_intra_op_spinning(false)?,
            };
            Ok(match dynamic_block_base {
                Some(size) => builder.with_dynamic_block_base(size)?,
                None => builder,
            })
        });
    let model = ParakeetTDT::from_pretrained(models, Some(execution)).map_err(|_| ORT_MODEL)?;
    let identity = json!({
        "runtime": "onnxruntime",
        "release": "v1.28.0",
        "archive": pin.archive,
        "archive_sha256": pin.archive_sha256,
        "library_sha256": pin.library_sha256,
        "build_info_commit": RELEASE_COMMIT_SHORT,
        "environment_committed": committed,
        "execution_provider": "cpu",
        "placement": "os-default",
        "binding": "parakeet-rs=0.3.8 ort=2.0.0-rc.13 load-dynamic",
        "graph_optimization": "level3",
        "intra_threads": intra_threads,
        "inter_threads": 1,
        "intra_spinning": match spin { Spin::Default => "ort-default", Spin::On => "on", Spin::Off => "off" },
        "dynamic_block_base": dynamic_block_base,
        "model": package_model,
        "package": files.iter().map(|(_, l, s)| json!({"bytes": l, "sha256": s})).collect::<Vec<_>>(),
        "timestamps": "words",
        "scored_text": "unknown token removed as the app does (voicetypr#368)",
    });
    Ok((OrtArm { model }, identity))
}

impl Engine for OrtArm {
    fn chunk(&mut self, samples: &[f32]) -> Result<ChunkOutput> {
        let result = self
            .model
            .transcribe_samples(samples.to_vec(), 16_000, 1, Some(TimestampMode::Words))
            .map_err(|_| ORT_RUN)?;
        let mut strict = Vec::with_capacity(64 + result.text.len() + result.tokens.len() * 24);
        strict.extend_from_slice(b"ort-v1\0");
        strict.extend_from_slice(&(result.text.len() as u64).to_le_bytes());
        strict.extend_from_slice(result.text.as_bytes());
        strict.extend_from_slice(&(result.tokens.len() as u64).to_le_bytes());
        for token in &result.tokens {
            strict.extend_from_slice(&(token.text.len() as u64).to_le_bytes());
            strict.extend_from_slice(token.text.as_bytes());
            strict.extend_from_slice(&token.start.to_bits().to_le_bytes());
            strict.extend_from_slice(&token.end.to_bits().to_le_bytes());
        }
        Ok(ChunkOutput {
            text: without_unknown(&result.text),
            strict,
            stage_ns: [0; 3],
        })
    }
}

/// parakeet-rs keeps the unknown-token id in its text as `<unk>`; the app removes it
/// before delivery (voicetypr#368), so the scored text is what the user would get.
fn without_unknown(text: &str) -> String {
    text.replace("<unk>", "")
        .split(' ')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::without_unknown;

    #[test]
    fn scored_ort_text_drops_unknown_token_like_the_app() {
        assert_eq!(without_unknown("a <unk>b c<unk>"), "a b c");
        assert_eq!(without_unknown("<unk> word"), "word");
        assert_eq!(without_unknown("unk words"), "unk words");
    }
}
