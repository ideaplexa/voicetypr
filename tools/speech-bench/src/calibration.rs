//! Fixed CPU workload timed between legs and compared with a frozen baseline.
//!
//! The workload is integer-only, L1-resident and runs on the same number of
//! threads as both arms, so its checksum is identical on every platform and
//! its time tracks clock speed, contention and throttling on the runner.

use crate::{
    corpus::{hex, sha256},
    failure::{Result, BASELINE, CALIBRATION},
    host::{fingerprint, Fingerprint},
};
use serde::{Deserialize, Serialize};
use std::{path::Path, time::Instant};

pub const WORKLOAD: &str = "speech-bench-cal-u32-4096x12000-v1";
pub const SCHEMA: &str = "speech-bench/calibration/v1";
const LANES: usize = 4096;
const ROUNDS: u32 = 12_000;

fn unit(seed: u32) -> u64 {
    let mut lanes = [0u32; LANES];
    let mut x = seed.wrapping_mul(0x9e37_79b9) | 1;
    for lane in lanes.iter_mut() {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        *lane = x;
    }
    for round in 0..ROUNDS {
        for lane in lanes.iter_mut() {
            *lane = lane.wrapping_mul(0x2c1b_3c6d).rotate_left(7) ^ round;
        }
        std::hint::black_box(&mut lanes);
    }
    lanes.iter().fold(0u64, |acc, &v| {
        acc.wrapping_mul(31).wrapping_add(u64::from(v))
    })
}

/// Runs the workload on `threads` threads; returns wall nanoseconds and checksum.
pub fn measure(threads: u32) -> (u64, u64) {
    let start = Instant::now();
    let checksum = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads).map(|t| scope.spawn(move || unit(t))).collect();
        workers
            .into_iter()
            .map(|w| w.join().unwrap_or(0))
            .fold(0u64, |acc, v| acc.rotate_left(1) ^ v)
    });
    (
        start.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64,
        checksum,
    )
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Baseline {
    pub schema: String,
    pub workload: String,
    pub threads: u32,
    pub fingerprint: Fingerprint,
    pub checksum: String,
    pub warmup: u32,
    pub runs_ns: Vec<u64>,
    pub median_ns: u64,
}

pub fn median(values: &[u64]) -> u64 {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let n = sorted.len();
    if n == 0 {
        0
    } else if !n.is_multiple_of(2) {
        sorted[n / 2]
    } else {
        sorted[n / 2 - 1] / 2 + sorted[n / 2] / 2 + (sorted[n / 2 - 1] % 2 + sorted[n / 2] % 2) / 2
    }
}

pub fn freeze(threads: u32, warmup: u32, runs: u32) -> Result<Baseline> {
    if !crate::THREADS.contains(&threads) || runs < 15 {
        return Err(crate::failure::ARGUMENTS);
    }
    let (_, checksum) = measure(threads);
    for _ in 0..warmup {
        measure(threads);
    }
    let mut runs_ns = Vec::with_capacity(runs as usize);
    for _ in 0..runs {
        let (ns, sum) = measure(threads);
        if sum != checksum {
            return Err(CALIBRATION);
        }
        runs_ns.push(ns);
    }
    Ok(Baseline {
        schema: SCHEMA.into(),
        workload: WORKLOAD.into(),
        threads,
        fingerprint: fingerprint(),
        checksum: format!("{checksum:016x}"),
        warmup,
        median_ns: median(&runs_ns),
        runs_ns,
    })
}

/// Loads a frozen baseline pinned by SHA-256 and made on this host class.
pub fn load(path: &Path, expected_sha256: &str, threads: u32) -> Result<(Baseline, u64)> {
    let bytes = crate::corpus::pinned_bytes(path, expected_sha256, BASELINE)?;
    debug_assert_eq!(hex(&sha256(&bytes)), expected_sha256);
    let baseline: Baseline = serde_json::from_slice(&bytes).map_err(|_| BASELINE)?;
    let checksum = u64::from_str_radix(&baseline.checksum, 16).map_err(|_| BASELINE)?;
    if baseline.schema != SCHEMA
        || baseline.workload != WORKLOAD
        || baseline.threads != threads
        || baseline.fingerprint != fingerprint()
        || baseline.median_ns == 0
        || baseline.median_ns != median(&baseline.runs_ns)
    {
        return Err(BASELINE);
    }
    Ok((baseline, checksum))
}

pub fn within(ns: u64, baseline_ns: u64, tolerance: f64) -> bool {
    let ratio = ns as f64 / baseline_ns as f64;
    (1.0 - tolerance..=1.0 + tolerance).contains(&ratio)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_is_platform_independent() {
        assert_eq!(
            unit(0),
            0xa133_8785_5dbe_4f75,
            "update only with a new WORKLOAD id"
        );
        let (_, two) = measure(2);
        assert_eq!(two, unit(0).rotate_left(1) ^ unit(1));
    }

    #[test]
    fn tolerance_band_is_inclusive_and_symmetric() {
        assert!(within(105, 100, 0.05));
        assert!(within(95, 100, 0.05));
        assert!(!within(106, 100, 0.05));
        assert!(!within(94, 100, 0.05));
    }

    #[test]
    fn median_handles_even_and_odd() {
        assert_eq!(median(&[3, 1, 2]), 2);
        assert_eq!(median(&[4, 1, 3, 2]), 2);
        assert_eq!(median(&[u64::MAX, u64::MAX]), u64::MAX);
    }
}
