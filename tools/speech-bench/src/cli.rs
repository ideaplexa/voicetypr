//! `calibrate` freezes a host baseline; `run` executes the paired benchmark.
//! Output on stdout/stderr is limited to exit codes, counters and aggregates.

use crate::{
    args::Args,
    calibration,
    corpus::{self, file_sha256},
    engine::Own,
    failure::{Failure, Result, AFFINITY, ARGUMENTS, CALIBRATION, OUTPUT, PANIC, WORKERS},
    host, ort_arm,
    output::Rows,
    protocol::{self, Plan},
};
use serde_json::{json, Value};
use std::{process::ExitCode, time::Instant};

/// Builds the own arm from the `--own-*` arguments and the shared thread count.
/// It must consume every argument it accepts and return labels without paths.
pub type OwnFactory = fn(&mut Args, u32) -> Result<Own>;

pub fn main(factory: OwnFactory) -> ExitCode {
    std::panic::set_hook(Box::new(|_| eprintln!("{}", PANIC.0)));
    let mut items = std::env::args_os().skip(1);
    let command = items.next();
    let result =
        Args::parse(items).and_then(|args| match command.as_ref().and_then(|c| c.to_str()) {
            Some("calibrate") => calibrate(args),
            Some("run") => run(args, factory),
            _ => Err(ARGUMENTS),
        });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure(code)) => {
            eprintln!("{code}");
            ExitCode::FAILURE
        }
    }
}

fn threads(args: &mut Args) -> Result<u32> {
    let threads = args.number("threads", None)?;
    if crate::THREADS.contains(&threads) {
        Ok(threads)
    } else {
        Err(ARGUMENTS)
    }
}

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

fn calibrate(mut args: Args) -> Result<()> {
    let threads = threads(&mut args)?;
    let runs = args.number("runs", Some(31))?;
    let warmup = args.number("warmup", Some(5))?;
    let tolerance = args.number("tolerance", Some(0.05))?;
    let out = args.path("out")?;
    args.finish()?;
    let baseline = calibration::freeze(threads, warmup, runs)?;
    let mut bytes = serde_json::to_vec_pretty(&baseline).map_err(|_| OUTPUT)?;
    bytes.push(b'\n');
    let mut file = crate::output::create(&out).map_err(|_| OUTPUT)?;
    std::io::Write::write_all(&mut file, &bytes).map_err(|_| OUTPUT)?;
    file.sync_all().map_err(|_| OUTPUT)?;
    let within = baseline
        .runs_ns
        .iter()
        .filter(|&&ns| calibration::within(ns, baseline.median_ns, tolerance))
        .count();
    let summary = json!({
        "baseline_sha256": corpus::hex(&corpus::sha256(&bytes)),
        "threads": threads,
        "median_ns": baseline.median_ns,
        "min_ns": baseline.runs_ns.iter().min(),
        "max_ns": baseline.runs_ns.iter().max(),
        "runs": runs,
        "runs_within_tolerance": within,
        "tolerance": tolerance,
        "fingerprint": baseline.fingerprint,
    });
    println!("{summary}");
    Ok(())
}

fn run(mut args: Args, factory: OwnFactory) -> Result<()> {
    let mut own_args = args.split_prefix("own-");
    let threads = threads(&mut args)?;
    let manifest = args.path("manifest")?;
    let manifest_sha256 = args.sha256("manifest-sha256")?;
    let references = args.path("references")?;
    let references_sha256 = args.sha256("references-sha256")?;
    let ort_library = args.path("ort-lib")?;
    let ort_models = args.path("ort-models")?;
    let ort_config = ort_arm::Config {
        intra_threads: threads,
        spin: match args.choice("ort-spin", &["default", "on", "off"], "default")? {
            "on" => ort_arm::Spin::On,
            "off" => ort_arm::Spin::Off,
            _ => ort_arm::Spin::Default,
        },
        dynamic_block_base: args
            .opt_text("ort-dynamic-block-base")?
            .map(|v| v.parse())
            .transpose()
            .map_err(|_| ARGUMENTS)?,
    };
    let plan = Plan {
        warmup: args.number("warmup", Some(2))?,
        repeats: args.number("repeats", Some(3))?,
    };
    let baseline_path = args.path("baseline")?;
    let baseline_sha256 = args.sha256("baseline-sha256")?;
    let tolerance: f64 = args.number("tolerance", Some(0.05))?;
    let out = args.path("out")?;
    args.finish()?;
    if plan.warmup == 0 || plan.repeats == 0 || !(tolerance > 0.0 && tolerance < 0.5) {
        return Err(ARGUMENTS);
    }

    let cpus = crate::available_cpus();
    if threads > cpus {
        return Err(AFFINITY);
    }
    let (baseline, checksum) = calibration::load(&baseline_path, &baseline_sha256, threads)?;
    let corpus = corpus::load(&manifest, &manifest_sha256, &references, &references_sha256)?;
    let mut rows = Rows::create(&out)?;

    let started = Instant::now();
    let (mut ort, ort_identity) = ort_arm::load(&ort_library, &ort_models, ort_config)?;
    let ort_load_ms = ms(started);
    let started = Instant::now();
    let Own {
        engine: mut own,
        identity: own_identity,
        workers: own_workers,
    } = factory(&mut own_args, threads)?;
    let own_load_ms = ms(started);
    own_args.finish()?;
    if own_identity
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("parakeet-v3")
        != ort_identity["model"]
    {
        return Err(ARGUMENTS);
    }
    if own_workers != threads {
        return Err(WORKERS);
    }
    if crate::available_cpus() != cpus {
        return Err(AFFINITY);
    }

    let ort_library_bytes = file_sha256(&ort_library).map_err(|_| OUTPUT)?.0;
    rows.write(&json!({
        "kind": "run",
        "schema": "speech-bench/rows/v1",
        "harness": {
            "version": env!("CARGO_PKG_VERSION"),
            "source_commit": option_env!("SPEECH_BENCH_SOURCE_COMMIT"),
            "chunking_source_sha256": crate::chunking_source_sha256(),
            "chunking": "src-tauri/src/parakeet/onnx/chunking.rs",
        },
        "target": { "os": std::env::consts::OS, "arch": std::env::consts::ARCH },
        "host": host::fingerprint(),
        "threads": threads,
        "workers": {
            "own": own_workers,
            "ort_intra_op": threads,
            "available_cpus": cpus,
            "rule": "own workers == ORT intra-op threads (caller included) == --threads; CPU set unchanged by loads and run",
        },
        "plan": {
            "warmup": plan.warmup,
            "repeats": plan.repeats,
            "schedule": "cal,first,cal,second,cal; own_first=(clip+repeat)%2==0; manifest order",
        },
        "calibration": {
            "workload": calibration::WORKLOAD,
            "baseline_sha256": baseline_sha256,
            "baseline_median_ns": baseline.median_ns,
            "baseline_runs": baseline.runs_ns.len(),
            "checksum": baseline.checksum,
            "tolerance": tolerance,
        },
        "corpus": {
            "manifest_sha256": corpus.manifest_sha256,
            "references_sha256": corpus.references_sha256,
            "clips": corpus.clips.len(),
            "words": corpus.words(),
            "audio_seconds": corpus.audio_seconds(),
            "pcm": "mono f32le 16 kHz, same slices to both arms",
        },
        "ort": ort_identity,
        "ort_library_bytes": ort_library_bytes,
        "own": own_identity,
        "load_ms": { "ort": ort_load_ms, "own": own_load_ms },
    }))?;

    let mut calibrate = || {
        let (ns, sum) = calibration::measure(threads);
        if sum == checksum {
            Ok(ns)
        } else {
            Err(CALIBRATION)
        }
    };
    let mut progress = |done: u64, total: u64| eprintln!("{done}/{total}");
    let pairs = protocol::run(
        &corpus,
        own.as_mut(),
        &mut ort,
        plan,
        &mut calibrate,
        &mut rows,
        &mut progress,
    )?;
    if crate::available_cpus() != cpus {
        return Err(AFFINITY);
    }
    rows.finish(pairs)?;
    println!("SPEECH_BENCH_COMPLETE pairs={pairs}");
    Ok(())
}
