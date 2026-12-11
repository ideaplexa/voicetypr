//! Model-gated: needs the compact packs and the private 100-clip router corpus
//! (`VT_ROUTER_F32` and `VT_ROUTER_S16` point at its two `router.jsonl`
//! files; `VT_ROUTER_V3_PACK` / `VT_ROUTER_ULTRA_PACK` at the packs). Each
//! model whose pack is not given is skipped.

use rust_speech_cpu::{CompactW7Options, Model};
use serde_json::Value;
use std::path::{Path, PathBuf};

const ROUTER_F32_SHA256: &str = "908fec4760880eefb1ebc34fbc8208e525e55a7756c42da05c940c155b74927d";
const ROUTER_S16_SHA256: &str = "e89d7e66007c626b7d8e692e27719f2af2708b4ccdd7a6731a2b300f7e75848b";

/// REF's f32-vs-s16 token disagreement on the same 100 router clips, as
/// (token edits, f32-input tokens). Receipt:
/// ultra-review/fix/ref-router-token-rate.json.
const REF_V3: (usize, usize) = (44, 5383);
const REF_ULTRA: (usize, usize) = (24, 5396);

fn router(variable: &str, sha256: &str) -> Option<(PathBuf, Vec<Value>)> {
    let path = PathBuf::from(std::env::var_os(variable)?);
    let bytes = std::fs::read(&path).expect("router manifest read failed");
    let digest = std::process::Command::new("sha256sum")
        .arg(&path)
        .output()
        .expect("sha256sum");
    assert!(
        String::from_utf8_lossy(&digest.stdout).starts_with(sha256),
        "{variable} is not the pinned router-100 manifest"
    );
    let rows = String::from_utf8(bytes)
        .expect("router manifest is UTF-8")
        .lines()
        .map(|line| serde_json::from_str(line).expect("router row"))
        .collect::<Vec<Value>>();
    assert_eq!(rows.len(), 100);
    Some((path.parent().expect("router folder").to_path_buf(), rows))
}

fn samples(root: &Path, row: &Value) -> Vec<f32> {
    let mut wav = hound::WavReader::open(root.join(row["file"].as_str().expect("file")))
        .expect("router clip");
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

fn edits(a: &[u32], b: &[u32]) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let next = (row[j + 1] + 1)
                .min(row[j] + 1)
                .min(diagonal + usize::from(x != y));
            diagonal = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}

#[test]
#[ignore = "requires the compact packs and the private router-100 corpus"]
fn s16_and_f32_inputs_agree_on_router_tokens_within_reference_rate() {
    let (Some((f32_root, f32_rows)), Some((s16_root, s16_rows))) = (
        router("VT_ROUTER_F32", ROUTER_F32_SHA256),
        router("VT_ROUTER_S16", ROUTER_S16_SHA256),
    ) else {
        eprintln!("router-100 corpus not given; skipped");
        return;
    };
    for (variable, reference) in [
        ("VT_ROUTER_V3_PACK", REF_V3),
        ("VT_ROUTER_ULTRA_PACK", REF_ULTRA),
    ] {
        let Some(pack) = std::env::var_os(variable) else {
            eprintln!("{variable} not given; skipped");
            continue;
        };
        let bytes = std::fs::read(pack).expect("pack read failed");
        let model = Model::load_compact_w7_cancelable(
            &bytes,
            CompactW7Options {
                max_samples: 16_000 * 60,
                max_workers: 4,
            },
            &|| false,
        )
        .expect("pinned pack load");
        drop(bytes);
        let (mut changed, mut tokens) = (0, 0);
        for (a, b) in f32_rows.iter().zip(&s16_rows) {
            assert_eq!(a["runtime_id"], b["runtime_id"]);
            let f = model
                .transcribe_compact(&samples(&f32_root, a), &|| false)
                .unwrap();
            let s = model
                .transcribe_compact(&samples(&s16_root, b), &|| false)
                .unwrap();
            changed += edits(&f.tokens, &s.tokens);
            tokens += f.tokens.len();
        }
        eprintln!(
            "{variable}: own {changed}/{tokens} token edits, REF {}/{}",
            reference.0, reference.1
        );
        assert!(
            changed * reference.1 <= reference.0 * tokens,
            "{variable}: f32-vs-s16 token disagreement {changed}/{tokens} exceeds REF {}/{}",
            reference.0,
            reference.1
        );
    }
}
