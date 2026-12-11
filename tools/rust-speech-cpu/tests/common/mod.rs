//! Shared inputs for the model-gated router-100 tests: the pinned router
//! manifests (`VT_ROUTER_F32`, `VT_ROUTER_S16`) and packs
//! (`VT_ROUTER_V3_PACK`, `VT_ROUTER_ULTRA_PACK`). Anything not given is
//! skipped with a "skipped:" line; anything given must match its pin.

use rust_speech_cpu::{test_fixtures::digest, CompactW7Options, Model};
use serde_json::Value;
use std::path::PathBuf;

pub const ROUTERS: [(&str, &str, &str); 2] = [
    (
        "f32",
        "VT_ROUTER_F32",
        "908fec4760880eefb1ebc34fbc8208e525e55a7756c42da05c940c155b74927d",
    ),
    (
        "s16",
        "VT_ROUTER_S16",
        "e89d7e66007c626b7d8e692e27719f2af2708b4ccdd7a6731a2b300f7e75848b",
    ),
];

pub const PACKS: [(&str, &str, &str); 2] = [
    (
        "v3",
        "VT_ROUTER_V3_PACK",
        "b40944502cb3c16589681aa0743f73cce8195da042cf60de7c560aaf9fcf4148",
    ),
    (
        "ultra",
        "VT_ROUTER_ULTRA_PACK",
        "5c29b7ab6ea1a0a9843484002d738d33a5ce27e85d10c96b1715be8dfb3cb00e",
    ),
];

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub struct Router {
    root: PathBuf,
    pub rows: Vec<Value>,
}

pub fn router(variable: &str, sha256: &str) -> Option<Router> {
    let Some(path) = std::env::var_os(variable).map(PathBuf::from) else {
        eprintln!("skipped: {variable} not set");
        return None;
    };
    let bytes = std::fs::read(&path).expect("router manifest read failed");
    assert_eq!(
        hex(&digest(&bytes)),
        sha256,
        "{variable} is not the pinned router-100 manifest"
    );
    let rows = String::from_utf8(bytes)
        .expect("router manifest is UTF-8")
        .lines()
        .map(|line| serde_json::from_str(line).expect("router row"))
        .collect::<Vec<Value>>();
    assert_eq!(rows.len(), 100);
    for (id, row) in rows.iter().enumerate() {
        assert_eq!(row["runtime_id"], id);
    }
    Some(Router {
        root: path.parent().expect("router folder").to_path_buf(),
        rows,
    })
}

impl Router {
    /// The clip's samples, after its file bytes match the manifest's
    /// `wav_bytes` and `wav_sha256`.
    pub fn samples(&self, row: &Value) -> Vec<f32> {
        let bytes = std::fs::read(self.root.join(row["file"].as_str().expect("file")))
            .expect("router clip");
        assert!(
            bytes.len() as u64 == row["wav_bytes"].as_u64().expect("wav_bytes")
                && hex(&digest(&bytes)) == row["wav_sha256"].as_str().expect("wav_sha256"),
            "router clip {} does not match its manifest",
            row["runtime_id"]
        );
        let mut wav = hound::WavReader::new(std::io::Cursor::new(bytes)).expect("router WAV");
        let spec = wav.spec();
        assert!(
            spec.channels == 1
                && spec.sample_rate == 16_000
                && spec.bits_per_sample == 32
                && spec.sample_format == hound::SampleFormat::Float
        );
        let samples: Vec<f32> = wav.samples::<f32>().map(Result::unwrap).collect();
        assert_eq!(
            samples.len() as u64,
            row["samples"].as_u64().expect("samples")
        );
        samples
    }
}

/// The pinned pack behind `variable`, loaded with four workers.
pub fn model(name: &str, variable: &str, sha256: &str) -> Option<Model> {
    let Some(path) = std::env::var_os(variable) else {
        eprintln!("skipped: {variable} not set");
        return None;
    };
    let bytes = std::fs::read(path).expect("pack read failed");
    assert_eq!(
        hex(&digest(&bytes)),
        sha256,
        "{variable} is not the pinned {name} pack"
    );
    Some(
        Model::load_compact_w7_cancelable(
            &bytes,
            CompactW7Options {
                max_samples: 16_000 * 60,
                max_workers: 4,
            },
            &|| false,
        )
        .expect("pinned pack load"),
    )
}
