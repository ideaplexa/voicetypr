//! The interleaved schedule.
//!
//! Warmup: `warmup` untimed rounds of both arms on clip 0, alternating order.
//! Then `repeats` passes over the corpus in manifest order. Each pair is
//! `calibration, first leg, calibration, second leg, calibration`, with the
//! closing calibration reused as the next pair's opening one, and
//! `own_first = (clip + repeat) % 2 == 0`. Both arms receive the same F32
//! slices cut by the incumbent `chunking::split`. Every leg's strict digest
//! must equal that clip's first digest for the same arm, or the run stops.

use crate::{
    chunking,
    corpus::{hex, Clip, Corpus},
    engine::Engine,
    failure::{Failure, Result, STRICT_ORT, STRICT_OWN},
    output::Rows,
    quality::{normalize, word_errors},
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::time::Instant;

#[derive(Clone, Copy, Debug)]
pub struct Plan {
    pub warmup: u32,
    pub repeats: u32,
}

struct Leg {
    ns: u64,
    stage_ns: [u64; 3],
    digest: String,
    errors: u32,
}

fn leg(engine: &mut dyn Engine, clip: &Clip) -> Result<Leg> {
    let chunks = chunking::split(&clip.samples);
    let start = Instant::now();
    let mut outputs = Vec::with_capacity(chunks.len());
    for chunk in &chunks {
        outputs.push(engine.chunk(&clip.samples[chunk.start..chunk.end])?);
    }
    let ns = start.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64;
    let mut hasher = Sha256::new();
    hasher.update(b"leg-v1\0");
    hasher.update((outputs.len() as u64).to_le_bytes());
    let mut stage_ns = [0u64; 3];
    for output in &outputs {
        hasher.update((output.strict.len() as u64).to_le_bytes());
        hasher.update(&output.strict);
        for (total, part) in stage_ns.iter_mut().zip(output.stage_ns) {
            *total = total.saturating_add(part);
        }
    }
    let text = outputs
        .iter()
        .map(|o| o.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let errors = word_errors(&clip.reference_words, &normalize(&text));
    Ok(Leg {
        ns,
        stage_ns,
        digest: hex(&hasher.finalize()),
        errors,
    })
}

fn strict(seen: &mut Option<String>, digest: &str, failure: Failure) -> Result<()> {
    match seen {
        Some(first) if first != digest => Err(failure),
        Some(_) => Ok(()),
        None => {
            *seen = Some(digest.to_owned());
            Ok(())
        }
    }
}

/// Runs warmup and every timed pair, writing one row per pair.
pub fn run(
    corpus: &Corpus,
    own: &mut dyn Engine,
    ort: &mut dyn Engine,
    plan: Plan,
    calibrate: &mut dyn FnMut() -> Result<u64>,
    rows: &mut Rows,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<u64> {
    let clips = &corpus.clips;
    let mut own_seen: Vec<Option<String>> = vec![None; clips.len()];
    let mut ort_seen: Vec<Option<String>> = vec![None; clips.len()];
    for round in 0..plan.warmup {
        let order = if round.is_multiple_of(2) {
            [true, false]
        } else {
            [false, true]
        };
        for is_own in order {
            if is_own {
                strict(&mut own_seen[0], &leg(own, &clips[0])?.digest, STRICT_OWN)?;
            } else {
                strict(&mut ort_seen[0], &leg(ort, &clips[0])?.digest, STRICT_ORT)?;
            }
        }
    }
    rows.write(&json!({ "kind": "warmup", "rounds": plan.warmup, "clip": 0 }))?;
    let total = u64::from(plan.repeats) * clips.len() as u64;
    let mut before = calibrate()?;
    let mut pairs = 0u64;
    for repeat in 0..plan.repeats {
        for (index, clip) in clips.iter().enumerate() {
            let own_first = (index + repeat as usize).is_multiple_of(2);
            let (first, middle, second) = if own_first {
                let a = leg(own, clip)?;
                let m = calibrate()?;
                (a, m, leg(ort, clip)?)
            } else {
                let a = leg(ort, clip)?;
                let m = calibrate()?;
                (a, m, leg(own, clip)?)
            };
            let after = calibrate()?;
            let (own_leg, ort_leg) = if own_first {
                (first, second)
            } else {
                (second, first)
            };
            strict(&mut own_seen[index], &own_leg.digest, STRICT_OWN)?;
            strict(&mut ort_seen[index], &ort_leg.digest, STRICT_ORT)?;
            rows.write(&json!({
                "kind": "pair",
                "pair": pairs,
                "repeat": repeat,
                "clip": index,
                "runtime_id": clip.runtime_id,
                "language": clip.language,
                "samples": clip.samples.len(),
                "words": clip.reference_words.len(),
                "own_first": own_first,
                "calibration_ns": [before, middle, after],
                "own": { "ns": own_leg.ns, "stage_ns": own_leg.stage_ns, "digest": own_leg.digest, "errors": own_leg.errors },
                "ort": { "ns": ort_leg.ns, "digest": ort_leg.digest, "errors": ort_leg.errors },
            }))?;
            before = after;
            pairs += 1;
            progress(pairs, total);
        }
    }
    Ok(pairs)
}
