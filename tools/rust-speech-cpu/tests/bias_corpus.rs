//! Corpus gates for vocabulary biasing (MOI-1657). They need private artefacts
//! that never enter Git: set RUST_SPEECH_BIAS_DIR to a folder holding
//! \`compact.bin\` (the pinned W7 pack) and \`bias-corpus.tsv\` / \`router.tsv\`
//! (set, id, lang, wav relative to the folder, reference, targets, distractors;
//! word lists separated by \`|\`). Run with
//! \`cargo test --release --features test-fixtures --test bias_corpus -- --ignored --test-threads 1\`.
//! The tests print counts and timings only, never words, text or paths.
#![cfg(feature = "test-fixtures")]

use rust_speech_cpu::{BiasOptions, CompactOutput, CompactW7Options, Model, COMPACT_W7_SHA};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Instant;

struct Clip {
    set: String,
    wav: PathBuf,
    reference: String,
    targets: Vec<String>,
    distractors: Vec<String>,
}

fn root() -> PathBuf {
    PathBuf::from(std::env::var_os("RUST_SPEECH_BIAS_DIR").expect("RUST_SPEECH_BIAS_DIR"))
}

fn model() -> &'static Model {
    static MODEL: OnceLock<Model> = OnceLock::new();
    MODEL.get_or_init(|| {
        let bytes = std::fs::read(root().join("compact.bin")).expect("pack");
        let model = Model::load_compact_w7(
            &bytes,
            CompactW7Options {
                max_workers: 4,
                ..Default::default()
            },
        )
        .expect("load");
        let _ = COMPACT_W7_SHA;
        model
    })
}

fn clips(file: &str) -> Vec<Clip> {
    let base = root();
    std::fs::read_to_string(base.join(file))
        .expect("corpus")
        .lines()
        .map(|line| {
            let f: Vec<&str> = line.split('\t').collect();
            let list = |s: &str| -> Vec<String> {
                s.split('|')
                    .filter(|w| !w.is_empty())
                    .map(str::to_owned)
                    .collect()
            };
            Clip {
                set: f[0].to_owned(),
                wav: base.join(f[3]),
                reference: f[4].to_owned(),
                targets: list(f[5]),
                distractors: list(f[6]),
            }
        })
        .collect()
}

fn wav(path: &Path) -> Vec<f32> {
    let bytes = std::fs::read(path).expect("wav");
    assert_eq!(&bytes[..4], b"RIFF");
    let (mut at, mut format, mut bits) = (12, 0u16, 0u16);
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let size = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
        let body = &bytes[at + 8..at + 8 + size];
        if id == b"fmt " {
            format = u16::from_le_bytes([body[0], body[1]]);
            assert_eq!(u16::from_le_bytes([body[2], body[3]]), 1);
            assert_eq!(u32::from_le_bytes(body[4..8].try_into().unwrap()), 16_000);
            bits = u16::from_le_bytes([body[14], body[15]]);
        } else if id == b"data" {
            return match (format, bits) {
                (1, 16) => body
                    .chunks_exact(2)
                    .map(|c| f32::from(i16::from_le_bytes([c[0], c[1]])) / 32768.0)
                    .collect(),
                (3, 32) => body
                    .chunks_exact(4)
                    .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
                    .collect(),
                _ => panic!("unsupported wav"),
            };
        }
        at += 8 + size + (size & 1);
    }
    panic!("no data chunk")
}

fn options() -> BiasOptions {
    BiasOptions::default()
}

fn norm(text: &str) -> Vec<String> {
    text.to_lowercase()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '\'' {
                c
            } else {
                ' '
            }
        })
        .collect::<String>()
        .replace('\'', "")
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

#[derive(Default, Clone, Copy)]
struct Counts {
    target_errors: u32,
    targets: u32,
    other_errors: u32,
    others: u32,
}

/// Aligns hypothesis to reference and splits errors between the clip's target
/// words and every other word. An inserted target word counts against the
/// targets; any other insertion (a distractor included) against the rest.
fn counts(reference: &str, hypothesis: &str, targets: &[String]) -> Counts {
    let (r, h) = (norm(reference), norm(hypothesis));
    let t: std::collections::HashSet<String> = targets.iter().flat_map(|w| norm(w)).collect();
    let (n, m) = (r.len(), h.len());
    let mut d = vec![vec![0u32; m + 1]; n + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i as u32;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j as u32;
    }
    for i in 1..=n {
        for j in 1..=m {
            d[i][j] = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + u32::from(r[i - 1] != h[j - 1]));
        }
    }
    let mut c = Counts::default();
    let (mut i, mut j) = (n, m);
    while i > 0 || j > 0 {
        if i > 0 && j > 0 && d[i][j] == d[i - 1][j - 1] + u32::from(r[i - 1] != h[j - 1]) {
            let wrong = u32::from(r[i - 1] != h[j - 1]);
            if t.contains(&r[i - 1]) {
                c.targets += 1;
                c.target_errors += wrong;
            } else {
                c.others += 1;
                c.other_errors += wrong;
            }
            i -= 1;
            j -= 1;
        } else if i > 0 && d[i][j] == d[i - 1][j] + 1 {
            if t.contains(&r[i - 1]) {
                c.targets += 1;
                c.target_errors += 1;
            } else {
                c.others += 1;
                c.other_errors += 1;
            }
            i -= 1;
        } else {
            if t.contains(&h[j - 1]) {
                c.target_errors += 1;
            } else {
                c.other_errors += 1;
            }
            j -= 1;
        }
    }
    c
}

fn decode(
    encoded: &rust_speech_cpu::test_fixtures::EncodedFixture,
    words: Option<&[String]>,
) -> CompactOutput {
    let model = model();
    match words {
        None => model.decode_fixture(encoded, None).unwrap().0,
        Some(words) => {
            let vocabulary = model.vocabulary(words);
            model
                .decode_fixture(encoded, Some((&vocabulary, options())))
                .unwrap()
                .0
        }
    }
}

/// Paired (plain, biased) counts per clip for one list choice.
fn paired(clips: &[Clip], list: impl Fn(&Clip) -> Vec<String>) -> Vec<(Counts, Counts)> {
    clips
        .iter()
        .map(|clip| {
            let encoded = model().encode_fixture(&wav(&clip.wav)).unwrap();
            let plain = decode(&encoded, None);
            let biased = decode(&encoded, Some(&list(clip)));
            (
                counts(&clip.reference, &plain.text, &clip.targets),
                counts(&clip.reference, &biased.text, &clip.targets),
            )
        })
        .collect()
}

/// 95% paired bootstrap interval of the change in non-target WER, in points.
fn other_delta_interval(pairs: &[(Counts, Counts)]) -> (f64, f64, f64) {
    let delta = |sample: &mut dyn Iterator<Item = usize>| {
        let (mut base, mut biased, mut words) = (0i64, 0i64, 0i64);
        for k in sample {
            base += i64::from(pairs[k].0.other_errors);
            biased += i64::from(pairs[k].1.other_errors);
            words += i64::from(pairs[k].0.others);
        }
        100.0 * (biased - base) as f64 / words.max(1) as f64
    };
    let point = delta(&mut (0..pairs.len()));
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut samples: Vec<f64> = (0..10_000)
        .map(|_| delta(&mut (0..pairs.len()).map(|_| (next() % pairs.len() as u64) as usize)))
        .collect();
    samples.sort_by(f64::total_cmp);
    (point, samples[249], samples[9_749])
}

#[test]
#[ignore = "needs RUST_SPEECH_BIAS_DIR"]
fn bias_empty_list_is_bit_identical_to_greedy() {
    let model = model();
    let empty = model.vocabulary::<&str>(&[]);
    let clips = clips("router.tsv");
    assert_eq!(clips.len(), 100);
    let mut identical = 0;
    for clip in &clips {
        let samples = wav(&clip.wav);
        let plain = model.transcribe_compact(&samples, &|| false).unwrap();
        let (biased, stats) = model
            .transcribe_compact_biased(&samples, &empty, options(), &|| false)
            .unwrap();
        let (data, frames, valid) =
            Model::encoder_output_fixture(&model.encode_fixture(&samples).unwrap());
        let (external, external_stats) = model
            .decode_encoder_output_biased(data, frames, valid, &empty, options(), &|| false)
            .unwrap();
        identical += usize::from(
            [&biased, &external].iter().all(|b| {
                plain.text == b.text
                    && plain.tokens == b.tokens
                    && plain.timestamps == b.timestamps
                    && plain.words == b.words
                    && plain.steps == b.steps
            }) && stats == Default::default()
                && external_stats == Default::default(),
        );
    }
    println!("identical {identical}/{}", clips.len());
    assert_eq!(identical, clips.len());
}

#[test]
#[ignore = "needs RUST_SPEECH_BIAS_DIR"]
fn bias_recovers_hard_words() {
    let clips: Vec<Clip> = clips("bias-corpus.tsv")
        .into_iter()
        .filter(|c| c.set.starts_with("en-eval"))
        .collect();
    assert!(clips.len() >= 100);
    let pairs = paired(&clips, |c| {
        c.targets.iter().chain(&c.distractors).cloned().collect()
    });
    let base: u32 = pairs.iter().map(|p| p.0.target_errors).sum();
    let biased: u32 = pairs.iter().map(|p| p.1.target_errors).sum();
    let words: u32 = pairs.iter().map(|p| p.0.targets).sum();
    let cut = 100.0 * f64::from(base - biased.min(base)) / f64::from(base.max(1));
    println!(
        "clips {} target words {words} errors {base} -> {biased} cut {cut:.1}%",
        clips.len()
    );
    assert!(biased < base && cut >= 35.0);
}

#[test]
#[ignore = "needs RUST_SPEECH_BIAS_DIR"]
fn bias_does_not_hurt_other_words() {
    for (file, prefix) in [("bias-corpus.tsv", "en-eval"), ("router.tsv", "")] {
        let clips: Vec<Clip> = clips(file)
            .into_iter()
            .filter(|c| c.set.starts_with(prefix))
            .collect();
        let pairs = paired(&clips, |c| c.distractors.clone());
        assert!(clips.iter().all(|c| c.distractors.len() == 500));
        let (point, low, high) = other_delta_interval(&pairs);
        let errors: (u32, u32) = pairs.iter().fold((0, 0), |a, p| {
            (a.0 + p.0.other_errors, a.1 + p.1.other_errors)
        });
        println!(
            "{file}: clips {} other-word errors {} -> {} delta {point:.3} pts, 95% [{low:.3}, {high:.3}]",
            clips.len(),
            errors.0,
            errors.1
        );
        assert!(high <= 0.15);
    }
}

#[test]
#[ignore = "needs RUST_SPEECH_BIAS_DIR"]
fn bias_cost() {
    cost_of("targets+500", &|c| {
        c.targets.iter().chain(&c.distractors).cloned().collect()
    });
    cost_of("500 absent", &|c| c.distractors.clone());
}

const COST_ROUNDS: usize = 9;

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

fn cost_of(name: &str, list: &dyn Fn(&Clip) -> Vec<String>) {
    let clips: Vec<Clip> = clips("bias-corpus.tsv")
        .into_iter()
        .filter(|c| c.set.starts_with("en-eval"))
        .collect();
    let model = model();
    let mut added = Vec::new();
    let mut plain_ms = Vec::new();
    let mut compile_ms = Vec::new();
    for clip in &clips {
        let words = list(clip);
        let encoded = model.encode_fixture(&wav(&clip.wav)).unwrap();
        let start = Instant::now();
        let vocabulary = model.vocabulary(&words);
        compile_ms.push(start.elapsed().as_secs_f64() * 1e3);
        assert!(vocabulary.len() >= 500);
        let plain = || model.decode_fixture(&encoded, None).unwrap().0.stage_ns[2] as f64 / 1e6;
        let biased = || {
            model
                .decode_fixture(&encoded, Some((&vocabulary, options())))
                .unwrap()
                .0
                .stage_ns[2] as f64
                / 1e6
        };
        let (mut a, mut d) = (Vec::new(), Vec::new());
        for round in 0..COST_ROUNDS {
            let (p, b) = if round % 2 == 0 {
                let p = plain();
                (p, biased())
            } else {
                let b = biased();
                (plain(), b)
            };
            a.push(p);
            d.push(b - p);
        }
        plain_ms.push(median(&mut a));
        added.push(median(&mut d));
    }
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
    let mut sorted = added.clone();
    sorted.sort_by(f64::total_cmp);
    let ratio = (mean(&plain_ms) + mean(&added)) / mean(&plain_ms);
    println!(
        "{name}: clips {} rounds {COST_ROUNDS}; plain decoder median {:.2} ms mean; paired added median {:.2} ms mean, p50 {:.2}, p95 {:.2}, max {:.2}; ratio {:.3}; compile {:.2} ms mean",
        clips.len(),
        mean(&plain_ms),
        mean(&added),
        sorted[sorted.len() / 2],
        sorted[sorted.len() * 95 / 100],
        sorted[sorted.len() - 1],
        ratio,
        mean(&compile_ms)
    );
    assert!(ratio <= 1.15, "biased / plain decoder {ratio:.3} > 1.15");
}

#[test]
#[ignore = "needs RUST_SPEECH_BIAS_DIR"]
fn bias_never_logs_words() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut scanned = 0;
    for file in [
        "api.rs",
        "bias.rs",
        "text.rs",
        "parakeet.rs",
        "parakeet/biased.rs",
    ] {
        let text = std::fs::read_to_string(src.join(file)).unwrap();
        let runtime = text.split("#[cfg(test)]\nmod tests").next().unwrap();
        for needle in [
            "print!(",
            "println!",
            "eprint",
            "dbg!(",
            "log::",
            "tracing::",
            "stdout",
            "stderr",
        ] {
            assert!(!runtime.contains(needle), "output call on the bias path");
        }
        scanned += 1;
    }
    let model = model();
    let clip = clips("bias-corpus.tsv")
        .into_iter()
        .find(|c| c.set.starts_with("en-eval"))
        .unwrap();
    let words: Vec<String> = clip
        .targets
        .iter()
        .chain(&clip.distractors)
        .cloned()
        .collect();
    let vocabulary = model.vocabulary(&words);
    let (output, stats) = model
        .transcribe_compact_biased(&wav(&clip.wav), &vocabulary, options(), &|| false)
        .unwrap();
    let visible = format!("{vocabulary:?} {stats:?} {:?}", output.steps);
    let allowed = [
        "Vocabulary",
        "nodes",
        "Node",
        "children",
        "terminal",
        "word_end",
        "true",
        "false",
        "words",
        "skipped",
        "BiasStats",
        "branches_started",
        "branches_accepted",
        "branch_steps",
        "Step",
        "frame",
        "token",
        "token_runner_up",
        "token_margin",
        "duration",
        "duration_runner_up",
        "duration_margin",
        "advanced_frames",
        "forced_symbol_limit",
        "e",
    ];
    let leaked = visible
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|t| t.chars().any(char::is_alphabetic) && !allowed.contains(t))
        .count();
    println!(
        "source files scanned {scanned}; {} words compiled; non-field tokens in counters and debug output {leaked}",
        vocabulary.len()
    );
    assert_eq!(leaked, 0);
}
