//! Remote transcription client
//!
//! HTTP client for connecting to other Voicetypr instances
//! to use their transcription capabilities.

mod error;
mod http;
mod requests;
#[cfg(test)]
mod tests;
mod timeout;
mod transport;
mod types;

#[allow(unused_imports)]
pub use error::RemoteClientError;
#[allow(unused_imports)]
pub use error::RemoteEndpoint;

#[allow(unused_imports)]
pub use requests::get_model_control;
#[allow(unused_imports)]
pub use requests::test_connection;
#[allow(unused_imports)]
pub use requests::transcribe_audio;
#[allow(unused_imports)]
pub use requests::update_model_control;

#[allow(unused_imports)]
pub use timeout::calculate_timeout_ms;
#[allow(unused_imports)]
pub use timeout::timeout_ms_for_wav_file;

#[allow(unused_imports)]
pub use transport::probe_transport;

#[allow(unused_imports)]
pub use voicetypr_core::remote_protocol::RemoteDeliveryMode;

#[allow(unused_imports)]
pub use types::RemoteServerConnection;
#[allow(unused_imports)]
pub use types::TranscriptionRequest;
#[allow(unused_imports)]
pub use types::TranscriptionSource;
