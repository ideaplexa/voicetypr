#![cfg_attr(not(target_os = "windows"), allow(dead_code, unused_imports))]

mod client;
mod diagnostics;
mod paths;
mod process;
mod protocol;
#[cfg(test)]
mod tests;

pub(crate) use client::SIDECAR_ABORT_ERROR;
pub use client::{AccelerationRuntimeStatus, GpuSidecarClient, GpuTranscribeRequest};

#[cfg(test)]
use client::should_attempt_vulkan_warm_on_preload;

#[cfg(test)]
use diagnostics::classify_gpu_error;
#[cfg(test)]
use paths::sidecar_search_dirs;
#[cfg(test)]
use process::{
    drain_reply, send_cancel, GpuSidecarProcess, InFlight, ProcessLease, StopInPlace, CANCEL_GRACE,
};
#[cfg(test)]
use protocol::{
    parse_response, seconds_to_duration_ms, sidecar_error,
    sidecar_segments_to_transcription_segments, transcription_timeout_for_duration, SidecarRequest,
    SidecarResponse, SidecarSegment, CONTROL_REQUEST_TIMEOUT, DEFAULT_TRANSCRIPTION_TIMEOUT,
    MAX_TRANSCRIPTION_TIMEOUT_SECS, MIN_TRANSCRIPTION_TIMEOUT_SECS,
};
