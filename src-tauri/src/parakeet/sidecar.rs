#![allow(dead_code)]

mod coverage;
pub use coverage::ParakeetStreamFinalReport;

#[path = "sidecar_client.rs"]
mod client;
#[path = "sidecar_process.rs"]
mod process;
#[path = "sidecar_protocol.rs"]
mod protocol;
#[path = "sidecar_stream.rs"]
mod stream;
#[path = "sidecar_stream_types.rs"]
mod stream_types;

pub use client::ParakeetClient;
#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
pub(crate) use client::SlotRun;
#[allow(unused_imports)]
pub use process::ParakeetSidecar;
#[cfg_attr(
    all(target_os = "windows", target_arch = "x86_64"),
    allow(unused_imports)
)]
pub(crate) use protocol::validate_load_response;
pub(in crate::parakeet) use stream_types::StreamActive;
#[cfg_attr(target_os = "windows", allow(unused_imports))]
pub(crate) use stream_types::StreamWarmer;
pub use stream_types::{ParakeetStreamHandle, ParakeetStreamOpenRequest, ParakeetStreamPartial};

#[cfg(test)]
use crate::parakeet::error::ParakeetError;
#[cfg(test)]
use client::{HeldSlot, LoadingModel};
#[cfg(test)]
use coverage::StreamEnd;
#[cfg(test)]
use protocol::{
    dispatch_cancellable, extract_json_payload, is_benign_coreml_shape_probe, parse_response_line,
    request_with_timeout,
};
#[cfg(test)]
use stream_types::{
    drain_buffered_preview_chunks, finalize_terminal_command_sequence, StreamTerminalControl,
};

#[cfg(all(test, unix))]
mod blocked_preview_tests;
#[cfg(any(all(test, unix), all(target_os = "macos", target_arch = "aarch64")))]
mod coreml_slot;
mod transport;

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(crate) use coreml_slot::CoremlLoadPhase;

#[cfg(test)]
#[path = "sidecar_swift_log_tests.rs"]
mod swift_log_tests;

#[cfg(test)]
#[path = "sidecar_tests.rs"]
mod tests;
