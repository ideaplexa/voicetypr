//! Harness binary with the VOIC-41 research runtime (commit 0bbb75a) as the own
//! arm: the pre-seam incumbent W8 baseline.
//!
//! Policies (labels in the rows say exactly which one ran):
//! - `w8-affine-l17`: RowQ8 GGUF, the baseline W8 affine table on the nine
//!   affine projections of every encoder layer except 17, layer 17 in F32 from
//!   the original F32 GGUF; joint and decoder stay RowQ8. This is VOIC-41's W8
//!   reference. On ARM the affine tiles run the scalar kernel (the research
//!   crate has no NEON affine kernel); `affine_kernel` records it.
//! - `rowq8`: the RowQ8 GGUF alone, no affine table and no F32 layer 17.
//!
//! Math `reference` is the pinned libm soft-float policy. `fast` exists only on
//! x86_64 AVX2/FMA in this commit and fails closed elsewhere.

use rust_speech_cpu::{Backend, Frontend, LoadOptions, MathMode, Model, Precision};
use serde_json::json;
use speech_bench::{
    args::Args,
    corpus::file_sha256,
    engine::{own_strict, ChunkOutput, Engine, Own},
    failure::{Result, ENVIRONMENT, OWN_MODEL, OWN_RUN, OWN_UNSUPPORTED},
};

const SOURCE_COMMIT: &str = "0bbb75a5a94ef03e27e2c268f3effc64cfc5dc0f";
const ROWQ8: (u64, &str) = (
    906_320_672,
    "c909799d578c3840bf2ec160bde26641a658d912e80ece2f85d6bb25b8b7dd93",
);
const F32: (u64, &str) = (
    2_509_144_992,
    "3cace5a1c52bbe7316f0ebdc5bdd91261d6f42970a55dc618198d8ea2866269d",
);
const MAX_SAMPLES: u32 = 16_000 * 60;

struct Research {
    model: Model,
    generation: u64,
}

impl Engine for Research {
    fn chunk(&mut self, samples: &[f32]) -> Result<ChunkOutput> {
        self.generation += 1;
        let session = self.model.session(self.generation).map_err(|_| OWN_RUN)?;
        session.feed(samples, true).map_err(|_| OWN_RUN)?;
        let out = session.result().map_err(|_| OWN_RUN)?;
        let steps = out.steps.iter().map(|s| {
            [
                s.frame,
                s.token,
                s.token_runner_up,
                s.token_margin.to_bits(),
                s.duration,
                s.duration_runner_up,
                s.duration_margin.to_bits(),
                s.advanced_frames,
                s.forced_symbol_limit,
            ]
        });
        Ok(ChunkOutput {
            strict: own_strict(&out.tokens, steps, &out.text),
            text: out.text,
            stage_ns: out.stage_ns,
        })
    }
}

fn pinned(path: &std::path::Path, (length, sha): (u64, &str)) -> Result<()> {
    match file_sha256(path) {
        Ok((l, s)) if l == length && s == sha => Ok(()),
        _ => Err(OWN_MODEL),
    }
}

fn own(args: &mut Args, threads: u32) -> Result<Own> {
    if std::env::vars_os().any(|(k, _)| k.to_string_lossy().starts_with("VT_")) {
        return Err(ENVIRONMENT);
    }
    let policy = args.choice("own-policy", &["w8-affine-l17", "rowq8"], "w8-affine-l17")?;
    let math = args.choice("own-math", &["reference", "fast"], "reference")?;
    let backend = match args.choice(
        "own-backend",
        &["auto", "scalar", "neon-dotprod", "avx2"],
        "auto",
    )? {
        "scalar" => Backend::Scalar,
        "neon-dotprod" => Backend::NeonDotprod,
        "avx2" => Backend::Avx2,
        _ => Backend::Auto,
    };
    let gguf = args.path("own-model")?;
    if !matches!(threads, 1 | 2 | 4 | 8) {
        return Err(OWN_UNSUPPORTED);
    }
    let (affine, layer17) = if policy == "w8-affine-l17" {
        (
            Some(args.path("own-affine")?),
            Some(args.path("own-layer17")?),
        )
    } else {
        (None, None)
    };
    pinned(&gguf, ROWQ8)?;
    if let Some(path) = &layer17 {
        pinned(path, F32)?;
    }
    let bytes = std::fs::read(&gguf).map_err(|_| OWN_MODEL)?;
    let options = LoadOptions {
        precision: Precision::RowQ8,
        frontend: Frontend::GgmlPinned,
        backend,
        max_samples: MAX_SAMPLES,
        threads,
    };
    let unsupported = |e: rust_speech_cpu::Error| {
        if e == rust_speech_cpu::Error::Backend {
            OWN_UNSUPPORTED
        } else {
            OWN_MODEL
        }
    };
    let mut model = match &affine {
        Some(table) => {
            Model::load_affine_benchmark(&bytes, options, table)
                .map_err(unsupported)?
                .0
        }
        None => Model::load(&bytes, options).map_err(unsupported)?,
    };
    drop(bytes);
    if let Some(path) = &layer17 {
        model.set_benchmark_layer17(path).map_err(|_| OWN_MODEL)?;
    }
    let math_label = if math == "fast" {
        model
            .set_benchmark_math(MathMode::Fast)
            .map_err(|_| OWN_UNSUPPORTED)?;
        "fast-f32-avx2-fma-v1"
    } else {
        "libm-0.2.16-soft-selected-v1"
    };
    let identity = json!({
        "engine": "research-rowq8",
        "source_commit": SOURCE_COMMIT,
        "policy": policy,
        "precision": "rowq8",
        "frontend": "ggml-pinned",
        "rowq8_gguf": { "bytes": ROWQ8.0, "sha256": ROWQ8.1 },
        "affine_table_sha256": affine.as_ref().map(|_| rust_speech_cpu::AFFINE_FIXTURE_SHA256),
        "affine_replay": affine.as_ref().map(|_| "baseline"),
        "affine_kernel": affine.as_ref().map(|_| model.affine_benchmark_kernel()),
        "layer17_f32_gguf": layer17.as_ref().map(|_| json!({ "bytes": F32.0, "sha256": F32.1 })),
        "backend_requested": format!("{backend:?}"),
        "backend": format!("{:?}", model.backend()),
        "math": math_label,
        "threads": threads,
        "pinned_worker_masks": model.benchmark_worker_affinity().len(),
    });
    Ok(Own {
        engine: Box::new(Research {
            model,
            generation: 0,
        }),
        identity,
        workers: threads,
    })
}

fn main() -> std::process::ExitCode {
    speech_bench::cli::main(own)
}
