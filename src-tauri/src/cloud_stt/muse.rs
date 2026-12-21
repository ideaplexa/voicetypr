//! Muse Voice Transcribe batch and live transcription over its realtime WebSocket API.
//! Wire reference: https://dev.meta.ai/docs/api-reference/voice/realtime

mod audio;
mod input;
mod protocol;
mod transcribe;
mod transport;
mod types;
mod validate;
pub(crate) mod ws;

pub(crate) use transcribe::transcribe;
pub(super) use transcribe::transcribe_typed;
#[cfg(test)]
pub(super) use transcribe::transcribe_typed_at;
pub(crate) use types::MuseTranscript;
pub(crate) use types::{MuseConfig, MuseError, MODEL};
pub(crate) use validate::validate_key;

#[cfg(test)]
use crate::cloud_stt::common;
#[cfg(test)]
use futures_util::{SinkExt, StreamExt};
#[cfg(test)]
use input::keywords;
#[cfg(test)]
use std::time::Duration;
#[cfg(test)]
use tokio::time::timeout;
#[cfg(test)]
use tokio_tungstenite::tungstenite::{
    http::header::AUTHORIZATION, protocol::frame::coding::CloseCode, Message,
};
#[cfg(test)]
use transcribe::{is_muse_wav, stt_error, transcribe_with_read_timeout};
#[cfg(test)]
use transport::upgrade_request;
#[cfg(test)]
use types::{
    CHUNK_BYTES, CHUNK_MS, MAX_KEYWORDS, MAX_KEYWORD_CHARS, MAX_MESSAGE_BYTES, MAX_WAV_BYTES,
    SAMPLE_RATE,
};
#[cfg(test)]
use validate::{validate_key_at, validation_error};

#[cfg(test)]
#[allow(clippy::result_large_err)] // Tungstenite's upgrade callback requires ErrorResponse.
mod tests;
#[cfg(test)]
mod ws_tests;
