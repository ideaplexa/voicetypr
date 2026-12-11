//! Own arm from the product crate `tools/rust-speech-cpu`.
//!
//! - `--own-engine compact-w7` (feature `product-w7`): the shipping x86
//!   AVX2/FMA pilot. Fails closed (`OWN_UNSUPPORTED`) where the crate has no
//!   backend.
//! - `--own-engine rowq8` (feature `product-w8`, crate feature `arm-bench`):
//!   the derived W8 bench pack through `Model::load_rowq8`. `--own-math` is
//!   required so a run never relies on a default.

use rust_speech_cpu::Model;
use speech_bench::{
    args::Args,
    corpus::file_sha256,
    engine::{own_strict, ChunkOutput, Engine, Own},
    failure::{Result, ARGUMENTS, OWN_MODEL, OWN_RUN},
};

struct Compact(Model);

impl Engine for Compact {
    fn chunk(&mut self, samples: &[f32]) -> Result<ChunkOutput> {
        let out = self
            .0
            .transcribe_compact(samples, &|| false)
            .map_err(|_| OWN_RUN)?;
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

fn pinned_read(path: &std::path::Path, length: u64, sha: &str) -> Result<Vec<u8>> {
    match file_sha256(path) {
        Ok((l, s)) if l == length && s == sha => std::fs::read(path).map_err(|_| OWN_MODEL),
        _ => Err(OWN_MODEL),
    }
}

pub fn own(args: &mut Args, threads: u32) -> Result<Own> {
    match args.text("own-engine")?.as_str() {
        #[cfg(feature = "product-w7")]
        "compact-w7" => compact_w7(args, threads),
        #[cfg(feature = "product-w8")]
        "rowq8" => rowq8(args, threads),
        _ => Err(ARGUMENTS),
    }
}

#[cfg(feature = "product-w7")]
fn compact_w7(args: &mut Args, threads: u32) -> Result<Own> {
    use rust_speech_cpu::{CompactW7Options, COMPACT_W7_BYTES, COMPACT_W7_SHA};
    let path = args.path("own-model")?;
    Model::require_cpu().map_err(|_| speech_bench::failure::OWN_UNSUPPORTED)?;
    let bytes = pinned_read(&path, COMPACT_W7_BYTES as u64, COMPACT_W7_SHA)?;
    let options = CompactW7Options {
        max_workers: threads,
        ..CompactW7Options::default()
    };
    let model = Model::load_compact_w7(&bytes, options).map_err(|_| OWN_MODEL)?;
    drop(bytes);
    let pool = model.worker_pool_info();
    let identity = serde_json::json!({
        "engine": "product-compact-w7",
        "model": "parakeet-v3",
        "crate": "tools/rust-speech-cpu",
        "model_sha256": COMPACT_W7_SHA,
        "model_bytes": COMPACT_W7_BYTES,
        "backend": format!("{:?}", model.backend()),
        "math": "product-fast",
        "workers": pool.workers,
        "pinned": pool.pinned,
        "threads": threads,
    });
    Ok(Own {
        engine: Box::new(Compact(model)),
        identity,
        workers: pool.workers,
    })
}

#[cfg(feature = "product-w8")]
fn model_name(model: rust_speech_cpu::RowQ8Model) -> &'static str {
    match model {
        rust_speech_cpu::RowQ8Model::ParakeetV3 => "parakeet-v3",
        rust_speech_cpu::RowQ8Model::ParakeetUltra => "parakeet-ultra",
    }
}

#[cfg(feature = "product-w8")]
fn rowq8(args: &mut Args, threads: u32) -> Result<Own> {
    use rust_speech_cpu::{Backend, Error, F32Tier, Int8Tier, Math, RowQ8Options, ROWQ8_PACKS};
    let math_label = args.text("own-math")?;
    let math = match math_label.as_str() {
        "reference" => Math::Reference,
        "fast" => Math::Fast,
        _ => return Err(ARGUMENTS),
    };
    let backend_label = args.choice(
        "own-backend",
        &["auto", "scalar", "neon", "neon-dotprod", "neon-i8mm"],
        "auto",
    )?;
    let backend = match backend_label {
        "scalar" => Backend::Scalar,
        "neon" => Backend::Neon,
        "neon-dotprod" => Backend::NeonDotprod,
        "neon-i8mm" => Backend::NeonI8mm,
        _ => Backend::Auto,
    };
    let f32_label = args.choice("own-f32", &["neon", "sme2", "auto"], "neon")?;
    let f32_tier = match f32_label {
        "sme2" => F32Tier::Sme2,
        "auto" => F32Tier::Auto,
        _ => F32Tier::Neon,
    };
    let int8_label = args.choice("own-i8", &["neon", "sme2", "auto"], "neon")?;
    let int8_tier = match int8_label {
        "sme2" => Int8Tier::Sme2,
        "auto" => Int8Tier::Auto,
        _ => Int8Tier::Neon,
    };
    let placement = args.choice("own-placement", &["performance", "neutral"], "performance")?;
    let path = args.path("own-model")?;
    let pack = match file_sha256(&path) {
        Ok((length, sha)) => ROWQ8_PACKS
            .iter()
            .find(|pack| pack.bytes as u64 == length && pack.sha256 == sha)
            .ok_or(OWN_MODEL)?,
        Err(_) => return Err(OWN_MODEL),
    };
    let bytes = pinned_read(&path, pack.bytes as u64, pack.sha256)?;
    let options = RowQ8Options {
        max_samples: 16_000 * 60,
        max_workers: threads,
        math,
        backend,
        f32_tier,
        int8_tier,
        neutral_placement: placement == "neutral",
    };
    let model = Model::load_rowq8(&bytes, options).map_err(|e| match e {
        Error::Backend => speech_bench::failure::OWN_UNSUPPORTED,
        _ => OWN_MODEL,
    })?;
    drop(bytes);
    if model.rowq8_model() != Some(pack.model) {
        return Err(OWN_MODEL);
    }
    let pool = model.worker_pool_info();
    let identity = serde_json::json!({
        "engine": "product-rowq8",
        "crate": "tools/rust-speech-cpu feature arm-bench",
        "model": model_name(pack.model),
        "pack_sha256": pack.sha256,
        "pack_bytes": pack.bytes,
        "math": math_label,
        "backend_requested": backend_label,
        "backend": format!("{:?}", model.backend()),
        "f32_tier_requested": f32_label,
        "f32_tier": format!("{:?}", model.f32_tier()),
        "int8_tier_requested": int8_label,
        "int8_tier": format!("{:?}", model.int8_tier()),
        "workers": pool.workers,
        "pinned": pool.pinned,
        "placement": placement,
        "apple_qos_applied": model.worker_qos_applied(),
        "threads": threads,
    });
    Ok(Own {
        engine: Box::new(Compact(model)),
        identity,
        workers: pool.workers,
    })
}

/// One JSON line on stdout with the own runtime's parallel-region totals for this process:
/// per site, regions, tasks and nanoseconds of wall, handoff gap, imbalance and busy time.
/// Aggregates only, never clip data.
#[cfg(feature = "trace")]
pub fn print_trace() {
    let sites: Vec<_> = rust_speech_cpu::take_handoff_trace()
        .into_iter()
        .map(|s| {
            serde_json::json!({
                "site": s.site,
                "regions": s.regions,
                "tasks": s.tasks,
                "wall_ns": s.wall_ns,
                "gap_ns": s.gap_ns,
                "imbalance_ns": s.imbalance_ns,
                "busy_ns": s.busy_ns,
            })
        })
        .collect();
    println!(
        "{}",
        serde_json::json!({ "schema": "speech-bench/handoff-trace/v1", "sites": sites })
    );
}
