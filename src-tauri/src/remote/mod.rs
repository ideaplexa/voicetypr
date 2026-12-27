//! Remote transcription module
//!
//! This module provides functionality for sharing transcription capabilities
//! between Voicetypr instances over the network.

pub mod client;
pub mod discovery;
pub mod http;
pub mod lifecycle;
pub mod model_control;
pub mod paste;
pub mod server;
pub mod settings;
mod stream;
pub(crate) mod stream_client;
pub mod transcription;
mod upload;

#[cfg(test)]
mod integration_tests;

#[cfg(test)]
mod concurrent_tests;

#[cfg(test)]
mod tls_tests;
