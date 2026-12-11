pub mod cache;
pub(crate) mod decode_ahead;
pub(crate) mod decode_stream;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(crate) mod eager_final;
pub mod gpu_sidecar;
pub mod languages;
pub mod manager;
#[cfg(not(all(target_os = "windows", target_arch = "aarch64")))]
pub(crate) mod threads;
pub mod transcriber;
