//! `cohere-bench`: times takes over a clip manifest, either through a real
//! `cohere-worker` (v1 protocol) or in this process. Developer tool; usage and
//! the manifest format are in README.md. Transcripts never reach stdout or
//! stderr, and reach `--out` only with `--include-text`.

use cohere_speech_runtime::{Decode, Runtime};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::AtomicU32;
use std::time::Instant;

const USAGE: &str = "cohere-bench --manifest <json> --model-dir <dir> --out <json> \
[--mode worker|inproc] [--worker <path>] [--warmup <passes>] [--reps <passes>] [--include-text]";
const MODEL: &str = "nano-decoder-q4.gguf";
const HEAD: [&str; 2] = [
    "drafter-v1/ctc_head_w_f16_16385x1024.bin",
    "drafter-v1/ctc_head_b_f32_16385.bin",
];
const TIMINGS: [&str; 4] = ["wall_us", "frontend_us", "encode_us", "decode_us"];
const COUNTERS: [&str; 4] = ["frames", "tokens", "passes", "accepted"];

type Result<T> = std::result::Result<T, String>;

#[derive(Default)]
struct Options {
    manifest: PathBuf,
    model_dir: PathBuf,
    out: PathBuf,
    inproc: bool,
    worker: Option<PathBuf>,
    warmup: usize,
    reps: usize,
    include_text: bool,
}

struct Clip {
    id: String,
    language: String,
    reference: Option<String>,
    pcm: Vec<f32>,
}

struct Sample {
    text: String,
    stats: Value,
    spec: bool,
}

fn options() -> Result<Options> {
    let mut o = Options {
        warmup: 1,
        reps: 3,
        ..Options::default()
    };
    let mut args = std::env::args_os().skip(1);
    while let Some(flag) = args.next() {
        let flag = flag.to_string_lossy().into_owned();
        if flag == "--include-text" {
            o.include_text = true;
            continue;
        }
        let value = args.next().ok_or(USAGE)?;
        let count = || value.to_string_lossy().parse().map_err(|_| USAGE);
        match flag.as_str() {
            "--manifest" => o.manifest = value.into(),
            "--model-dir" => o.model_dir = value.into(),
            "--out" => o.out = value.into(),
            "--worker" => o.worker = Some(value.into()),
            "--warmup" => o.warmup = count()?,
            "--reps" => o.reps = count()?,
            "--mode" if value == "worker" => o.inproc = false,
            "--mode" if value == "inproc" => o.inproc = true,
            _ => return Err(USAGE.into()),
        }
    }
    if o.reps == 0
        || [&o.manifest, &o.model_dir, &o.out]
            .iter()
            .any(|p| p.as_os_str().is_empty())
    {
        return Err(USAGE.into());
    }
    Ok(o)
}

/// `{"clips": [{"id", "language", "path", "reference"?}]}`; `path` is mono
/// 16 kHz little-endian f32 PCM, relative to the manifest.
fn clips(manifest: &Path) -> Result<Vec<Clip>> {
    let bytes = std::fs::read(manifest).map_err(|_| "cannot read the manifest")?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| "the manifest is not JSON")?;
    let root = manifest.parent().unwrap_or(Path::new("."));
    let entries = value["clips"].as_array().filter(|c| !c.is_empty());
    entries
        .ok_or("the manifest has no clips")?
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let field = |name: &str| {
                entry[name]
                    .as_str()
                    .map(str::to_owned)
                    .ok_or(format!("clip {index}: missing {name}"))
            };
            let bytes = std::fs::read(root.join(field("path")?))
                .map_err(|_| format!("clip {index}: cannot read the audio"))?;
            Ok(Clip {
                id: field("id")?,
                language: field("language")?,
                reference: entry["reference"].as_str().map(str::to_owned),
                pcm: bytes
                    .chunks_exact(4)
                    .map(|v| f32::from_le_bytes([v[0], v[1], v[2], v[3]]))
                    .collect(),
            })
        })
        .collect()
}

struct Worker {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next: u64,
}

impl Worker {
    fn start(path: &Path) -> Result<Self> {
        let mut child = Command::new(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "cannot start cohere-worker")?;
        let stdin = child.stdin.take().ok_or("no worker stdin")?;
        let stdout = BufReader::new(child.stdout.take().ok_or("no worker stdout")?);
        let mut worker = Self {
            child,
            stdin,
            stdout,
            next: 0,
        };
        worker.line()?;
        Ok(worker)
    }

    fn send(&mut self, mut request: Value, frame: &[u8]) -> Result<()> {
        self.next += 1;
        request["v"] = json!(1);
        request["id"] = json!(self.next.to_string());
        let mut bytes = request.to_string().into_bytes();
        bytes.push(b'\n');
        bytes.extend_from_slice(frame);
        self.stdin
            .write_all(&bytes)
            .and_then(|_| self.stdin.flush())
            .map_err(|_| "the worker closed its input".into())
    }

    /// The next response other than `first_token`; an `error` line fails.
    fn line(&mut self) -> Result<Value> {
        loop {
            let mut line = String::new();
            if self.stdout.read_line(&mut line).unwrap_or(0) == 0 {
                return Err("the worker exited".into());
            }
            let value: Value =
                serde_json::from_str(&line).map_err(|_| "the worker sent a non-JSON line")?;
            match value["type"].as_str() {
                Some("first_token") => continue,
                Some("error" | "fatal") => {
                    return Err(format!("worker error: {}", value["code"]));
                }
                _ => return Ok(value),
            }
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

enum Engine {
    Worker(Worker),
    Inproc(Box<Runtime>),
}

impl Engine {
    fn load(o: &Options) -> Result<(Self, bool)> {
        let dir =
            std::path::absolute(&o.model_dir).map_err(|_| "cannot resolve the model folder")?;
        let model = dir.join(MODEL);
        let head = HEAD.map(|name| dir.join(name));
        let has_head = head.iter().all(|p| p.is_file());
        if o.inproc {
            let head = has_head.then(|| (head[0].as_path(), head[1].as_path()));
            let mut runtime = Runtime::load(&model, head).map_err(|f| f.code().to_string())?;
            runtime.warm().map_err(|f| f.code().to_string())?;
            let spec = runtime.spec();
            return Ok((Self::Inproc(Box::new(runtime)), spec));
        }
        let path = match &o.worker {
            Some(path) => path.clone(),
            None => std::env::current_exe()
                .map_err(|_| "cannot locate cohere-worker; pass --worker")?
                .with_file_name(format!("cohere-worker{}", std::env::consts::EXE_SUFFIX)),
        };
        let mut worker = Worker::start(&path)?;
        let mut request = json!({"type": "load", "model_path": model});
        if has_head {
            request["head_weights"] = json!(head[0]);
            request["head_bias"] = json!(head[1]);
        }
        worker.send(request, &[])?;
        let spec = worker.line()?["spec"] == true;
        Ok((Self::Worker(worker), spec))
    }

    fn take(&mut self, clip: &Clip) -> Result<Sample> {
        match self {
            Self::Worker(worker) => {
                let frame: Vec<u8> = clip.pcm.iter().flat_map(|v| v.to_le_bytes()).collect();
                let request = json!({
                    "type": "transcribe",
                    "language": clip.language,
                    "samples": clip.pcm.len(),
                });
                let start = Instant::now();
                worker.send(request, &frame)?;
                let result = worker.line()?;
                let wall = start.elapsed().as_micros() as u64;
                let mut stats = result["stats"].clone();
                stats["wall_us"] = json!(wall);
                Ok(Sample {
                    text: result["text"].as_str().ok_or("no result text")?.to_owned(),
                    spec: stats["spec"] == true,
                    stats,
                })
            }
            Self::Inproc(runtime) => {
                let start = Instant::now();
                let take = runtime
                    .transcribe(
                        &clip.pcm,
                        &clip.language,
                        Decode::Auto,
                        &AtomicU32::new(0),
                        &mut || {},
                    )
                    .map_err(|e| e.failure.code().to_string())?;
                let wall = start.elapsed().as_micros() as u64;
                Ok(Sample {
                    stats: json!({
                        "frames": take.stats.frames,
                        "tokens": take.stats.tokens,
                        "passes": take.stats.passes,
                        "accepted": take.stats.accepted,
                        "wall_us": wall,
                        "frontend_us": take.frontend_us,
                        "encode_us": take.stats.encode_us,
                        "decode_us": take.stats.decode_us,
                    }),
                    spec: take.stats.spec != 0,
                    text: take.text,
                })
            }
        }
    }
}

/// Median and nearest-rank 95th percentile of a non-empty set.
fn spread(mut values: Vec<u64>) -> (u64, u64) {
    values.sort_unstable();
    let n = values.len();
    let median = (values[(n - 1) / 2] + values[n / 2]) / 2;
    (median, values[(n * 95).div_ceil(100) - 1])
}

fn report(o: &Options, clip: &Clip, samples: &[Sample]) -> Value {
    let first = &samples[0];
    let mut out = json!({
        "id": clip.id,
        "language": clip.language,
        "audio_seconds": clip.pcm.len() as f64 / 16_000.0,
        "spec": first.spec,
        // Greedy decoding: every rep must produce the same text.
        "consistent": samples.iter().all(|s| s.text == first.text),
    });
    for name in COUNTERS {
        out[name] = first.stats[name].clone();
    }
    for name in TIMINGS {
        let values = samples.iter().filter_map(|s| s.stats[name].as_u64());
        let (median, p95) = spread(values.collect());
        out[name] = json!({"median": median, "p95": p95});
    }
    if o.include_text {
        out["hypothesis"] = json!(first.text);
        out["reference"] = json!(clip.reference);
    }
    out
}

fn run() -> Result<()> {
    let o = options()?;
    let clips = clips(&o.manifest)?;
    let start = Instant::now();
    let (mut engine, spec) = Engine::load(&o)?;
    let load_us = start.elapsed().as_micros() as u64;
    let mut samples: Vec<Vec<Sample>> = clips.iter().map(|_| Vec::new()).collect();
    // Whole-corpus passes, so drift over the run spreads across every clip.
    for pass in 0..o.warmup + o.reps {
        for (index, clip) in clips.iter().enumerate() {
            let sample = engine
                .take(clip)
                .map_err(|e| format!("clip {index}: {e}"))?;
            if pass >= o.warmup {
                samples[index].push(sample);
            }
        }
        println!("pass {}/{}", pass + 1, o.warmup + o.reps);
    }
    let reports: Vec<Value> = clips
        .iter()
        .zip(&samples)
        .map(|(clip, samples)| report(&o, clip, samples))
        .collect();
    // Corpus totals: sums over clips of each clip's median and p95.
    let mut totals = json!({});
    for name in TIMINGS {
        for part in ["median", "p95"] {
            let sum: u64 = reports.iter().filter_map(|r| r[name][part].as_u64()).sum();
            totals[name][part] = json!(sum);
        }
    }
    for name in COUNTERS {
        totals[name] = json!(reports.iter().filter_map(|r| r[name].as_u64()).sum::<u64>());
    }
    let out = json!({
        "mode": if o.inproc { "inproc" } else { "worker" },
        "warmup": o.warmup,
        "reps": o.reps,
        "load_us": load_us,
        "spec": spec,
        "spec_width": std::env::var("VT_NANO_SPEC_WIDTH").ok(),
        "totals": totals,
        "clips": reports,
    });
    std::fs::write(&o.out, out.to_string()).map_err(|_| "cannot write --out")?;
    println!("{}", out["totals"]);
    Ok(())
}

fn main() {
    if let Err(message) = run() {
        eprintln!("cohere-bench: {message}");
        std::process::exit(1);
    }
}
