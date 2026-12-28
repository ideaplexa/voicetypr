use serde::{Deserialize, Serialize};
use voicetypr_core::remote_protocol::RemoteDeliveryMode;

/// Source of audio for transcription (affects timeout calculation)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TranscriptionSource {
    /// Live recording from microphone
    LiveRecording,
    /// Uploaded audio/video file
    Upload,
}

/// Connection configuration for a remote Voicetypr server
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RemoteServerConnection {
    #[serde(default)]
    pub fingerprint: Option<String>,
    #[serde(default)]
    pub plaintext_allowed: bool,
    /// Hostname or IP address
    pub host: String,
    /// Port number
    pub port: u16,
    /// Optional password for authentication
    pub password: Option<String>,
}

impl RemoteServerConnection {
    /// Create a new remote server connection
    pub fn new(host: String, port: u16, password: Option<String>) -> Self {
        Self {
            fingerprint: None,
            plaintext_allowed: false,
            host,
            port,
            password,
        }
    }

    pub fn from_saved(saved: &super::super::settings::SavedConnection) -> Self {
        Self::new(saved.host.clone(), saved.port, saved.password.clone()).with_trust(
            saved.tls.as_ref().map(|p| p.fingerprint.clone()),
            saved.plaintext_allowed,
        )
    }

    pub fn with_trust(mut self, fingerprint: Option<String>, plaintext_allowed: bool) -> Self {
        self.plaintext_allowed = fingerprint.is_none() && plaintext_allowed;
        self.fingerprint = fingerprint;
        self
    }

    fn base_url(&self) -> String {
        let scheme = if self.fingerprint.is_some() {
            "https"
        } else {
            "http"
        };
        let host = &self.host;
        let port = self.port;
        if host.contains(':') {
            format!("{scheme}://[{host}]:{port}")
        } else {
            format!("{scheme}://{host}:{port}")
        }
    }

    /// Get the URL for the status endpoint
    pub fn status_url(&self) -> String {
        format!("{}/api/v1/status", self.base_url())
    }

    /// Get the URL for the transcribe endpoint
    pub fn transcribe_url(&self) -> String {
        format!("{}/api/v1/transcribe", self.base_url())
    }

    /// Get the URL for the remote model-control endpoint
    pub fn model_control_url(&self) -> String {
        format!("{}/api/v1/control/models", self.base_url())
    }

    #[cfg(test)]
    pub fn display_name(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

/// Request to transcribe audio
#[derive(Debug, Clone)]
pub struct TranscriptionRequest {
    /// Raw audio data (WAV format)
    pub audio_data: Vec<u8>,
    #[cfg(test)]
    /// Source of the audio (affects timeout)
    pub source: TranscriptionSource,
    /// Optional spoken language hint for the remote engine.
    pub spoken_language: Option<String>,
    /// Optional transcription task (`transcribe` or `translate_to_english`).
    pub transcription_task: Option<String>,
    /// Optional privacy-preserving request context for engines that advertise support.
    pub context: Option<String>,
    /// Optional result delivery mode requested from the host.
    pub delivery: Option<RemoteDeliveryMode>,
}

impl TranscriptionRequest {
    /// Create a new transcription request
    pub fn new(audio_data: Vec<u8>, source: TranscriptionSource) -> Self {
        #[cfg(not(test))]
        let _ = source;
        Self {
            audio_data,
            #[cfg(test)]
            source,
            spoken_language: None,
            transcription_task: None,
            context: None,
            delivery: None,
        }
    }

    pub fn with_language_and_task(
        mut self,
        spoken_language: Option<String>,
        transcription_task: Option<String>,
    ) -> Self {
        self.spoken_language = spoken_language;
        self.transcription_task = transcription_task;
        self
    }

    pub fn with_context(mut self, context: Option<String>) -> Self {
        self.context = context;
        self
    }

    pub fn with_delivery(mut self, delivery: Option<RemoteDeliveryMode>) -> Self {
        self.delivery = delivery;
        self
    }
}
