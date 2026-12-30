//! Server lifecycle management for remote transcription
//!
//! Handles starting and stopping the HTTP server when sharing is enabled/disabled.

mod handle;
mod manager;
pub(crate) mod pairing;
mod status;
#[cfg(test)]
mod tests;
mod tls_stream;
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
mod whisper_cache;

pub use handle::BindingResult;
#[allow(unused_imports)]
pub use handle::ServerHandle;

pub use manager::RemoteServerManager;

pub use status::SharingStatus;

#[allow(unused_imports)]
pub(crate) use tls_stream::tls_incoming;
#[allow(unused_imports)]
pub(crate) use tls_stream::tls_incoming_with_timeouts;
#[allow(unused_imports)]
pub(crate) use tls_stream::PermittedTlsStream;

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
pub(crate) use whisper_cache::remote_whisper_cache_handle;
