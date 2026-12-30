//! Ephemeral, generation-owned nearby text. Nothing in this module enters History.
pub(crate) mod app_display_name;
mod browser_site;
pub(crate) mod cli;

pub(crate) use browser_site::frontmost_host;
mod destination;
mod hint;
mod hint_site;
#[cfg(target_os = "macos")]
pub(crate) mod macos;
#[cfg(target_os = "macos")]
mod macos_policy;
mod project_match;
mod session;
#[cfg(target_os = "windows")]
pub(crate) mod windows;
mod windows_policy;

pub(crate) use session::{
    begin, cancel, discard, peek_reference_for_speculative, reference_for_polish, reset, scope,
    stop, Session,
};

#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Status {
    Available,
    Partial,
    Disabled,
    Secure,
    Denied,
    Unsupported,
    Timeout,
    TargetChanged,
}

/// Moves with a take's transcription future and clears unused context on every
/// terminal path, including aborting the future before polling it.
pub(crate) struct Finish(pub(crate) u64);
impl Drop for Finish {
    fn drop(&mut self) {
        discard(self.0);
    }
}

pub(crate) const BUDGET: std::time::Duration = std::time::Duration::from_millis(250);

// Only one native operation may be outstanding, including one whose deadline
// expired. A stalled OS provider cannot cause an accumulation of detached work.
#[cfg(any(target_os = "macos", target_os = "windows"))]
static WORKER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg(any(target_os = "macos", target_os = "windows"))]
struct Worker;
#[cfg(any(target_os = "macos", target_os = "windows"))]
impl Worker {
    fn claim() -> Option<Self> {
        WORKER
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            )
            .ok()
            .map(|_| Self)
    }
}
#[cfg(any(target_os = "macos", target_os = "windows"))]
impl Drop for Worker {
    fn drop(&mut self) {
        WORKER.store(false, std::sync::atomic::Ordering::Release);
    }
}
