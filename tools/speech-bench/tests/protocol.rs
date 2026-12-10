//! The schedule, strictness and rows contract, with stand-in engines and a
//! generated tone corpus (no speech; no accuracy claim is made from it).

use sha2::{Digest, Sha256};
use speech_bench::{
    corpus::{self, hex},
    engine::{own_strict, ChunkOutput, Engine},
    failure::{Failure, Result, STRICT_ORT},
    output::Rows,
    protocol::{run, Plan},
};
use std::{
    cell::Cell,
    path::{Path, PathBuf},
    process::Command,
};

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("speech-bench-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("audio")).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write_clip(dir: &Path, id: u32, seconds: f32) -> String {
    let samples: Vec<f32> = (0..(seconds * 16_000.0) as usize)
        .map(|i| 0.2 * (i as f32 * 0.05 + id as f32).sin())
        .collect();
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 16_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(dir.join(format!("audio/{id}.wav")), spec).unwrap();
    let mut h = Sha256::new();
    h.update(b"pcm-f32le-16000-mono-v1\0");
    for s in &samples {
        w.write_sample(*s).unwrap();
        h.update(s.to_le_bytes());
    }
    w.finalize().unwrap();
    serde_json::json!({ "runtime_id": id, "clip_id": format!("c{id}"), "language": "en", "file": format!("audio/{id}.wav"),
        "samples": samples.len(), "pcm_sha256": hex(&h.finalize()) }).to_string()
}

fn corpus_files(dir: &Path) -> (PathBuf, String, PathBuf, String) {
    let lengths = [1.0f32, 2.5, 35.0, 0.5];
    let manifest: Vec<String> = lengths
        .iter()
        .enumerate()
        .map(|(i, s)| write_clip(dir, i as u32 + 10, *s))
        .collect();
    let refs: Vec<String> = (0..lengths.len())
        .map(|i| serde_json::json!({ "id": i as u32 + 10, "lang": "en", "file": format!("{}.wav", i + 10), "reference": "alpha beta gamma" }).to_string())
        .collect();
    let (m, r) = (dir.join("router.jsonl"), dir.join("refs.jsonl"));
    std::fs::write(&m, manifest.join("\n") + "\n").unwrap();
    std::fs::write(&r, refs.join("\n") + "\n").unwrap();
    let sha = |p: &Path| corpus::file_sha256(p).unwrap().1;
    (m.clone(), sha(&m), r.clone(), sha(&r))
}

struct Fake {
    text: &'static str,
    calls: Cell<u32>,
    diverge_on_call: Option<u32>,
}

impl Engine for Fake {
    fn chunk(&mut self, samples: &[f32]) -> Result<ChunkOutput> {
        let call = self.calls.get() + 1;
        self.calls.set(call);
        let mut text = self.text.to_owned();
        if self.diverge_on_call == Some(call) {
            text.push_str(" drift");
        }
        let tokens = [samples.len() as u32];
        Ok(ChunkOutput {
            strict: own_strict(&tokens, std::iter::empty(), &text),
            text,
            stage_ns: [1, 2, 3],
        })
    }
}

fn fake(text: &'static str) -> Fake {
    Fake {
        text,
        calls: Cell::new(0),
        diverge_on_call: None,
    }
}

#[test]
fn interleaves_balances_order_and_closes_with_a_footer() {
    let scratch = Scratch::new("ok");
    let (m, ms, r, rs) = corpus_files(&scratch.0);
    let corpus = corpus::load(&m, &ms, &r, &rs).unwrap();
    assert_eq!(corpus.words(), 12);
    let out = scratch.0.join("rows.jsonl");
    let mut rows = Rows::create(&out).unwrap();
    assert!(Rows::create(&out).is_err(), "never overwrites rows");
    let (mut own, mut ort) = (fake("Alpha, beta gamma."), fake("alpha beta delta"));
    let mut cal_values = [
        1000u64, 1010, 990, 1200, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000,
        1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000,
    ]
    .into_iter();
    let mut calibrate = || Ok(cal_values.next().unwrap());
    let mut seen = Vec::new();
    let pairs = run(
        &corpus,
        &mut own,
        &mut ort,
        Plan {
            warmup: 2,
            repeats: 3,
        },
        &mut calibrate,
        &mut rows,
        &mut |d, t| seen.push((d, t)),
    )
    .unwrap();
    rows.finish(pairs).unwrap();
    assert_eq!(pairs, 12);
    assert_eq!(seen.last(), Some(&(12, 12)));
    // 35 s clip is cut by the incumbent chunking into two chunks for both arms.
    assert_eq!(own.calls.get(), 2 + 3 * 5);
    assert_eq!(ort.calls.get(), own.calls.get());

    let text = std::fs::read_to_string(&out).unwrap();
    assert!(
        !text.contains("alpha")
            && !text.contains("audio/")
            && !text.contains("\"c10\"")
            && !text.contains(".wav"),
        "no text, paths or clip ids"
    );
    let lines: Vec<serde_json::Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let pair_rows: Vec<_> = lines.iter().filter(|l| l["kind"] == "pair").collect();
    assert_eq!(
        pair_rows[0]["calibration_ns"],
        serde_json::json!([1000, 1010, 990])
    );
    assert_eq!(
        pair_rows[1]["calibration_ns"],
        serde_json::json!([990, 1200, 1000])
    );
    assert_eq!(
        pair_rows.iter().filter(|r| r["own_first"] == true).count(),
        6
    );
    for row in &pair_rows {
        let (c, rep) = (
            row["clip"].as_u64().unwrap(),
            row["repeat"].as_u64().unwrap(),
        );
        assert_eq!(row["own_first"], (c + rep) % 2 == 0);
        // The two-chunk clip repeats each fake text once more (three extra words).
        let extra = if c == 2 { 3 } else { 0 };
        assert_eq!(row["own"]["errors"], extra);
        assert_eq!(row["ort"]["errors"], 1 + extra);
    }
    let footer = lines.last().unwrap();
    let body = &text[..text.len() - text.lines().last().unwrap().len() - 1];
    assert_eq!(
        footer["sha256_before"],
        hex(&Sha256::digest(body.as_bytes()))
    );

    if Command::new("python3").arg("--version").output().is_ok() {
        let score = Path::new(env!("CARGO_MANIFEST_DIR")).join("score.py");
        let mut header = serde_json::json!({ "kind": "run", "schema": "speech-bench/rows/v1", "threads": 4,
            "calibration": { "baseline_median_ns": 1000, "tolerance": 0.05 }, "plan": { "warmup": 2, "repeats": 3 },
            "corpus": { "clips": 4, "words": 12, "manifest_sha256": "m", "references_sha256": "r" },
            "host": {"cpu": "fixture"}, "target": {"os": "linux", "arch": "aarch64"},
            "harness": {"source_commit": "fixture"},
            "own": {"math": "reference", "backend": "Scalar", "pack_sha256": "fixture", "placement": "neutral"},
            "ort": {"placement": "os-default"} });
        let with_header = scratch.0.join("with-header.jsonl");
        let reference = scratch.0.join("reference.jsonl");
        let write = |path, header: &serde_json::Value| {
            let mut full = header.to_string() + "\n" + body;
            let digest = hex(&Sha256::digest(full.as_bytes()));
            full.push_str(&serde_json::json!({ "kind": "end", "pairs": 12, "lines_before": full.lines().count(), "sha256_before": digest }).to_string());
            full.push('\n');
            std::fs::write(path, full).unwrap();
        };
        write(&reference, &header);
        header["own"]["math"] = serde_json::json!("fast");
        header["own"]["backend"] = serde_json::json!("NeonDotprod");
        write(&with_header, &header);
        let output = Command::new("python3")
            .args(["-I", "-B"])
            .arg(&score)
            .arg(&with_header)
            .arg("--require-exact-reference")
            .args([
                "--min-accepted",
                "0.5",
                "--bootstrap",
                "1000",
                "--reference-rows",
            ])
            .arg(&reference)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let summary: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(summary["pairs"]["total"], 12);
        assert_eq!(
            summary["pairs"]["accepted"], 11,
            "the 1200 ns middle calibration rejects pair 1 only"
        );
        assert_eq!(summary["quality"]["own"]["errors"], 3);
        assert_eq!(summary["quality"]["ort"]["errors"], 7);
        assert_eq!(summary["quality"]["bootstrap"], "language-stratified");
        assert_eq!(summary["quality"]["max_clip_excess_vs_reference"], 0);
        assert_eq!(summary["quality"]["passes_quality_gate"], true);
        assert_eq!(summary["placement_parity"], true);
        assert_eq!(summary["speed"]["clips"], 4);
        assert_eq!(summary["verdict"], "SCORED");
        let rejected = Command::new("python3")
            .args(["-I", "-B"])
            .arg(&score)
            .arg(&reference)
            .arg("--reference-rows")
            .arg(&reference)
            .args(["--bootstrap", "1000"])
            .output()
            .unwrap();
        assert!(!rejected.status.success());
        assert_eq!(
            String::from_utf8_lossy(&rejected.stderr).trim(),
            "REFERENCE_SELF"
        );
    }
}

#[test]
fn a_repeat_that_differs_stops_the_run() {
    let scratch = Scratch::new("strict");
    let (m, ms, r, rs) = corpus_files(&scratch.0);
    let corpus = corpus::load(&m, &ms, &r, &rs).unwrap();
    let mut rows = Rows::create(&scratch.0.join("rows.jsonl")).unwrap();
    let mut own = fake("a");
    let mut ort = Fake {
        diverge_on_call: Some(9),
        ..fake("b")
    };
    let error = run(
        &corpus,
        &mut own,
        &mut ort,
        Plan {
            warmup: 1,
            repeats: 2,
        },
        &mut || Ok(1),
        &mut rows,
        &mut |_, _| {},
    );
    assert_eq!(error.err(), Some(STRICT_ORT));
}

#[test]
fn corpus_pins_are_enforced() {
    let scratch = Scratch::new("pins");
    let (m, ms, r, rs) = corpus_files(&scratch.0);
    let wrong = "0".repeat(64);
    assert_eq!(corpus::load(&m, &wrong, &r, &rs).err(), Some(Failure(3002)));
    assert_eq!(corpus::load(&m, &ms, &r, &wrong).err(), Some(Failure(3003)));
    let mut wav = std::fs::read(scratch.0.join("audio/10.wav")).unwrap();
    let last = wav.len() - 1;
    wav[last] ^= 1;
    std::fs::write(scratch.0.join("audio/10.wav"), wav).unwrap();
    assert_eq!(corpus::load(&m, &ms, &r, &rs).err(), Some(Failure(3005)));
}
