//! Model-gated strict parity: every decoded step of the 100 router clips, for
//! each model and input, must hash to the committed reference in
//! `router100-step-hashes.txt`. Needs `VT_ROUTER_F32` and `VT_ROUTER_S16` (the
//! router-100 `router.jsonl` files) and `VT_ROUTER_V3_PACK` /
//! `VT_ROUTER_ULTRA_PACK`; each model whose pack is not given is skipped. Run
//! with `--features test-fixtures`.
//!
//! The hash is SHA-256 over one line per clip in runtime-id order:
//! `[runtime_id,[tokens],[[frame,token,token_runner_up,duration,duration_runner_up,advanced_frames,forced_symbol_limit,token_margin_bits,duration_margin_bits],...]]\n`
//! with margins as their f32 bit patterns.
#![cfg(feature = "test-fixtures")]

use rust_speech_cpu::{test_fixtures::digest, CompactW7Options, Model};
use serde_json::Value;
use std::path::{Path, PathBuf};

const HASHES: &str = include_str!("router100-step-hashes.txt");
const ROUTERS: [(&str, &str, &str); 2] = [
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

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn pinned(model: &str, key: &str) -> &'static str {
    HASHES
        .lines()
        .filter(|line| !line.starts_with('#'))
        .find_map(|line| match line.split(' ').collect::<Vec<_>>()[..] {
            [m, k, hash] if m == model && k == key => Some(hash),
            _ => None,
        })
        .expect("pinned hash")
}

fn router(variable: &str, sha256: &str) -> Option<(PathBuf, Vec<Value>)> {
    let path = PathBuf::from(std::env::var_os(variable)?);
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

fn join<T: ToString>(values: impl IntoIterator<Item = T>) -> String {
    values
        .into_iter()
        .map(|v| v.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

fn assert_router_steps_match_reference(model: &str, variable: &str) {
    let Some(pack) = std::env::var_os(variable) else {
        eprintln!("{variable} not given; skipped");
        return;
    };
    let bytes = std::fs::read(pack).expect("pack read failed");
    assert_eq!(
        hex(&digest(&bytes)),
        pinned(model, "pack"),
        "{variable} is not the pinned pack"
    );
    let loaded = Model::load_compact_w7_cancelable(
        &bytes,
        CompactW7Options {
            max_samples: 16_000 * 60,
            max_workers: 4,
        },
        &|| false,
    )
    .expect("pinned pack load");
    drop(bytes);
    for (input, router_variable, router_sha) in ROUTERS {
        let Some((root, rows)) = router(router_variable, router_sha) else {
            eprintln!("{router_variable} not given; skipped");
            continue;
        };
        let mut canonical = String::new();
        for (id, row) in rows.iter().enumerate() {
            assert_eq!(row["runtime_id"], id);
            let output = loaded
                .transcribe_compact(&samples(&root, row), &|| false)
                .unwrap();
            let steps = output.steps.iter().map(|s| {
                format!(
                    "[{}]",
                    join([
                        s.frame,
                        s.token,
                        s.token_runner_up,
                        s.duration,
                        s.duration_runner_up,
                        s.advanced_frames,
                        s.forced_symbol_limit,
                        s.token_margin.to_bits(),
                        s.duration_margin.to_bits(),
                    ])
                )
            });
            canonical += &format!("[{id},[{}],[{}]]\n", join(&output.tokens), join(steps));
        }
        let actual = hex(&digest(canonical.as_bytes()));
        eprintln!("{model} {input}: {actual}");
        assert_eq!(
            actual,
            pinned(model, input),
            "{model} {input} router-100 steps changed"
        );
    }
}

#[test]
#[ignore = "requires the V3 compact pack and the private router-100 corpus"]
fn own_v3_router_steps_match_reference() {
    assert_router_steps_match_reference("v3", "VT_ROUTER_V3_PACK");
}

#[test]
#[ignore = "requires the Ultra compact pack and the private router-100 corpus"]
fn own_ultra_router_steps_match_reference() {
    assert_router_steps_match_reference("ultra", "VT_ROUTER_ULTRA_PACK");
}
