//! Pure cloud speech-to-text protocol layer for Voicetypr.
//!
//! Contains HTTP/WebSocket transports, audio framing/resampling, submission
//! guards, TLS setup, and provider wire codecs without Tauri, settings stores,
//! or desktop UI dependencies.

use serde::{Deserialize, Serialize};

pub mod assemblyai;
pub mod cohere;
pub mod common;
pub mod deepgram;
pub mod deepgram_rt;
pub mod deepgram_ws;
pub mod gemini;
pub mod gemini_ws;
pub mod groq;
pub mod muse;
pub mod openai;
pub mod openai_ws;
pub mod pcm16;
pub mod resampler;
pub mod soniox;
pub mod soniox_rt;
pub mod soniox_tokens;
pub mod soniox_ws;
pub mod tls;
pub mod ws_audio;
pub mod ws_session;

/// Canonical refusal copy for `SttError::SourceChanged`, re-exported by the
/// desktop app (`recording::origin::REFUSED`) so the literal has one owner.
pub const SOURCE_CHANGED_REFUSED: &str =
    "The original source isn’t available. Reconnect it or choose an on-device model.";

/// Style-hint prefix prepended by the app's Whisper prompt compiler for
/// English speech, re-exported by `writing::vocabulary` so the literal has one
/// owner.
pub const WHISPER_STYLE_HINT: &str = "Hello, this is a well-punctuated transcript.";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscriptionWord {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f32>,
}

/// Transcript returned by a cloud provider, optionally with per-word speaker data.
#[derive(Debug, Clone)]
pub struct CloudTranscript {
    pub text: String,
    pub words: Vec<TranscriptionWord>,
    /// True only when the adapter actually sent the style hint in its prompt.
    pub whisper_style_hint_sent: bool,
    /// The successful Gemini request used native SMART transcription.
    pub gemini_smart_cleanup: bool,
}

impl From<String> for CloudTranscript {
    fn from(text: String) -> Self {
        Self {
            text,
            words: vec![],
            whisper_style_hint_sent: false,
            gemini_smart_cleanup: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SonioxContextField {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SonioxContext {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub general: Vec<SonioxContextField>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub terms: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}
