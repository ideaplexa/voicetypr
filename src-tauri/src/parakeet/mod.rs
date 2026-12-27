pub mod download;
pub mod error;
pub(crate) mod keep_warm;
/// Windows ONNX live preview; portable so it is tested on every platform.
#[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
pub(crate) mod live_preview;
pub mod manager;
pub mod messages;
pub mod models;
pub(crate) mod nano_metal;
#[cfg(test)]
mod nano_metal_catalog_tests;
pub(crate) mod onnx;
pub(crate) mod pins;
pub(crate) mod preload;
pub mod sidecar;

pub use manager::{ParakeetManager, ParakeetModelStatus};
