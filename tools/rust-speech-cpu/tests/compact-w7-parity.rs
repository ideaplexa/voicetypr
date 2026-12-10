#![cfg(feature = "affine-bench")]

use serde_json::Value;
use std::io::{BufRead, BufReader};

fn rows(variable: &str) -> impl Iterator<Item = Value> {
    let path = std::env::var_os(variable).expect("private parity rows required");
    BufReader::new(std::fs::File::open(path).expect("could not read private parity rows"))
        .lines()
        .map(|line| {
            serde_json::from_str(&line.expect("parity row read failed"))
                .expect("invalid parity row")
        })
}

fn decoded_bits_equal(a: &Value, b: &Value) -> bool {
    let Some(a) = a.as_array() else { return false };
    let Some(b) = b.as_array() else { return false };
    a.len() == b.len()
        && a.iter().zip(b).all(|(a, b)| {
            let (Some(a), Some(b)) = (a.as_object(), b.as_object()) else {
                return false;
            };
            a.len() == b.len()
                && a.iter().all(|(key, value)| {
                    let Some(other) = b.get(key) else {
                        return false;
                    };
                    if key.ends_with("_margin") {
                        let (Some(a), Some(b)) = (value.as_f64(), other.as_f64()) else {
                            return false;
                        };
                        (a as f32).to_bits() == (b as f32).to_bits()
                    } else {
                        value == other
                    }
                })
        })
}

#[test]
#[ignore = "requires matching private validated benchmark and compact parity runs"]
fn own_v3_compact_bundle_matches_bench_bits() {
    const ID: &[&str] = &[
        "runtime_id",
        "clip_id",
        "language",
        "samples",
        "pcm_sha256",
        "semantics",
        "generation",
        "threads",
        "backend",
        "frontend",
        "math_policy",
        "affine_kernel",
        "w7_table_sha256",
    ];
    let mut baseline = rows("VT_COMPACT_W7_BENCH_ROWS");
    let mut compact = rows("VT_COMPACT_W7_ROWS");
    for generation in 1..=100 {
        let a = baseline.next().expect("benchmark rows incomplete");
        let b = compact.next().expect("compact rows incomplete");
        assert!(
            ID.iter()
                .all(|&key| a.get(key).is_some() && a[key] == b[key]),
            "parity identity mismatch at row {generation}"
        );
        assert!(
            a["generation"] == generation
                && a["precision"] == "rowq8"
                && a["replay_policy"] == "w7"
                && a["replay_pointwise"] == true
                && a["model_sha256"]
                    == "c909799d578c3840bf2ec160bde26641a658d912e80ece2f85d6bb25b8b7dd93"
                && a["affine_kernel"] == "avx2-vpmaddubsw-k4"
                && a["w7_table_sha256"] == rust_speech_cpu::COMPACT_W7_TABLE_SHA
                && b["precision"] == "compact-w7"
                && b["model_sha256"] == rust_speech_cpu::COMPACT_W7_SHA
                && b["replay_policy"] == "w7"
                && b["replay_pointwise"] == true,
            "parity policy mismatch"
        );
        assert!(
            a["tokens"].is_array()
                && a["text"].is_string()
                && a["tokens"] == b["tokens"]
                && a["text"] == b["text"]
                && decoded_bits_equal(&a["steps"], &b["steps"]),
            "parity output mismatch at row {generation}"
        );
    }
    assert!(
        baseline.next().is_none() && compact.next().is_none(),
        "extra parity rows"
    );
}
