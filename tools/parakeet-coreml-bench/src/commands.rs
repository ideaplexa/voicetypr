//! macOS subcommands. Every input is hash-pinned; stdout carries JSON
//! aggregates only.

use crate::{
    bucket::{self, Bucket, BUCKET_SECONDS, MEL_BINS, WIDTH},
    engines::{CoreMl, Cpu, Fluid},
    read_f32,
    shim::{Shim, Units},
};
use rust_speech_cpu::{Backend, Math, Model, RowQ8Options, ROWQ8_BYTES, ROWQ8_SHA256};
use serde_json::{json, Value};
use speech_bench::{
    args::Args,
    calibration,
    corpus::{self, file_sha256, hex, sha256, Corpus},
    engine::Engine,
    output::Rows,
    protocol::{self, Plan},
    quality::{normalize, word_errors},
};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    rc::Rc,
    time::Instant,
};

type Result<T> = std::result::Result<T, &'static str>;

fn failure(f: speech_bench::failure::Failure) -> &'static str {
    match f.0 {
        3002 => "MANIFEST",
        3003 => "REFERENCES",
        3004 | 3005 => "AUDIO",
        3006 => "OUTPUT",
        3007 => "BASELINE",
        3008 => "CALIBRATION",
        3014 => "OWN_RUN",
        3015 => "STRICT_OWN",
        3016 => "STRICT_OPPONENT",
        3101 => "COREML_RUN",
        3102 => "FLUID_RUN",
        _ => "HARNESS",
    }
}

fn args(items: &[String]) -> Result<Args> {
    Args::parse(items.iter().map(OsString::from)).map_err(|_| "ARGUMENTS")
}

fn ms(ns: u64) -> f64 {
    ns as f64 / 1e6
}

fn elapsed_ns(start: Instant) -> u64 {
    start.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64
}

fn peak_rss_bytes(who: i32) -> u64 {
    // SAFETY: getrusage fills a zeroed struct; macOS reports ru_maxrss in bytes.
    unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        if libc::getrusage(who, &mut usage) == 0 {
            usage.ru_maxrss as u64
        } else {
            0
        }
    }
}

fn print(value: &Value) -> Result<()> {
    println!("{}", serde_json::to_string(value).map_err(|_| "OUTPUT")?);
    Ok(())
}

/// SHA-256 over the sorted (relative path, file SHA-256) list of a directory.
fn tree_sha256(root: &Path) -> Result<String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, String)>) -> Result<()> {
        for entry in std::fs::read_dir(dir).map_err(|_| "MODEL_TREE")? {
            let path = entry.map_err(|_| "MODEL_TREE")?.path();
            if path.is_dir() {
                walk(root, &path, out)?;
            } else {
                let rel = path.strip_prefix(root).map_err(|_| "MODEL_TREE")?;
                let (_, digest) = file_sha256(&path).map_err(|_| "MODEL_TREE")?;
                out.push((rel.to_string_lossy().into_owned(), digest));
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    walk(root, root, &mut files)?;
    files.sort();
    let mut list = Vec::new();
    for (rel, digest) in files {
        list.extend_from_slice(rel.as_bytes());
        list.push(0);
        list.extend_from_slice(digest.as_bytes());
        list.push(b'\n');
    }
    Ok(hex(&sha256(&list)))
}

fn pinned_model(args: &mut Args, prefix: &str) -> Result<(PathBuf, String)> {
    let path = args.path(prefix).map_err(|_| "ARGUMENTS")?;
    let expected = args
        .sha256(&format!("{prefix}-tree-sha256"))
        .map_err(|_| "ARGUMENTS")?;
    if tree_sha256(&path)? != expected {
        return Err("MODEL_TREE_SHA256");
    }
    Ok((path, expected))
}

fn shim(args: &mut Args) -> Result<(Rc<Shim>, String)> {
    let path = args.path("shim").map_err(|_| "ARGUMENTS")?;
    let digest = args.sha256("shim-sha256").map_err(|_| "ARGUMENTS")?;
    Ok((Shim::open(&path, &digest)?, digest))
}

fn load_pack(args: &mut Args, threads: u32) -> Result<(Rc<Model>, f64)> {
    let path = args.path("pack").map_err(|_| "ARGUMENTS")?;
    match file_sha256(&path) {
        Ok((l, s)) if l == ROWQ8_BYTES as u64 && s == ROWQ8_SHA256 => {}
        _ => return Err("PACK_SHA256"),
    }
    let bytes = std::fs::read(&path).map_err(|_| "PACK")?;
    let start = Instant::now();
    let model = Model::load_rowq8(
        &bytes,
        RowQ8Options {
            max_samples: 16_000 * 60,
            max_workers: threads,
            math: Math::Fast,
            backend: Backend::NeonDotprod,
            neutral_placement: false,
        },
    )
    .map_err(|_| "PACK_LOAD")?;
    let load_ms = ms(elapsed_ns(start));
    if model.worker_pool_info().workers != threads {
        return Err("WORKERS");
    }
    Ok((Rc::new(model), load_ms))
}

fn corpus_args(args: &mut Args) -> Result<Corpus> {
    let manifest = args.path("manifest").map_err(|_| "ARGUMENTS")?;
    let manifest_sha = args.sha256("manifest-sha256").map_err(|_| "ARGUMENTS")?;
    let references = args.path("references").map_err(|_| "ARGUMENTS")?;
    let references_sha = args.sha256("references-sha256").map_err(|_| "ARGUMENTS")?;
    corpus::load(&manifest, &manifest_sha, &references, &references_sha).map_err(failure)
}

fn threads(args: &mut Args) -> Result<u32> {
    let threads: u32 = args.number("threads", Some(4)).map_err(|_| "ARGUMENTS")?;
    if [1, 2, 4, 8].contains(&threads) {
        Ok(threads)
    } else {
        Err("ARGUMENTS")
    }
}

const ARMS: [&str; 4] = ["coreml-fp16", "coreml-pgc4", "rowq8", "fluid"];

struct Loaded {
    engine: Box<dyn Engine>,
    identity: Value,
    load_ms: f64,
    fluid_pid: Option<u32>,
}

struct Context {
    model: Rc<Model>,
    pack_load_ms: f64,
    threads: u32,
    shim: Option<(Rc<Shim>, String)>,
    fp16: Option<(PathBuf, String)>,
    pgc4: Option<(PathBuf, String)>,
    fluid: Option<(PathBuf, String, PathBuf)>,
}

impl Context {
    fn from_args(args: &mut Args, arms: &[&str]) -> Result<Self> {
        let threads = threads(args)?;
        let (model, pack_load_ms) = load_pack(args, threads)?;
        let coreml = arms.iter().any(|a| a.starts_with("coreml"));
        let shim = if coreml { Some(shim(args)?) } else { None };
        let fp16 = if arms.contains(&"coreml-fp16") {
            Some(pinned_model(args, "coreml-fp16")?)
        } else {
            None
        };
        let pgc4 = if arms.contains(&"coreml-pgc4") {
            Some(pinned_model(args, "coreml-pgc4")?)
        } else {
            None
        };
        let fluid = if arms.contains(&"fluid") {
            let binary = args.path("fluid-bin").map_err(|_| "ARGUMENTS")?;
            let digest = args.sha256("fluid-sha256").map_err(|_| "ARGUMENTS")?;
            match file_sha256(&binary) {
                Ok((_, d)) if d == digest => {}
                _ => return Err("FLUID_SHA256"),
            }
            let scratch = args.path("scratch").map_err(|_| "ARGUMENTS")?;
            Some((binary, digest, scratch))
        } else {
            None
        };
        Ok(Self {
            model,
            pack_load_ms,
            threads,
            shim,
            fp16,
            pgc4,
            fluid,
        })
    }

    fn load(&self, arm: &str) -> Result<Loaded> {
        let pack = json!({ "pack_sha256": ROWQ8_SHA256, "pack_bytes": ROWQ8_BYTES });
        match arm {
            "rowq8" => Ok(Loaded {
                engine: Box::new(Cpu(Rc::clone(&self.model))),
                identity: json!({
                    "engine": "product-rowq8", "arm": arm, "crate": "tools/rust-speech-cpu feature arm-bench",
                    "pack": pack, "math": "fast", "backend": format!("{:?}", self.model.backend()),
                    "workers": self.model.worker_pool_info().workers, "placement": "performance",
                    "apple_qos_applied": self.model.worker_qos_applied(), "threads": self.threads,
                }),
                load_ms: self.pack_load_ms,
                fluid_pid: None,
            }),
            "coreml-fp16" | "coreml-pgc4" => {
                let (shim, shim_sha) = self.shim.as_ref().ok_or("ARGUMENTS")?;
                let (path, tree) = if arm == "coreml-fp16" {
                    self.fp16.as_ref()
                } else {
                    self.pgc4.as_ref()
                }
                .ok_or("ARGUMENTS")?;
                let start = Instant::now();
                let (engine, load_ns) = CoreMl::load(
                    Rc::clone(&self.model),
                    shim,
                    path,
                    Units::CpuAndNeuralEngine,
                )?;
                Ok(Loaded {
                    engine: Box::new(engine),
                    identity: json!({
                        "engine": "coreml-encoder+own-frontend+own-tdt", "arm": arm,
                        "variant": &arm[7..], "compute_units": "cpuAndNeuralEngine",
                        "model_tree_sha256": tree, "shim_sha256": shim_sha,
                        "buckets_s": BUCKET_SECONDS, "bucket_load_ms": load_ns.iter().map(|&n| ms(n)).collect::<Vec<_>>(),
                        "decoder": pack, "decoder_workers": self.model.worker_pool_info().workers,
                        "threads": self.threads,
                    }),
                    load_ms: ms(elapsed_ns(start)),
                    fluid_pid: None,
                })
            }
            "fluid" => {
                let (binary, digest, scratch) = self.fluid.as_ref().ok_or("ARGUMENTS")?;
                let start = Instant::now();
                let fluid = Fluid::start(binary, scratch)?;
                let pid = fluid.pid();
                Ok(Loaded {
                    engine: Box::new(fluid),
                    identity: json!({
                        "engine": "fluidaudio-sidecar", "arm": arm, "sidecar": "sidecar/parakeet-swift",
                        "fluidaudio": "0.18.6", "binary_sha256": digest, "boundary": "f32 WAV file + JSON-lines IPC per chunk",
                    }),
                    load_ms: ms(elapsed_ns(start)),
                    fluid_pid: Some(pid),
                })
            }
            _ => Err("ARGUMENTS"),
        }
    }
}

fn arm_list(args: &mut Args, key: &str) -> Result<Vec<&'static str>> {
    let text = args.text(key).map_err(|_| "ARGUMENTS")?;
    text.split(',')
        .map(|a| ARMS.iter().copied().find(|k| *k == a).ok_or("ARGUMENTS"))
        .collect()
}

pub fn run(command: &str, items: &[String]) -> Result<()> {
    std::panic::set_hook(Box::new(|_| eprintln!("PANIC")));
    let mut args = args(items)?;
    match command {
        "calibrate" => calibrate(args),
        "compile" => compile(args),
        "audit" => audit(args),
        "cold" => cold(args),
        "parity" => parity(args),
        "teardown" => teardown(args),
        "quality" => quality(args),
        "rss" => rss(args),
        "run" => paired(&mut args),
        _ => Err("ARGUMENTS"),
    }
}

/// Freezes the speech-bench calibration baseline (same workload and schema).
fn calibrate(mut args: Args) -> Result<()> {
    let threads = threads(&mut args)?;
    let runs: u32 = args.number("runs", Some(31)).map_err(|_| "ARGUMENTS")?;
    let warmup: u32 = args.number("warmup", Some(5)).map_err(|_| "ARGUMENTS")?;
    let out = args.path("out").map_err(|_| "ARGUMENTS")?;
    args.finish().map_err(|_| "ARGUMENTS")?;
    let baseline = calibration::freeze(threads, warmup, runs).map_err(failure)?;
    let mut bytes = serde_json::to_vec_pretty(&baseline).map_err(|_| "OUTPUT")?;
    bytes.push(b'\n');
    let mut file = speech_bench::output::create(&out).map_err(|_| "OUTPUT")?;
    std::io::Write::write_all(&mut file, &bytes).map_err(|_| "OUTPUT")?;
    file.sync_all().map_err(|_| "OUTPUT")?;
    let within = baseline
        .runs_ns
        .iter()
        .filter(|&&ns| calibration::within(ns, baseline.median_ns, 0.05))
        .count();
    print(&json!({
        "baseline_sha256": hex(&sha256(&bytes)), "threads": threads, "median_ns": baseline.median_ns,
        "runs": runs, "runs_within_5pct": within, "fingerprint": baseline.fingerprint,
    }))
}

fn compile(mut args: Args) -> Result<()> {
    let (shim, _) = shim(&mut args)?;
    let package = args.path("package").map_err(|_| "ARGUMENTS")?;
    let dest = args.path("dest").map_err(|_| "ARGUMENTS")?;
    args.finish().map_err(|_| "ARGUMENTS")?;
    let ns = shim.compile(&package, &dest)?;
    print(&json!({ "compile_ms": ms(ns), "tree_sha256": tree_sha256(&dest)? }))
}

const COMPUTE_OPS: [&str; 5] = ["linear", "conv", "matmul", "einsum", "conv_transpose"];

/// coreml_ane_op_placement_audit
fn audit(mut args: Args) -> Result<()> {
    let (shim, _) = shim(&mut args)?;
    let (path, tree) = pinned_model(&mut args, "model")?;
    args.finish().map_err(|_| "ARGUMENTS")?;
    let mut functions = serde_json::Map::new();
    let mut pass = true;
    for seconds in BUCKET_SECONDS {
        let plan = shim.plan(&path, Bucket::new(seconds), Units::CpuAndNeuralEngine)?;
        let ops = plan["ops"].as_object().ok_or("COREML_PLAN")?;
        let mut by_device = serde_json::Map::new();
        let (mut compute, mut compute_ane, mut compute_cpu, mut all, mut all_ane) =
            (0u64, 0u64, 0u64, 0u64, 0u64);
        let mut off_ane = serde_json::Map::new();
        for (name, devices) in ops {
            let devices = devices.as_object().ok_or("COREML_PLAN")?;
            for (device, count) in devices {
                let n = count.as_u64().unwrap_or(0);
                *by_device.entry(device.clone()).or_insert(json!(0)) =
                    json!(by_device.get(device).and_then(Value::as_u64).unwrap_or(0) + n);
                if name == "const" {
                    continue;
                }
                all += n;
                if device == "ane" {
                    all_ane += n;
                } else {
                    off_ane.insert(format!("{name}@{device}"), json!(n));
                }
                if COMPUTE_OPS.contains(&name.as_str()) {
                    compute += n;
                    if device == "ane" {
                        compute_ane += n;
                    } else if device == "cpu" {
                        compute_cpu += n;
                    }
                }
            }
        }
        let compute_share = compute_ane as f64 / compute.max(1) as f64;
        let cpu_share = compute_cpu as f64 / compute.max(1) as f64;
        let ok = compute > 0 && compute_share >= 0.98 && cpu_share <= 0.05;
        pass &= ok;
        let cost = &plan["estimated_cost"];
        let total_cost: f64 = cost
            .as_object()
            .map_or(0.0, |c| c.values().filter_map(Value::as_f64).sum());
        functions.insert(Bucket::new(seconds).function_name(), json!({
            "ops_by_device_including_const": by_device,
            "non_const_ops": all, "non_const_ops_on_ane": all_ane,
            "non_const_ane_share": all_ane as f64 / all.max(1) as f64,
            "compute_ops": compute, "compute_ops_on_ane": compute_ane, "compute_ops_on_cpu": compute_cpu,
            "compute_ane_share": compute_share,
            "estimated_cost_share_ane": cost.get("ane").and_then(Value::as_f64).unwrap_or(0.0) / total_cost.max(f64::MIN_POSITIVE),
            "ops_without_cost": plan["ops_without_cost"],
            "non_const_ops_off_ane": off_ane,
            "pass": ok,
        }));
    }
    print(&json!({
        "test": "coreml_ane_op_placement_audit", "model_tree_sha256": tree,
        "rule": "compute ops (linear/conv/matmul/einsum) >= 98% preferred on NeuralEngine and <= 5% on CPU, per bucket",
        "functions": functions, "pass": pass,
    }))
}

/// Cold path for one bucket in a fresh process: compile the package to a fresh
/// directory, first load (Neural Engine compile), three predictions, free,
/// warm reload, free, delete the compiled copy.
fn cold(mut args: Args) -> Result<()> {
    let (shim, _) = shim(&mut args)?;
    let package = args.path("package").map_err(|_| "ARGUMENTS")?;
    let scratch = args.path("scratch").map_err(|_| "ARGUMENTS")?;
    let seconds: usize = args.number("seconds", None).map_err(|_| "ARGUMENTS")?;
    args.finish().map_err(|_| "ARGUMENTS")?;
    if !BUCKET_SECONDS.contains(&seconds) {
        return Err("ARGUMENTS");
    }
    let bucket = Bucket::new(seconds);
    let dest = scratch.join(format!(
        "cold-{}-{}.mlmodelc",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| "CLOCK")?
            .as_nanos()
    ));
    let compile_ns = shim.compile(&package, &dest)?;
    let rss_before = peak_rss_bytes(libc::RUSAGE_SELF);
    let result = (|| {
        let (mut encoder, first_load_ns) = shim.load(&dest, bucket, Units::CpuAndNeuralEngine)?;
        let valid = bucket.mel_frames;
        let mel: Vec<f32> = (0..valid * MEL_BINS)
            .map(|i| ((i % 97) as f32 - 48.0) / 48.0)
            .collect();
        let input = bucket::pad(&mel, valid).ok_or("BUCKET")?;
        let mut predict = Vec::new();
        for _ in 0..3 {
            let start = Instant::now();
            encoder.encode(&input)?;
            predict.push(ms(elapsed_ns(start)));
        }
        drop(encoder);
        let (encoder, warm_load_ns) = shim.load(&dest, bucket, Units::CpuAndNeuralEngine)?;
        drop(encoder);
        Ok::<_, &'static str>((first_load_ns, predict, warm_load_ns))
    })();
    let removed = std::fs::remove_dir_all(&dest).is_ok();
    let (first_load_ns, predict, warm_load_ns) = result?;
    print(&json!({
        "bucket_s": seconds, "compile_package_ms": ms(compile_ns),
        "first_load_ms": ms(first_load_ns), "first_predicts_ms": predict,
        "warm_reload_ms": ms(warm_load_ns),
        "cold_total_ms": ms(compile_ns + first_load_ns) + predict[0],
        "peak_rss_bytes": peak_rss_bytes(libc::RUSAGE_SELF), "rss_before_load_bytes": rss_before,
        "compiled_copy_removed": removed,
    }))
}

fn cosine(a: &[f32], b: &[f32]) -> f64 {
    let (mut ab, mut aa, mut bb) = (0.0f64, 0.0f64, 0.0f64);
    for (&x, &y) in a.iter().zip(b) {
        let (x, y) = (f64::from(x), f64::from(y));
        ab += x * y;
        aa += x * x;
        bb += y * y;
    }
    ab / (aa.sqrt() * bb.sqrt())
}

fn find_file(dir: &Path, prefix: &str) -> Result<(PathBuf, usize)> {
    for entry in std::fs::read_dir(dir).map_err(|_| "PARITY_DIR")? {
        let path = entry.map_err(|_| "PARITY_DIR")?.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if let Some(rest) = name.strip_prefix(prefix) {
            let frames = rest
                .strip_suffix(".f32")
                .and_then(|n| n.parse().ok())
                .ok_or("PARITY_DIR")?;
            return Ok((path, frames));
        }
    }
    Err("PARITY_DIR")
}

/// coreml_fp16_encoder_parity on public parity clips prepared on the cloud:
/// PCM, the cloud product-frontend mel and the PyTorch FP32 encoder output.
fn parity(mut args: Args) -> Result<()> {
    let dir = args.path("dir").map_err(|_| "ARGUMENTS")?;
    let manifest_sha = args
        .sha256("dir-manifest-sha256")
        .map_err(|_| "ARGUMENTS")?;
    let variants = arm_list(&mut args, "variants")?;
    if variants.is_empty() || variants.iter().any(|v| !v.starts_with("coreml")) {
        return Err("ARGUMENTS");
    }
    let ctx = Context::from_args(&mut args, &variants)?;
    args.finish().map_err(|_| "ARGUMENTS")?;
    let manifest = std::fs::read(dir.join("SHA256SUMS")).map_err(|_| "PARITY_DIR")?;
    if hex(&sha256(&manifest)) != manifest_sha {
        return Err("PARITY_MANIFEST");
    }
    for line in String::from_utf8(manifest)
        .map_err(|_| "PARITY_MANIFEST")?
        .lines()
    {
        let (digest, name) = line.split_once("  ").ok_or("PARITY_MANIFEST")?;
        match file_sha256(&dir.join(name)) {
            Ok((_, d)) if d == digest => {}
            _ => return Err("PARITY_FILE_SHA256"),
        }
    }
    let (window, filterbank) = ctx.model.frontend_tables().map_err(|_| "PACK")?;
    let table_hash = |v: &[f32]| {
        hex(&sha256(
            &v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>(),
        ))
    };
    let tables =
        json!({ "window_sha256": table_hash(window), "filterbank_sha256": table_hash(filterbank) });
    let shim = &ctx.shim.as_ref().ok_or("ARGUMENTS")?.0;
    let units = Units::CpuAndNeuralEngine;
    let mut loaded = Vec::new();
    for &variant in &variants {
        let (path, _) = if variant == "coreml-fp16" {
            ctx.fp16.as_ref()
        } else {
            ctx.pgc4.as_ref()
        }
        .ok_or("ARGUMENTS")?;
        loaded.push((
            &variant[7..],
            CoreMl::load(Rc::clone(&ctx.model), shim, path, units)?.0,
        ));
    }
    let mut clips = Vec::new();
    let (mut min_cos, mut same) = (f64::INFINITY, 0usize);
    for k in 0.. {
        let pcm_path = dir.join(format!("clip{k}.pcm.f32"));
        if !pcm_path.exists() {
            break;
        }
        let pcm = read_f32(&pcm_path)?;
        let (cloud_mel_path, cloud_frames) = find_file(&dir, &format!("clip{k}.rustmel."))?;
        let cloud_mel = read_f32(&cloud_mel_path)?;
        let (torch_path, torch_frames) = find_file(&dir, &format!("clip{k}.torch_fp32_encoder."))?;
        let torch = read_f32(&torch_path)?;
        let (mel, frames) = ctx.model.features(&pcm).map_err(|_| "FRONTEND")?;
        let mel_max_abs = mel
            .iter()
            .zip(&cloud_mel)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        let padded = bucket::pad(&mel, frames).ok_or("BUCKET")?;
        let valid = padded.valid_encoder_frames;
        if frames != cloud_frames || valid != torch_frames || torch.len() != valid * WIDTH {
            return Err("PARITY_SHAPE");
        }
        let mut per_variant = serde_json::Map::new();
        let reference = ctx
            .model
            .decode_encoder_output(torch.clone(), valid, valid, &|| false)
            .map_err(|_| "DECODE")?;
        let reference_text = hex(&sha256(reference.text.as_bytes()));
        let cpu = ctx
            .model
            .transcribe_compact(&pcm, &|| false)
            .map_err(|_| "CPU")?;
        for (name, arm) in loaded.iter_mut() {
            let encoder = arm
                .encoders
                .iter_mut()
                .find(|e| e.bucket == padded.bucket)
                .ok_or("BUCKET")?;
            let (encoded, _) = encoder.encode(&padded)?;
            let cos = cosine(&encoded, &torch);
            let max_abs = encoded
                .iter()
                .zip(&torch)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0f32, f32::max);
            let out = ctx
                .model
                .decode_encoder_output(encoded, valid, valid, &|| false)
                .map_err(|_| "DECODE")?;
            let identical = hex(&sha256(out.text.as_bytes())) == reference_text
                && out.tokens == reference.tokens;
            if **name == variants[0][7..] {
                min_cos = min_cos.min(cos);
                same += usize::from(identical);
            }
            per_variant.insert(
                name.to_string(),
                json!({
                    "cosine_vs_torch_fp32": cos, "max_abs_vs_torch_fp32": max_abs,
                    "transcript_identical_to_torch_fp32_decode": identical,
                    "transcript_identical_to_cpu_path": out.text == cpu.text,
                }),
            );
        }
        clips.push(json!({
            "clip": k, "bucket_s": padded.bucket.seconds, "mel_frames": frames, "encoder_frames": valid,
            "mac_vs_cloud_frontend_max_abs": mel_max_abs,
            "torch_fp32_decode_identical_to_cpu_path": reference.text == cpu.text,
            "variants": per_variant,
        }));
    }
    let n = clips.len();
    print(&json!({
        "test": "coreml_encoder_parity_vs_torch_fp32", "gated_variant": variants[0],
        "rule": "spec coreml_fp16_encoder_parity: cosine >= 0.999 and identical transcripts on 5/5, applied to gated_variant",
        "clips": clips, "pack_frontend_tables": tables,
        "min_cosine": min_cos, "identical_transcripts": same, "n": n,
        "pass": n == 5 && min_cos >= 0.999 && same == n,
    }))
}

/// coreml_clean_teardown_no_leak: load, encode 20 clips, free, exit 0.
fn teardown(mut args: Args) -> Result<()> {
    let arm = args
        .choice("arm", &["coreml-fp16", "coreml-pgc4"], "coreml-pgc4")
        .map_err(|_| "ARGUMENTS")?;
    let count: usize = args.number("clips", Some(20)).map_err(|_| "ARGUMENTS")?;
    let corpus = corpus_args(&mut args)?;
    let ctx = Context::from_args(&mut args, &[arm])?;
    args.finish().map_err(|_| "ARGUMENTS")?;
    if corpus.clips.len() < count {
        return Err("CORPUS");
    }
    let rss_before = peak_rss_bytes(libc::RUSAGE_SELF);
    let mut loaded = ctx.load(arm)?;
    let mut chunks = 0;
    for clip in corpus.clips.iter().take(count) {
        for chunk in speech_bench::chunking::split(&clip.samples) {
            loaded
                .engine
                .chunk(&clip.samples[chunk.start..chunk.end])
                .map_err(failure)?;
            chunks += 1;
        }
    }
    drop(loaded);
    drop(ctx);
    print(&json!({
        "test": "coreml_clean_teardown_no_leak", "arm": arm, "clips": count, "chunks": chunks,
        "peak_rss_bytes": peak_rss_bytes(libc::RUSAGE_SELF), "rss_peak_before_load_bytes": rss_before,
        "freed": true, "exit": "expect 0 from the shell",
    }))
}

/// Token digest shared with reference_run.py: per clip, every chunk's token ids.
fn tokens_digest(chunks: &[Vec<u32>]) -> String {
    let mut bytes = b"tok-v1\0".to_vec();
    bytes.extend_from_slice(&(chunks.len() as u64).to_le_bytes());
    for tokens in chunks {
        bytes.extend_from_slice(&(tokens.len() as u64).to_le_bytes());
        for t in tokens {
            bytes.extend_from_slice(&t.to_le_bytes());
        }
    }
    hex(&sha256(&bytes))
}

/// Untimed accuracy: every arm's text per clip in memory, word errors vs truth
/// and per-clip deltas vs the cloud FP32 reference (NeMo encoder on the same
/// product mel, greedy TDT), whose per-clip error counts and token digests
/// come in a pinned file. Prints aggregates only.
fn quality(mut args: Args) -> Result<()> {
    let arms = arm_list(&mut args, "arms")?;
    let reference_path = args.path("reference").map_err(|_| "ARGUMENTS")?;
    let reference_sha = args.sha256("reference-sha256").map_err(|_| "ARGUMENTS")?;
    let corpus = corpus_args(&mut args)?;
    let ctx = Context::from_args(&mut args, &arms)?;
    args.finish().map_err(|_| "ARGUMENTS")?;
    let reference_bytes = std::fs::read(&reference_path).map_err(|_| "REFERENCE")?;
    if hex(&sha256(&reference_bytes)) != reference_sha {
        return Err("REFERENCE_SHA256");
    }
    let reference: Value = serde_json::from_slice(&reference_bytes).map_err(|_| "REFERENCE")?;
    let rows = reference["clips"].as_array().ok_or("REFERENCE")?;
    if reference["manifest_sha256"] != json!(corpus.manifest_sha256)
        || reference["references_sha256"] != json!(corpus.references_sha256)
        || rows.len() != corpus.clips.len()
    {
        return Err("REFERENCE_CORPUS");
    }
    let ref_errors: Vec<i64> = rows
        .iter()
        .map(|r| r["errors"].as_i64())
        .collect::<Option<_>>()
        .ok_or("REFERENCE")?;
    let ref_tokens: Vec<&str> = rows
        .iter()
        .map(|r| r["tokens_sha256"].as_str())
        .collect::<Option<_>>()
        .ok_or("REFERENCE")?;
    let words = corpus.words();
    let mut stats = Vec::new();
    let mut all_texts: Vec<Vec<Vec<String>>> = Vec::new();
    for &arm in &arms {
        let mut loaded = ctx.load(arm)?;
        let mut coreml = match arm {
            "coreml-fp16" | "coreml-pgc4" => {
                let (path, _) = if arm == "coreml-fp16" {
                    ctx.fp16.as_ref()
                } else {
                    ctx.pgc4.as_ref()
                }
                .ok_or("ARGUMENTS")?;
                Some(
                    CoreMl::load(
                        Rc::clone(&ctx.model),
                        &ctx.shim.as_ref().ok_or("ARGUMENTS")?.0,
                        path,
                        Units::CpuAndNeuralEngine,
                    )?
                    .0,
                )
            }
            _ => None,
        };
        let (mut errors, mut digests, mut texts) = (Vec::new(), Vec::new(), Vec::new());
        for clip in &corpus.clips {
            let mut parts = Vec::new();
            let mut tokens = Vec::new();
            for chunk in speech_bench::chunking::split(&clip.samples) {
                let samples = &clip.samples[chunk.start..chunk.end];
                match (arm, coreml.as_mut()) {
                    (_, Some(engine)) => {
                        let out = engine.transcribe(samples)?;
                        tokens.push(out.tokens);
                        parts.push(out.text);
                    }
                    ("rowq8", None) => {
                        let out = ctx
                            .model
                            .transcribe_compact(samples, &|| false)
                            .map_err(|_| "CPU")?;
                        tokens.push(out.tokens);
                        parts.push(out.text);
                    }
                    _ => parts.push(loaded.engine.chunk(samples).map_err(failure)?.text),
                }
            }
            let hyp = normalize(&parts.join(" "));
            errors.push(i64::from(word_errors(&clip.reference_words, &hyp)));
            digests.push((!tokens.is_empty()).then(|| tokens_digest(&tokens)));
            texts.push(hyp);
        }
        drop(coreml.take());
        drop(loaded);
        let deltas: Vec<i64> = errors.iter().zip(&ref_errors).map(|(a, b)| a - b).collect();
        let total: i64 = errors.iter().sum();
        let mut by_bucket = serde_json::Map::new();
        for (k, clip) in corpus.clips.iter().enumerate() {
            let label = speech_bench::chunking::split(&clip.samples)
                .iter()
                .filter_map(|c| {
                    bucket::select((c.end - c.start) / bucket::HOP + 1).map(|b| b.seconds)
                })
                .max()
                .map_or("none".to_string(), |s| format!("{s}s"));
            let entry = by_bucket.entry(label).or_insert(
                json!({ "clips": 0, "words": 0, "errors": 0, "delta_vs_fp32_reference": 0 }),
            );
            for (key, add) in [
                ("clips", 1),
                ("words", clip.reference_words.len() as i64),
                ("errors", errors[k]),
                ("delta_vs_fp32_reference", deltas[k]),
            ] {
                entry[key] = json!(entry[key].as_i64().unwrap_or(0) + add);
            }
        }
        stats.push(json!({
            "arm": arm, "identity": ctx_identity(&ctx, arm)?,
            "errors_vs_truth": total, "wer_pct_vs_truth": 100.0 * total as f64 / words as f64,
            "delta_errors_vs_fp32_reference": deltas.iter().sum::<i64>(),
            "delta_wer_pp_vs_fp32_reference": 100.0 * deltas.iter().sum::<i64>() as f64 / words as f64,
            "max_clip_delta_vs_fp32_reference": deltas.iter().max(),
            "clips_worse_than_fp32_reference": deltas.iter().filter(|&&d| d > 0).count(),
            "clips_better_than_fp32_reference": deltas.iter().filter(|&&d| d < 0).count(),
            "clips_worse_by_more_than_2_words": deltas.iter().filter(|&&d| d > 2).count(),
            "clips_token_identical_to_fp32_reference": digests.iter().all(Option::is_some).then(|| digests.iter().zip(&ref_tokens).filter(|(d, r)| d.as_deref() == Some(**r)).count()),
            "by_bucket": by_bucket,
        }));
        all_texts.push(texts);
    }
    let mut identical = serde_json::Map::new();
    for i in 0..arms.len() {
        for j in i + 1..arms.len() {
            identical.insert(
                format!("{}|{}", arms[i], arms[j]),
                json!(all_texts[i]
                    .iter()
                    .zip(&all_texts[j])
                    .filter(|(a, b)| a == b)
                    .count()),
            );
        }
    }
    print(&json!({
        "kind": "quality",
        "reference": { "sha256": reference_sha, "arm": reference["arm"], "errors": ref_errors.iter().sum::<i64>() },
        "corpus": { "manifest_sha256": corpus.manifest_sha256, "references_sha256": corpus.references_sha256,
            "clips": corpus.clips.len(), "words": words, "audio_seconds": corpus.audio_seconds() },
        "arms": stats, "clips_normalised_text_identical": identical,
    }))
}

fn ctx_identity(ctx: &Context, arm: &str) -> Result<Value> {
    Ok(match arm {
        "fluid" => json!({ "binary_sha256": ctx.fluid.as_ref().map(|f| f.1.clone()) }),
        "rowq8" => {
            json!({ "pack_sha256": ROWQ8_SHA256, "backend": format!("{:?}", ctx.model.backend()) })
        }
        _ => {
            json!({ "fp16_tree": ctx.fp16.as_ref().map(|m| m.1.clone()), "pgc4_tree": ctx.pgc4.as_ref().map(|m| m.1.clone()) })
        }
    })
}

/// One arm alone in this process over every clip once: load time and peak RSS
/// (the sidecar's own peak from RUSAGE_CHILDREN after it exits).
fn rss(mut args: Args) -> Result<()> {
    let arm = arm_list(&mut args, "arm")?;
    let [arm] = arm[..] else {
        return Err("ARGUMENTS");
    };
    let corpus = corpus_args(&mut args)?;
    let rss_start = peak_rss_bytes(libc::RUSAGE_SELF);
    let ctx = Context::from_args(&mut args, &[arm])?;
    args.finish().map_err(|_| "ARGUMENTS")?;
    let rss_after_pack = peak_rss_bytes(libc::RUSAGE_SELF);
    let mut loaded = ctx.load(arm)?;
    let rss_after_load = peak_rss_bytes(libc::RUSAGE_SELF);
    for clip in &corpus.clips {
        for chunk in speech_bench::chunking::split(&clip.samples) {
            loaded
                .engine
                .chunk(&clip.samples[chunk.start..chunk.end])
                .map_err(failure)?;
        }
    }
    let load_ms = loaded.load_ms;
    let fluid = loaded.fluid_pid.is_some();
    drop(loaded);
    print(&json!({
        "arm": arm, "load_ms": load_ms, "pack_load_ms": ctx.pack_load_ms,
        "peak_rss_bytes": peak_rss_bytes(libc::RUSAGE_SELF),
        "rss_peak_at_start_bytes": rss_start, "rss_peak_after_pack_bytes": rss_after_pack,
        "rss_peak_after_arm_load_bytes": rss_after_load,
        "sidecar_peak_rss_bytes": if fluid { Some(peak_rss_bytes(libc::RUSAGE_CHILDREN)) } else { None },
        "note": "the harness always loads the W8 pack for frontend tables, decoder and tokenizer",
    }))
}

/// Paired, interleaved timing with the speech-bench schedule and calibration;
/// `own` is the candidate arm and the `ort` slot holds the opponent arm.
fn paired(args: &mut Args) -> Result<()> {
    let own_arm = arm_list(args, "own")?;
    let opponent = arm_list(args, "opponent")?;
    let ([own_arm], [opponent]) = (&own_arm[..], &opponent[..]) else {
        return Err("ARGUMENTS");
    };
    if own_arm == opponent {
        return Err("ARGUMENTS");
    }
    let corpus = corpus_args(args)?;
    let plan = Plan {
        warmup: args.number("warmup", Some(2)).map_err(|_| "ARGUMENTS")?,
        repeats: args.number("repeats", Some(2)).map_err(|_| "ARGUMENTS")?,
    };
    let baseline_path = args.path("baseline").map_err(|_| "ARGUMENTS")?;
    let baseline_sha = args.sha256("baseline-sha256").map_err(|_| "ARGUMENTS")?;
    let tolerance: f64 = args
        .number("tolerance", Some(0.05))
        .map_err(|_| "ARGUMENTS")?;
    let out = args.path("out").map_err(|_| "ARGUMENTS")?;
    let ctx = Context::from_args(args, &[own_arm, opponent])?;
    std::mem::take(args).finish().map_err(|_| "ARGUMENTS")?;
    if plan.warmup == 0 || plan.repeats == 0 || !(tolerance > 0.0 && tolerance < 0.5) {
        return Err("ARGUMENTS");
    }
    let (baseline, checksum) =
        calibration::load(&baseline_path, &baseline_sha, ctx.threads).map_err(failure)?;
    let mut rows = Rows::create(&out).map_err(failure)?;
    let mut own = ctx.load(own_arm)?;
    let mut opp = ctx.load(opponent)?;
    rows.write(&json!({
        "kind": "run",
        "schema": "speech-bench/rows/v1",
        "harness": {
            "name": "parakeet-coreml-bench", "version": env!("CARGO_PKG_VERSION"),
            "chunking_source_sha256": speech_bench::chunking_source_sha256(),
            "chunking": "src-tauri/src/parakeet/onnx/chunking.rs",
            "slots": { "own": own_arm, "ort": opponent },
        },
        "target": { "os": std::env::consts::OS, "arch": std::env::consts::ARCH },
        "host": speech_bench::host::fingerprint(),
        "threads": ctx.threads,
        "plan": { "warmup": plan.warmup, "repeats": plan.repeats,
            "schedule": "cal,first,cal,second,cal; own_first=(clip+repeat)%2==0; manifest order" },
        "calibration": {
            "workload": calibration::WORKLOAD, "baseline_sha256": baseline_sha,
            "baseline_median_ns": baseline.median_ns, "baseline_runs": baseline.runs_ns.len(),
            "checksum": baseline.checksum, "tolerance": tolerance,
        },
        "corpus": {
            "manifest_sha256": corpus.manifest_sha256, "references_sha256": corpus.references_sha256,
            "clips": corpus.clips.len(), "words": corpus.words(), "audio_seconds": corpus.audio_seconds(),
            "pcm": "mono f32le 16 kHz, same slices to both arms",
        },
        "ort": opp.identity,
        "own": own.identity,
        "load_ms": { "ort": opp.load_ms, "own": own.load_ms, "pack": ctx.pack_load_ms },
    }))
    .map_err(failure)?;
    let threads = ctx.threads;
    let mut calibrate = || {
        let (ns, sum) = calibration::measure(threads);
        if sum == checksum {
            Ok(ns)
        } else {
            Err(speech_bench::failure::CALIBRATION)
        }
    };
    let mut progress = |done: u64, total: u64| eprintln!("{done}/{total}");
    let pairs = protocol::run(
        &corpus,
        own.engine.as_mut(),
        opp.engine.as_mut(),
        plan,
        &mut calibrate,
        &mut rows,
        &mut progress,
    )
    .map_err(failure)?;
    rows.finish(pairs).map_err(failure)?;
    drop(own);
    drop(opp);
    println!("PAIRED_COMPLETE pairs={pairs}");
    Ok(())
}
