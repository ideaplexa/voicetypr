//! Stage 1 transcription executor.
//!
//! `transcribe_with_app` is the single entry point that resolves an
//! [`EngineSelection`] to a concrete engine and runs the job, returning the
//! existing [`TranscriptionResult`] shape or a typed [`TranscriptionError`].
//!
//! Stage 1 (plan 014) is additive: no existing callsite is rewired yet. The
//! executor fully handles `EngineSelection::Explicit` routing to the local and
//! cloud engines (Whisper / Parakeet / Cloud) by delegating to the existing
//! engine helpers. Two routes are intentionally deferred to later migration
//! stages and return a typed error if reached:
//! - `EngineSelection::HostDefault` (remote-server inbound) — Stage 4.
//! - `EngineSelection::Explicit { engine: Remote, .. }` (send-to-peer) — Stage 5 (multipart wire).
//!
//! `run_with_policy` enforces [`TimeoutPolicy`] at this seam (plan 015): an
//! interactive watchdog sets the shared cancellation flag on deadline (it never
//! aborts the blocking decode), Whisper retries, and cloud uses a network timeout.

use std::time::Duration;

#[cfg(doc)]
use crate::transcription::{
    error::TranscriptionError,
    request::{EngineSelection, TimeoutPolicy},
    TranscriptionResult,
};

pub(crate) const LOCAL_ENGINE_TIMEOUT_GRACE: Duration = Duration::from_secs(2);
/// A dictation queued for the engine longer than this says what it waits for.
const ENGINE_WAIT_CUE_AFTER: Duration = Duration::from_secs(1);

/// A warm Parakeet load takes about half a second. A load still running after this
/// is the one-time Neural Engine compile macOS redoes after an update (80-106 s).
const PARAKEET_PREPARING_AFTER: Duration = Duration::from_secs(2);

mod cloud;
mod local;
mod policy;
mod resolve;
mod route;
mod tinyasr;

#[cfg(test)]
mod tests;

pub use resolve::transcribe_with_app;

#[cfg(test)]
pub(crate) use cloud::cloud_transcription_result;
pub(crate) use cloud::ensure_cloud_task_supported;
pub(crate) use cloud::execute_cloud_attempt;
pub(crate) use policy::watchdog_budget_for;
#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
pub(crate) use route::effective_parakeet_audio_duration_ms;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(crate) use route::{parakeet_options, parakeet_transcription};
