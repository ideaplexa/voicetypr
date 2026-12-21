use std::path::Path;
use std::time::Duration;

use serde::Serialize;

pub(super) const DEFAULT_ENDPOINT: &str = "wss://api.meta.ai/v1/asr/realtime";
pub(crate) const MODEL: &str = "muse-voice-transcribe-1.0";

impl From<crate::cloud_stt::pcm16::Pcm16Error> for MuseError {
    fn from(_: crate::cloud_stt::pcm16::Pcm16Error) -> Self {
        Self::BadRequest
    }
}

pub(super) const SAMPLE_RATE: usize = 16_000;
pub(super) const CHUNK_MS: u64 = 80;
pub(super) const CHUNK_BYTES: usize = SAMPLE_RATE * 2 * CHUNK_MS as usize / 1000;
pub(super) const MAX_PCM_BYTES: usize = SAMPLE_RATE * 2 * 600;
pub(super) const MAX_WAV_BYTES: usize = MAX_PCM_BYTES + 64 * 1024;
pub(super) const MAX_VOCAB_BYTES: usize = 64 * 1024;
pub(super) const MAX_KEYWORDS: usize = 100;
pub(super) const MAX_KEYWORD_CHARS: usize = 64;
pub(super) const MAX_MESSAGE_BYTES: usize = 64 * 1024;
pub(super) const MAX_TRANSCRIPT_BYTES: usize = 256 * 1024;
pub(super) const MAX_TURNS: usize = 2048;
pub(super) const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub(super) const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(8);
pub(super) const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const READ_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum MuseError {
    #[error("Muse authentication failed")]
    Auth,
    #[error("Muse rate limit reached")]
    RateLimited,
    #[error("Invalid Muse request")]
    BadRequest,
    #[error("Muse connection or response timed out")]
    Timeout,
    #[error("Unexpected Muse WebSocket protocol response")]
    Protocol,
    #[error("Muse service or network unavailable")]
    Network,
    #[error("Muse requires a readable, nonempty 16 kHz mono 16-bit PCM WAV")]
    InvalidWav,
    #[error("Muse WAV exceeds the file size or ten-minute audio limit")]
    OversizedAudio,
    #[error("Muse vocabulary must be readable UTF-8 of at most 64 KiB")]
    InvalidVocabulary,
}

impl MuseError {
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::Auth => "auth",
            Self::RateLimited => "rate_limited",
            Self::BadRequest => "bad_request",
            Self::Timeout => "timeout",
            Self::Protocol => "protocol",
            Self::Network => "network",
            Self::InvalidWav => "invalid_wav",
            Self::OversizedAudio => "oversized_audio",
            Self::InvalidVocabulary => "invalid_vocabulary",
        }
    }
}

pub(crate) struct MuseConfig<'a> {
    pub api_key: &'a str,
    pub endpoint: Option<&'a str>,
    pub language: Option<&'a str>,
    pub vocabulary_file: Option<&'a Path>,
    pub keywords: Option<Vec<String>>,
}

#[derive(Serialize)]
pub(crate) struct MuseTranscript {
    pub text: String,
    pub audio_duration_ms: u64,
    pub formatted: bool,
    pub needs_polish: bool,
}
