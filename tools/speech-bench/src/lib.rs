//! Paired, interleaved CPU benchmark of stock ONNX Runtime against an own engine.
//!
//! Nothing here writes audio, transcripts, references, file paths or keys to
//! stdout, stderr or the rows file. Rows carry digests, counts and times only.

pub mod args;
pub mod calibration;
#[path = "../../../src-tauri/src/parakeet/onnx/chunking.rs"]
pub mod chunking;
#[cfg(feature = "ort")]
pub mod cli;
pub mod corpus;
pub mod engine;
pub mod failure;
pub mod host;
#[cfg(feature = "ort")]
pub mod ort_arm;
pub mod output;
pub mod protocol;
pub mod quality;

/// Thread budgets a run may use: one to ten performance cores.
pub const THREADS: std::ops::RangeInclusive<u32> = 1..=10;

/// CPUs this thread may run on now (Linux: affinity and cgroup quota).
pub fn available_cpus() -> u32 {
    std::thread::available_parallelism().map_or(0, |n| n.get() as u32)
}

/// SHA-256 of the incumbent chunking source compiled into this harness.
pub fn chunking_source_sha256() -> String {
    corpus::hex(&corpus::sha256(include_bytes!(
        "../../../src-tauri/src/parakeet/onnx/chunking.rs"
    )))
}
