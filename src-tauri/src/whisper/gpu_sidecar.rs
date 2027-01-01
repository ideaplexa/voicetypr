#![cfg_attr(not(target_os = "windows"), allow(dead_code, unused_imports))]

mod client;
mod diagnostics;
mod paths;
mod process;
mod protocol;
#[cfg(test)]
mod refusal_tests;
#[cfg(test)]
mod tests;

pub(crate) use client::SIDECAR_ABORT_ERROR;
pub use client::{AccelerationRuntimeStatus, GpuSidecarClient, GpuTranscribeRequest};
pub(crate) use diagnostics::is_permanent_gpu_refusal_code;

#[cfg(any(test, target_os = "windows"))]
impl GpuSidecarClient {
    pub(crate) async fn unload_if_idle(&self) -> bool {
        // Every request owns this slot through its last reply. Never set
        // abort_requested or wait for an in-flight lease to be returned.
        let Ok(mut slot) = self.process.try_lock() else {
            return false;
        };
        let Some(mut process) = slot.take() else {
            return false;
        };
        process.kill_and_wait().await;
        true
    }
}

#[cfg(test)]
use client::{
    should_attempt_vulkan_warm_on_preload, should_attempt_vulkan_warm_on_preload_with_refusal,
};

#[cfg(test)]
use diagnostics::classify_gpu_error;
#[cfg(test)]
use paths::sidecar_search_dirs;
#[cfg(test)]
use process::{
    drain_reply, ensure_sidecar_spawn_prerequisites, send_cancel, GpuSidecarProcess, InFlight,
    ProcessLease, StopInPlace, CANCEL_GRACE,
};
#[cfg(test)]
use protocol::{
    parse_response, seconds_to_duration_ms, sidecar_error,
    sidecar_segments_to_transcription_segments, transcription_timeout_for_duration, SidecarRequest,
    SidecarResponse, SidecarSegment, DEFAULT_TRANSCRIPTION_TIMEOUT, MAX_TRANSCRIPTION_TIMEOUT_SECS,
    MIN_TRANSCRIPTION_TIMEOUT_SECS, PROBE_REQUEST_TIMEOUT, SIDECAR_ERROR_CODES,
};
