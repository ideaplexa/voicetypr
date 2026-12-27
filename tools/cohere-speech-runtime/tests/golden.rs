//! Exact-output contract for the Nano runtime, on Metal and on CPU. Needs the side-loaded
//! model and the public FLEURS clips, so it is ignored by default:
//!
//! VT_NANO_MODEL=<dir with nano-decoder-q4.gguf and drafter-v1/> \
//! VT_NANO_CLIPS=<frozen-en-ja-100 dir> \
//! cargo test --release --features metal --test golden -- --ignored
//!
//! `--features cpu` (or VT_COHERE_BACKEND=cpu) runs the same golden ids on the
//! CPU backend, which has no spec path.
//!
//! VT_NANO_GOLDEN_BLESS=1 rewrites tests/golden/nano-q4.json (never in CI).

use cohere_speech_runtime::{Decode, Runtime};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU32;

struct Clip {
    name: &'static str,
    language: &'static str,
    parts: &'static [(&'static str, &'static str)],
}

const CLIPS: [Clip; 3] = [
    Clip {
        name: "en-12.6s",
        language: "en",
        parts: &[(
            "en_us/12741024238657315067.f32le",
            "6fabcdd61b4ba425455095c468f543732a1d9cb764d20f8e35aeb69b84af9e05",
        )],
    },
    Clip {
        name: "ja-22.6s",
        language: "ja",
        parts: &[(
            "ja_jp/17808260654685775088.f32le",
            "36e1a9d23ff7decffa3029b185ef8ddb22a8523f4957f3fea3a36d263b209355",
        )],
    },
    Clip {
        name: "en-32.2s-joined",
        language: "en",
        parts: &[
            (
                "en_us/1722118868151836971.f32le",
                "7a40ee0fed0cdc46049d9abcffb2f2fbfae65303834733d019910a3a1db54e58",
            ),
            (
                "en_us/12741024238657315067.f32le",
                "6fabcdd61b4ba425455095c468f543732a1d9cb764d20f8e35aeb69b84af9e05",
            ),
        ],
    },
];

fn hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn pcm(root: &Path, clip: &Clip) -> Vec<f32> {
    let mut samples = Vec::new();
    for (path, sha) in clip.parts {
        let bytes = std::fs::read(root.join(path)).expect("clip");
        assert_eq!(hex(&bytes), *sha, "{} input changed", clip.name);
        samples.extend(
            bytes
                .chunks_exact(4)
                .map(|v| f32::from_le_bytes([v[0], v[1], v[2], v[3]])),
        );
    }
    samples
}

fn feature_hash(data: &[f32]) -> String {
    let bytes: Vec<u8> = data.iter().flat_map(|v| v.to_le_bytes()).collect();
    hex(&bytes)
}

#[test]
#[ignore = "needs the side-loaded Nano model and FLEURS clips"]
fn pinned_features_give_golden_token_ids_in_spec_and_plain_decode() {
    let model = PathBuf::from(std::env::var_os("VT_NANO_MODEL").expect("VT_NANO_MODEL"));
    let clips = PathBuf::from(std::env::var_os("VT_NANO_CLIPS").expect("VT_NANO_CLIPS"));
    let golden_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/nano-q4.json");
    let head_w = model.join("drafter-v1/ctc_head_w_f16_16385x1024.bin");
    let head_b = model.join("drafter-v1/ctc_head_b_f32_16385.bin");
    let mut runtime = Runtime::load(
        &model.join("nano-decoder-q4.gguf"),
        Some((head_w.as_path(), head_b.as_path())),
    )
    .expect("load");
    let metal = cohere_speech_runtime::backend() == Some("metal");
    assert_eq!(runtime.spec(), metal, "the CTC head loads on Metal only");
    let mut produced = Vec::new();
    for clip in &CLIPS {
        let samples = pcm(&clips, clip);
        let features = runtime.features(&samples).expect("features");
        let prompt = runtime.prompt(clip.language).expect("prompt");
        let cancel = AtomicU32::new(0);
        let (plain, _) = runtime
            .decode(&features, &prompt, Decode::Plain, &cancel, &mut || {})
            .expect("plain decode");
        for _ in 0..2 {
            let (spec, stats) = runtime
                .decode(&features, &prompt, Decode::Auto, &cancel, &mut || {})
                .expect("spec decode");
            assert_eq!(stats.spec, u32::from(metal));
            assert_eq!(spec, plain, "{}: spec-v1 differs from greedy N8", clip.name);
        }
        produced.push(json!({
            "clip": clip.name,
            "language": clip.language,
            "frames": features.frames,
            "valid": features.valid,
            "features_sha256": feature_hash(&features.data),
            "tokens": plain,
        }));
    }
    let produced = Value::Array(produced);
    if std::env::var_os("VT_NANO_GOLDEN_BLESS").is_some() {
        std::fs::create_dir_all(golden_path.parent().unwrap()).unwrap();
        std::fs::write(
            &golden_path,
            serde_json::to_string_pretty(&produced).unwrap() + "\n",
        )
        .unwrap();
        return;
    }
    let golden: Value =
        serde_json::from_slice(&std::fs::read(&golden_path).expect("golden file")).unwrap();
    assert_eq!(produced, golden);
}

/// Cached and rebuild-per-pass verifier records are byte identical for
/// k = 1..4 on both sides of every span bucket (positions 6 to 400).
#[test]
#[ignore = "needs the side-loaded Nano model and FLEURS clips"]
fn cached_verifier_records_match_rebuilt_ones() {
    if cohere_speech_runtime::backend() != Some("metal") {
        return; // The verifier is Metal kernels.
    }
    let model = PathBuf::from(std::env::var_os("VT_NANO_MODEL").expect("VT_NANO_MODEL"));
    let clips = PathBuf::from(std::env::var_os("VT_NANO_CLIPS").expect("VT_NANO_CLIPS"));
    let mut runtime = Runtime::load(&model.join("nano-decoder-q4.gguf"), None).expect("load");
    for clip in &CLIPS {
        let samples = pcm(&clips, clip);
        let features = runtime.features(&samples).expect("features");
        let prompt = runtime.prompt(clip.language).expect("prompt");
        // 12 positions x (1 + 2 + 3 + 4) records x 2 cached passes.
        assert_eq!(
            runtime.verify_parity(&features, &prompt),
            Ok(240),
            "{}",
            clip.name
        );
    }
}
