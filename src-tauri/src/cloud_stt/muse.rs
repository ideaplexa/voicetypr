//! Muse Voice Transcribe batch transcription over its realtime WebSocket API.
//! Wire reference: https://dev.meta.ai/docs/api-reference/voice/realtime

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Cursor, Read};
use std::path::Path;
use std::time::Duration;

use crate::cloud_stt::common;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::time::{sleep, timeout};
use tokio_tungstenite::tungstenite::{
    client::IntoClientRequest,
    handshake::client::Request,
    http::{header::AUTHORIZATION, HeaderValue},
    protocol::{frame::coding::CloseCode, WebSocketConfig},
    Error as WsError, Message,
};

const DEFAULT_ENDPOINT: &str = "wss://api.meta.ai/v1/asr/realtime";
pub(crate) const MODEL: &str = "muse-voice-transcribe-1.0";
const SAMPLE_RATE: usize = 16_000;
const CHUNK_MS: u64 = 80;
const CHUNK_BYTES: usize = SAMPLE_RATE * 2 * CHUNK_MS as usize / 1000;
const MAX_PCM_BYTES: usize = SAMPLE_RATE * 2 * 600;
const MAX_WAV_BYTES: usize = MAX_PCM_BYTES + 64 * 1024;
const MAX_VOCAB_BYTES: usize = 64 * 1024;
const MAX_KEYWORDS: usize = 100;
const MAX_KEYWORD_CHARS: usize = 64;
const MAX_MESSAGE_BYTES: usize = 64 * 1024;
const MAX_TRANSCRIPT_BYTES: usize = 256 * 1024;
const MAX_TURNS: usize = 2048;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(8);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const READ_TIMEOUT: Duration = Duration::from_secs(15);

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

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Handshake<'a> {
    authorization: Authorization<'a>,
    audio_encoding: &'static str,
    model: &'static str,
    mode: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    language_bias: Option<[&'static str; 1]>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    keywords: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Authorization<'a> {
    access_token: &'a str,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum ClientEvent {
    EndStream,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum HandshakeReply {
    Event(ServerEvent),
    Ack(HandshakeAck),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HandshakeAck {
    session_id: String,
}

#[derive(Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum ServerEvent {
    SpeechStart {
        turn_id: i32,
    },
    SpeechComplete {
        turn_id: i32,
        transcript: String,
    },
    Error {
        error_type: Option<String>,
        error_code: Option<String>,
    },
    #[serde(other)]
    Other,
}

fn language_name(language: Option<&str>) -> Result<Option<&'static str>, MuseError> {
    let name = match language
        .unwrap_or("auto")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "auto" => return Ok(None),
        "ar" => "Arabic",
        "bn" => "Bengali",
        "nl" => "Dutch",
        "en" => "English",
        "fr" => "French",
        "de" => "German",
        "he" => "Hebrew",
        "hi" => "Hindi",
        "id" => "Indonesian",
        "it" => "Italian",
        "ja" => "Japanese",
        "kn" => "Kannada",
        "ko" => "Korean",
        "ms" => "Malay",
        "zh" => "Mandarin Chinese",
        "mr" => "Marathi",
        "pl" => "Polish",
        "pt" => "Portuguese",
        "es" => "Spanish",
        "tl" => "Tagalog",
        "ta" => "Tamil",
        "te" => "Telugu",
        "th" => "Thai",
        "tr" => "Turkish",
        "vi" => "Vietnamese",
        _ => return Err(MuseError::BadRequest),
    };
    Ok(Some(name))
}

fn read_bounded(
    path: &Path,
    max: usize,
    invalid: MuseError,
    oversized: MuseError,
) -> Result<Vec<u8>, MuseError> {
    let metadata = path.metadata().ok().filter(|metadata| metadata.is_file());
    let Some(metadata) = metadata else {
        return Err(invalid);
    };
    if metadata.len() > max as u64 {
        return Err(oversized);
    }
    let mut bytes = Vec::new();
    if File::open(path)
        .and_then(|file| file.take(max as u64 + 1).read_to_end(&mut bytes))
        .is_err()
    {
        return Err(invalid);
    }
    if bytes.len() > max {
        return Err(oversized);
    }
    Ok(bytes)
}

fn wav_pcm(wav: &[u8]) -> Result<&[u8], MuseError> {
    let mut cursor = Cursor::new(wav);
    let riff_len = hound::read_wave_header(&mut cursor).map_err(|_| MuseError::InvalidWav)?;
    // hound returns the total RIFF file size, including the first 8 bytes.
    if riff_len != wav.len() as u64 {
        return Err(MuseError::InvalidWav);
    }
    cursor.set_position(0);
    let mut reader = hound::WavReader::new(&mut cursor).map_err(|_| MuseError::InvalidWav)?;
    let spec = reader.spec();
    let data_len = reader.duration() as usize * 2;
    if spec.channels != 1
        || spec.sample_rate != SAMPLE_RATE as u32
        || spec.bits_per_sample != 16
        || spec.sample_format != hound::SampleFormat::Int
        || data_len == 0
    {
        return Err(MuseError::InvalidWav);
    }
    // Confirm the reader consumes exactly two bytes per sample, including
    // for WAV_FORMAT_EXTENSIBLE files whose container width can differ.
    reader
        .samples::<i16>()
        .next()
        .ok_or(MuseError::InvalidWav)?
        .map_err(|_| MuseError::InvalidWav)?;
    let start = reader.into_inner().position() as usize - 2;
    if data_len > MAX_PCM_BYTES {
        return Err(MuseError::OversizedAudio);
    }
    wav.get(start..start + data_len)
        .ok_or(MuseError::InvalidWav)
}

fn keyword_list<'a>(lines: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut seen = HashSet::new();
    lines
        .into_iter()
        .filter_map(|line| {
            let term = line.split_whitespace().collect::<Vec<_>>().join(" ");
            (!term.is_empty()
                && term.chars().count() <= MAX_KEYWORD_CHARS
                && !term.chars().any(char::is_control)
                && seen.insert(term.to_lowercase()))
            .then_some(term)
        })
        .take(MAX_KEYWORDS)
        .collect()
}

fn keywords(path: Option<&Path>) -> Result<Vec<String>, MuseError> {
    let Some(path) = path else {
        return Ok(Vec::new());
    };
    let bytes = read_bounded(
        path,
        MAX_VOCAB_BYTES,
        MuseError::InvalidVocabulary,
        MuseError::InvalidVocabulary,
    )?;
    let source = std::str::from_utf8(&bytes).map_err(|_| MuseError::InvalidVocabulary)?;
    Ok(keyword_list(source.trim_start_matches('\u{feff}').lines()))
}

fn configured_keywords(config: &MuseConfig<'_>) -> Result<Vec<String>, MuseError> {
    if let Some(words) = &config.keywords {
        return Ok(keyword_list(words.iter().map(String::as_str)));
    }
    keywords(config.vocabulary_file)
}

fn upgrade_request(endpoint: Option<&str>, key: &str) -> Result<(Request, String), MuseError> {
    if key.is_empty() || key.len() > 4096 || key.chars().any(char::is_whitespace) {
        return Err(MuseError::Auth);
    }
    let endpoint = endpoint.unwrap_or(DEFAULT_ENDPOINT);
    let url = reqwest::Url::parse(endpoint).map_err(|_| MuseError::BadRequest)?;
    let loopback = url
        .host_str()
        .and_then(|host| {
            host.trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .ok()
        })
        .is_some_and(|address| address.is_loopback());
    if !(url.scheme() == "wss" || (url.scheme() == "ws" && loopback))
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || (endpoint != DEFAULT_ENDPOINT && endpoint.contains(key))
    {
        return Err(MuseError::BadRequest);
    }
    let mut request = url
        .as_str()
        .into_client_request()
        .map_err(|_| MuseError::BadRequest)?;
    let token = format!("Bearer {key}");
    let mut header = HeaderValue::from_str(&token).map_err(|_| MuseError::Auth)?;
    header.set_sensitive(true);
    request.headers_mut().insert(AUTHORIZATION, header);
    Ok((request, token))
}

fn map_ws_error(error: WsError) -> MuseError {
    match error {
        WsError::Http(response) => match response.status().as_u16() {
            401 | 403 => MuseError::Auth,
            408 | 504 => MuseError::Timeout,
            429 => MuseError::RateLimited,
            400..=499 => MuseError::BadRequest,
            500..=599 => MuseError::Network,
            _ => MuseError::Protocol,
        },
        WsError::Protocol(_) | WsError::Capacity(_) | WsError::Utf8 => MuseError::Protocol,
        _ => MuseError::Network,
    }
}

fn server_error(error_type: Option<&str>, error_code: Option<&str>) -> MuseError {
    for value in [error_code, error_type].into_iter().flatten() {
        match value {
            "invalid_api_key" | "authentication_error" | "permission_denied" => {
                return MuseError::Auth
            }
            "rate_limit_exceeded" | "rate_limit_error" => return MuseError::RateLimited,
            "invalid_request_error" | "bad_request" => return MuseError::BadRequest,
            "timeout" => return MuseError::Timeout,
            "server_error" | "internal_error" => return MuseError::Network,
            _ => {}
        }
    }
    MuseError::Protocol
}

fn close_error(code: CloseCode) -> MuseError {
    match code {
        CloseCode::Policy => MuseError::BadRequest,
        CloseCode::Again => MuseError::RateLimited,
        CloseCode::Error | CloseCode::Away | CloseCode::Abnormal => MuseError::Network,
        _ => MuseError::Protocol,
    }
}

#[derive(Default)]
struct FinalTurns {
    indexes: HashMap<i32, usize>,
    texts: Vec<Option<String>>,
    bytes: usize,
}

impl FinalTurns {
    fn index(&mut self, id: i32) -> Result<usize, MuseError> {
        if let Some(&index) = self.indexes.get(&id) {
            return Ok(index);
        }
        let index = self.texts.len();
        if index == MAX_TURNS {
            return Err(MuseError::Protocol);
        }
        self.indexes.insert(id, index);
        self.texts.push(None);
        Ok(index)
    }

    fn accept(&mut self, event: ServerEvent) -> Result<(), MuseError> {
        match event {
            ServerEvent::SpeechStart { turn_id } => {
                self.index(turn_id)?;
            }
            ServerEvent::SpeechComplete {
                turn_id,
                transcript,
            } => {
                let index = self.index(turn_id)?;
                let text = transcript.trim();
                self.bytes += text.len() + 1;
                if self.bytes > MAX_TRANSCRIPT_BYTES || self.texts[index].is_some() {
                    return Err(MuseError::Protocol);
                }
                self.texts[index] = Some(text.to_owned());
            }
            ServerEvent::Error {
                error_type,
                error_code,
            } => {
                return Err(server_error(error_type.as_deref(), error_code.as_deref()));
            }
            ServerEvent::Other => {}
        }
        Ok(())
    }

    fn finish(self) -> String {
        self.texts
            .into_iter()
            .flatten()
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }
}

async fn send(
    sink: &mut (impl futures_util::Sink<Message, Error = WsError> + Unpin),
    message: Message,
) -> Result<(), MuseError> {
    timeout(WRITE_TIMEOUT, sink.send(message))
        .await
        .map_err(|_| MuseError::Timeout)?
        .map_err(map_ws_error)
}

async fn next(
    stream: &mut (impl futures_util::Stream<Item = Result<Message, WsError>> + Unpin),
) -> Result<Message, MuseError> {
    stream
        .next()
        .await
        .ok_or(MuseError::Network)?
        .map_err(map_ws_error)
}

fn json_frame(value: &impl Serialize) -> Result<Message, MuseError> {
    serde_json::to_string(value)
        .map(Message::text)
        .map_err(|_| MuseError::Protocol)
}

pub(crate) async fn validate_key(key: &str) -> Result<(), String> {
    validate_key_at(None, key).await.map_err(validation_error)
}

fn validation_error(error: MuseError) -> String {
    match error {
        MuseError::Auth => "Invalid Meta Muse API key".to_string(),
        MuseError::Timeout => {
            "Meta Muse key validation timed out. Check your connection and try again.".to_string()
        }
        MuseError::Network => {
            "Could not reach Meta Muse. Check your connection and try again.".to_string()
        }
        MuseError::RateLimited => "Meta Muse rate limit reached. Try again shortly.".to_string(),
        MuseError::BadRequest => "Invalid Meta Muse key validation request.".to_string(),
        _ => "Meta Muse API key validation failed.".to_string(),
    }
}

async fn validate_key_at(endpoint: Option<&str>, key: &str) -> Result<(), MuseError> {
    let (request, token) = upgrade_request(endpoint, key)?;
    let connector = crate::tls::websocket_connector().map_err(|_| MuseError::Network)?;
    let bounds = WebSocketConfig::default()
        .read_buffer_size(16 * 1024)
        .write_buffer_size(0)
        .max_write_buffer_size(MAX_MESSAGE_BYTES * 2)
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES));
    let (mut stream, _) = timeout(
        CONNECT_TIMEOUT,
        tokio_tungstenite::connect_async_tls_with_config(
            request,
            Some(bounds),
            false,
            Some(connector),
        ),
    )
    .await
    .map_err(|_| MuseError::Timeout)?
    .map_err(map_ws_error)?;
    let handshake = json_frame(&Handshake {
        authorization: Authorization {
            access_token: &token,
        },
        audio_encoding: "PCM_16KHZ",
        model: MODEL,
        mode: "ENDPOINTING",
        language_bias: None,
        keywords: Vec::new(),
    })?;
    timeout(HANDSHAKE_TIMEOUT, async {
        let result = async {
            send(&mut stream, handshake).await?;
            loop {
                match next(&mut stream).await? {
                    Message::Text(body) => match serde_json::from_str(&body)
                        .map_err(|_| MuseError::Protocol)?
                    {
                        HandshakeReply::Ack(HandshakeAck { session_id })
                            if !session_id.is_empty() =>
                        {
                            return Ok(())
                        }
                        HandshakeReply::Event(ServerEvent::Error {
                            error_type,
                            error_code,
                        }) => {
                            return Err(server_error(error_type.as_deref(), error_code.as_deref()));
                        }
                        _ => return Err(MuseError::Protocol),
                    },
                    Message::Ping(_) | Message::Pong(_) => {}
                    Message::Close(Some(frame)) => return Err(close_error(frame.code)),
                    _ => return Err(MuseError::Protocol),
                }
            }
        }
        .await;
        let _ = timeout(WRITE_TIMEOUT, stream.close(None)).await;
        result
    })
    .await
    .map_err(|_| MuseError::Timeout)?
}

fn is_muse_wav(path: &Path) -> bool {
    hound::WavReader::open(path).is_ok_and(|reader| {
        let spec = reader.spec();
        spec.channels == 1
            && spec.sample_rate == SAMPLE_RATE as u32
            && spec.bits_per_sample == 16
            && spec.sample_format == hound::SampleFormat::Int
    })
}

/// Transcribe through the cloud-provider catalog adapter. Cloud audio already
/// arrives as canonical WAV; file jobs with another format are normalized into
/// a temporary private WAV that is deleted when the attempt ends.
pub(super) async fn transcribe_typed(
    api_key: &str,
    audio_path: &Path,
    language: Option<&str>,
    vocabulary: Option<&crate::writing::WritingSettings>,
) -> Result<crate::cloud_stt::CloudTranscript, common::SttError> {
    transcribe_typed_at(None, api_key, audio_path, language, vocabulary).await
}

pub(super) async fn transcribe_typed_at(
    endpoint: Option<&str>,
    api_key: &str,
    audio_path: &Path,
    language: Option<&str>,
    vocabulary: Option<&crate::writing::WritingSettings>,
) -> Result<crate::cloud_stt::CloudTranscript, common::SttError> {
    common::check_submission()?;
    let keywords = vocabulary
        .map(|settings| crate::writing::effective_vocabulary_terms(settings, language))
        .unwrap_or_default();
    let normalized = if is_muse_wav(audio_path) {
        None
    } else {
        Some(
            crate::recording::file_jobs::normalize(audio_path.to_path_buf())
                .await
                .map_err(|_| common::SttError::BadResponse)?,
        )
    };
    let input = normalized.as_ref().map_or(audio_path, |temp| temp.path());
    let transcript = transcribe(
        input,
        MuseConfig {
            api_key,
            endpoint,
            language,
            vocabulary_file: None,
            keywords: Some(keywords),
        },
    )
    .await
    .map_err(stt_error)?;
    Ok(crate::cloud_stt::CloudTranscript {
        text: transcript.text,
        words: Vec::new(),
        whisper_style_hint_sent: false,
    })
}

fn stt_error(error: MuseError) -> common::SttError {
    match error {
        MuseError::Auth => common::SttError::Auth,
        MuseError::RateLimited => common::SttError::RateLimited,
        MuseError::Timeout => common::SttError::Timeout,
        MuseError::Network => common::SttError::Network,
        MuseError::OversizedAudio => common::SttError::AudioTooLarge,
        _ => common::SttError::BadResponse,
    }
}

pub(crate) async fn transcribe(
    path: &Path,
    config: MuseConfig<'_>,
) -> Result<MuseTranscript, MuseError> {
    transcribe_with_read_timeout(path, config, READ_TIMEOUT).await
}

async fn transcribe_with_read_timeout(
    path: &Path,
    config: MuseConfig<'_>,
    read_timeout: Duration,
) -> Result<MuseTranscript, MuseError> {
    let wav = read_bounded(
        path,
        MAX_WAV_BYTES,
        MuseError::InvalidWav,
        MuseError::OversizedAudio,
    )?;
    let pcm = wav_pcm(&wav)?;
    let (request, token) = upgrade_request(config.endpoint, config.api_key)?;
    let handshake = json_frame(&Handshake {
        // Meta requires the credential here even when the upgrade carries it.
        authorization: Authorization {
            access_token: &token,
        },
        audio_encoding: "PCM_16KHZ",
        model: MODEL,
        mode: "ENDPOINTING",
        language_bias: language_name(config.language)?.map(|name| [name]),
        keywords: configured_keywords(&config)?,
    })?;
    let connector = crate::tls::websocket_connector().map_err(|_| MuseError::Network)?;
    let bounds = WebSocketConfig::default()
        .read_buffer_size(16 * 1024)
        .write_buffer_size(0)
        .max_write_buffer_size(MAX_MESSAGE_BYTES * 2)
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES));
    let (mut stream, _) = timeout(
        CONNECT_TIMEOUT,
        tokio_tungstenite::connect_async_tls_with_config(
            request,
            Some(bounds),
            false,
            Some(connector),
        ),
    )
    .await
    .map_err(|_| MuseError::Timeout)?
    .map_err(map_ws_error)?;
    timeout(HANDSHAKE_TIMEOUT, async {
        send(&mut stream, handshake).await?;
        loop {
            match next(&mut stream).await? {
                Message::Text(body) => match serde_json::from_str(&body)
                    .map_err(|_| MuseError::Protocol)?
                {
                    HandshakeReply::Ack(HandshakeAck { session_id }) if !session_id.is_empty() => {
                        return Ok(())
                    }
                    HandshakeReply::Event(ServerEvent::Error {
                        error_type,
                        error_code,
                    }) => {
                        return Err(server_error(error_type.as_deref(), error_code.as_deref()));
                    }
                    _ => return Err(MuseError::Protocol),
                },
                Message::Ping(_) | Message::Pong(_) => {}
                Message::Close(Some(frame)) => return Err(close_error(frame.code)),
                _ => return Err(MuseError::Protocol),
            }
        }
    })
    .await
    .map_err(|_| MuseError::Timeout)??;

    let (mut sink, mut source) = stream.split();
    let (committed_tx, mut committed_rx) = tokio::sync::watch::channel(false);
    let audio_duration_ms = pcm.len() as u64 * 1000 / (SAMPLE_RATE as u64 * 2);
    let upload = async {
        for chunk in pcm.chunks(CHUNK_BYTES) {
            send(&mut sink, Message::binary(chunk.to_vec())).await?;
            sleep(Duration::from_micros(
                chunk.len() as u64 * 1_000_000 / (SAMPLE_RATE as u64 * 2),
            ))
            .await;
        }
        send(&mut sink, json_frame(&ClientEvent::EndStream)?).await?;
        let _ = committed_tx.send(true);
        Ok::<(), MuseError>(())
    };
    let receive = async {
        let mut turns = FinalTurns::default();
        loop {
            let message = if *committed_rx.borrow() {
                timeout(read_timeout, next(&mut source))
                    .await
                    .map_err(|_| MuseError::Timeout)??
            } else {
                tokio::select! {
                    message = next(&mut source) => message?,
                    changed = committed_rx.changed() => {
                        if changed.is_err() {
                            return Err(MuseError::Network);
                        }
                        continue;
                    }
                }
            };
            match message {
                Message::Text(body) => {
                    turns.accept(serde_json::from_str(&body).map_err(|_| MuseError::Protocol)?)?
                }
                Message::Close(Some(frame))
                    if frame.code == CloseCode::Normal && *committed_rx.borrow() =>
                {
                    return Ok(turns.finish());
                }
                Message::Close(Some(frame)) => return Err(close_error(frame.code)),
                Message::Ping(_) | Message::Pong(_) => {}
                _ => return Err(MuseError::Protocol),
            }
        }
    };
    let (_, text) = timeout(
        Duration::from_millis(audio_duration_ms) + READ_TIMEOUT * 2,
        async { tokio::try_join!(upload, receive) },
    )
    .await
    .map_err(|_| MuseError::Timeout)??;
    // Flush tungstenite's queued reply to the peer's close frame.
    let _ = timeout(WRITE_TIMEOUT, sink.flush()).await;
    Ok(MuseTranscript {
        text,
        audio_duration_ms,
        formatted: false,
        needs_polish: true,
    })
}

#[cfg(test)]
#[allow(clippy::result_large_err)] // Tungstenite's upgrade callback requires ErrorResponse.
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use tokio::net::{TcpListener, TcpStream};
    use tokio_tungstenite::{
        accept_hdr_async,
        tungstenite::handshake::server::{ErrorResponse, Request, Response},
        WebSocketStream,
    };

    const KEY: &str = "private-muse-key";
    const PRIVATE_BODY: &str = "private server body";

    fn config(endpoint: &str) -> MuseConfig<'_> {
        MuseConfig {
            api_key: KEY,
            endpoint: Some(endpoint),
            language: None,
            vocabulary_file: None,
            keywords: None,
        }
    }

    fn wav(samples: usize) -> tempfile::NamedTempFile {
        let file = tempfile::NamedTempFile::new().unwrap();
        let mut writer = hound::WavWriter::new(
            file.reopen().unwrap(),
            hound::WavSpec {
                channels: 1,
                sample_rate: 16_000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for _ in 0..samples {
            writer.write_sample(-1234_i16).unwrap();
        }
        writer.finalize().unwrap();
        file
    }

    async fn listener() -> (TcpListener, String) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("ws://{}/v1/asr/realtime", listener.local_addr().unwrap());
        (listener, endpoint)
    }

    async fn mock(listener: TcpListener) -> WebSocketStream<TcpStream> {
        let (tcp, _) = listener.accept().await.unwrap();
        accept_hdr_async(tcp, |request: &Request, response: Response| {
            assert_eq!(
                request.headers()[AUTHORIZATION],
                format!("Bearer {KEY}").as_str()
            );
            assert_eq!(
                request.uri().path_and_query().unwrap().as_str(),
                "/v1/asr/realtime"
            );
            Ok(response)
        })
        .await
        .unwrap()
    }

    async fn read_json(socket: &mut WebSocketStream<TcpStream>) -> Value {
        let message = socket.next().await.unwrap().unwrap();
        serde_json::from_str(message.to_text().unwrap()).unwrap()
    }

    async fn reply(socket: &mut WebSocketStream<TcpStream>, frame: Value) {
        socket.send(Message::text(frame.to_string())).await.unwrap();
    }

    async fn finish(socket: &mut WebSocketStream<TcpStream>) {
        use tokio_tungstenite::tungstenite::protocol::CloseFrame;
        socket
            .close(Some(CloseFrame {
                code: CloseCode::Normal,
                reason: "".into(),
            }))
            .await
            .unwrap();
        assert!(matches!(socket.next().await, Some(Ok(Message::Close(_)))));
    }

    fn assert_scrubbed(result: Result<MuseTranscript, MuseError>, expected: MuseError) {
        let Err(error) = result else {
            panic!("expected Muse failure");
        };
        assert_eq!(error, expected);
        let rendered = format!("{error} {error:?}");
        assert!(!rendered.contains(KEY));
        assert!(!rendered.contains(PRIVATE_BODY));
    }

    #[tokio::test]
    async fn streams_wav_and_assembles_only_completed_turns_in_speech_order() {
        let audio = wav(CHUNK_BYTES / 2 + 5);
        let mut vocabulary = tempfile::NamedTempFile::new().unwrap();
        use std::io::Write;
        write!(
            vocabulary,
            "\u{feff} VoiceTypr \nvoicetypr\n\nবাংলা\nNew\t York\nBad\0Term\n{}\n",
            "x".repeat(MAX_KEYWORD_CHARS + 1)
        )
        .unwrap();
        let (listener, endpoint) = listener().await;
        let server = tokio::spawn(async move {
            let mut socket = mock(listener).await;
            assert_eq!(
                read_json(&mut socket).await,
                json!({
                    "authorization": {"accessToken": format!("Bearer {KEY}")},
                    "audioEncoding": "PCM_16KHZ",
                    "model": MODEL,
                    "mode": "ENDPOINTING",
                    "languageBias": ["Bengali"],
                    "keywords": ["VoiceTypr", "বাংলা", "New York"]
                })
            );
            reply(&mut socket, json!({"sessionId":"mock"})).await;
            let first = tokio::time::Instant::now();
            let frame = socket.next().await.unwrap().unwrap();
            assert!(frame.is_binary());
            assert_eq!(
                frame.into_data().as_ref(),
                [(-1234_i16).to_le_bytes(); CHUNK_BYTES / 2].concat()
            );
            reply(&mut socket, json!({"type":"speechStart","turnId":9})).await;
            reply(
                &mut socket,
                json!({"type":"transcript","transcript":"replace me","final":false}),
            )
            .await;
            reply(&mut socket, json!({"type":"speechStart","turnId":5})).await;
            reply(
                &mut socket,
                json!({"type":"speechComplete","turnId":5,"transcript":"second."}),
            )
            .await;
            let frame = socket.next().await.unwrap().unwrap();
            assert!(frame.is_binary());
            assert_eq!(
                frame.into_data().as_ref(),
                [(-1234_i16).to_le_bytes(); 5].concat()
            );
            assert!(first.elapsed() >= Duration::from_millis(CHUNK_MS / 2));
            assert_eq!(read_json(&mut socket).await, json!({"type":"endStream"}));
            reply(
                &mut socket,
                json!({"type":"speechComplete","turnId":9,"transcript":"  First. "}),
            )
            .await;
            finish(&mut socket).await;
        });
        let result = transcribe(
            audio.path(),
            MuseConfig {
                language: Some("bn"),
                vocabulary_file: Some(vocabulary.path()),
                ..config(&endpoint)
            },
        )
        .await
        .unwrap();
        assert_eq!(
            serde_json::to_value(result).unwrap(),
            json!({
                "text":"First. second.", "audio_duration_ms":80, "formatted":false, "needs_polish":true
            })
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn classifies_upgrade_failures_without_response_bodies() {
        let audio = wav(8);
        for (status, expected) in [
            (401, MuseError::Auth),
            (429, MuseError::RateLimited),
            (400, MuseError::BadRequest),
            (503, MuseError::Network),
        ] {
            let (listener, endpoint) = listener().await;
            let server = tokio::spawn(async move {
                let (tcp, _) = listener.accept().await.unwrap();
                let result = accept_hdr_async(tcp, |_: &Request, _: Response| {
                    let mut response = ErrorResponse::new(Some(format!("{PRIVATE_BODY} {KEY}")));
                    *response.status_mut() = status.try_into().unwrap();
                    Err(response)
                })
                .await;
                assert!(result.is_err());
            });
            assert_scrubbed(transcribe(audio.path(), config(&endpoint)).await, expected);
            server.await.unwrap();
        }
    }

    #[tokio::test]
    async fn error_events_are_scrubbed_during_handshake_and_streaming() {
        let audio = wav(8);
        for after_ack in [false, true] {
            let (listener, endpoint) = listener().await;
            let server = tokio::spawn(async move {
                let mut socket = mock(listener).await;
                let init = read_json(&mut socket).await;
                assert!(init.get("languageBias").is_none());
                assert!(init.get("keywords").is_none());
                if after_ack {
                    reply(&mut socket, json!({"sessionId":"mock"})).await;
                    assert!(socket.next().await.unwrap().unwrap().is_binary());
                }
                reply(
                    &mut socket,
                    json!({
                        "type":"error", "errorType":"authentication_error",
                        "errorCode": KEY, "message": format!("{PRIVATE_BODY} {KEY}")
                    }),
                )
                .await;
            });
            assert_scrubbed(
                transcribe(audio.path(), config(&endpoint)).await,
                MuseError::Auth,
            );
            server.await.unwrap();
        }
    }

    #[tokio::test]
    async fn malformed_error_cannot_be_mistaken_for_handshake_ack() {
        let audio = wav(8);
        let (listener, endpoint) = listener().await;
        let server = tokio::spawn(async move {
            let mut socket = mock(listener).await;
            read_json(&mut socket).await;
            reply(
                &mut socket,
                json!({
                    "type":"error", "errorType": {"invalid":true}, "sessionId":"mock",
                    "message": format!("{PRIVATE_BODY} {KEY}")
                }),
            )
            .await;
            assert!(!matches!(socket.next().await, Some(Ok(Message::Binary(_)))));
        });
        assert_scrubbed(
            transcribe(audio.path(), config(&endpoint)).await,
            MuseError::Protocol,
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn read_timeout_after_commit_discards_unfinished_output() {
        let audio = wav(8);
        let (listener, endpoint) = listener().await;
        let (committed, seen_commit) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let mut socket = mock(listener).await;
            read_json(&mut socket).await;
            reply(&mut socket, json!({"sessionId":"mock"})).await;
            assert!(socket.next().await.unwrap().unwrap().is_binary());
            assert_eq!(read_json(&mut socket).await, json!({"type":"endStream"}));
            committed.send(()).unwrap();
            let _ = socket.next().await;
        });
        assert_scrubbed(
            transcribe_with_read_timeout(
                audio.path(),
                config(&endpoint),
                Duration::from_millis(100),
            )
            .await,
            MuseError::Timeout,
        );
        seen_commit.await.unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn oversized_ws_event_fails_as_protocol_error() {
        let audio = wav(8);
        let (listener, endpoint) = listener().await;
        let server = tokio::spawn(async move {
            let mut socket = mock(listener).await;
            read_json(&mut socket).await;
            reply(&mut socket, json!({"sessionId":"mock"})).await;
            reply(
                &mut socket,
                json!({"type":format!("{PRIVATE_BODY}{}", "x".repeat(MAX_MESSAGE_BYTES))}),
            )
            .await;
        });
        assert_scrubbed(
            transcribe(audio.path(), config(&endpoint)).await,
            MuseError::Protocol,
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn malformed_and_oversized_wavs_fail_before_connect() {
        let (listener, endpoint) = listener().await;
        let file = wav(8);
        file.as_file().set_len(45).unwrap();
        assert_scrubbed(
            transcribe(file.path(), config(&endpoint)).await,
            MuseError::InvalidWav,
        );
        let mut truncated = std::fs::read(file.path()).unwrap();
        truncated[4..8].copy_from_slice(&37_u32.to_le_bytes());
        std::fs::write(file.path(), truncated).unwrap();
        assert_scrubbed(
            transcribe(file.path(), config(&endpoint)).await,
            MuseError::InvalidWav,
        );
        file.as_file().set_len(MAX_WAV_BYTES as u64 + 1).unwrap();
        assert_scrubbed(
            transcribe(file.path(), config(&endpoint)).await,
            MuseError::OversizedAudio,
        );
        assert!(timeout(Duration::from_millis(10), listener.accept())
            .await
            .is_err());
    }

    #[test]
    fn configuration_rejects_insecure_urls_and_caps_vocabulary() {
        for endpoint in [
            "ws://example.com/v1/asr/realtime",
            "wss://example.com/?key=private-muse-key",
            "wss://example.com/private-muse-key",
            "wss://user:pass@example.com/",
            "wss://example.com/#fragment",
        ] {
            assert_eq!(
                upgrade_request(Some(endpoint), KEY).err(),
                Some(MuseError::BadRequest)
            );
        }
        assert_eq!(
            upgrade_request(None, "line\nbreak").err(),
            Some(MuseError::Auth)
        );

        let mut file = tempfile::NamedTempFile::new().unwrap();
        use std::io::Write;
        for index in 0..=MAX_KEYWORDS {
            writeln!(file, "word {index}").unwrap();
        }
        let terms = keywords(Some(file.path())).unwrap();
        assert_eq!(terms.len(), MAX_KEYWORDS);
        assert_eq!(terms[0], "word 0");
        assert_eq!(
            terms[MAX_KEYWORDS - 1],
            format!("word {}", MAX_KEYWORDS - 1)
        );
    }

    #[tokio::test]
    async fn validates_key_with_handshake_ack_and_cleans_up() {
        let (listener, endpoint) = listener().await;
        let server = tokio::spawn(async move {
            let mut socket = mock(listener).await;
            let init = read_json(&mut socket).await;
            assert_eq!(
                init,
                json!({
                    "authorization": {"accessToken": format!("Bearer {KEY}")},
                    "audioEncoding": "PCM_16KHZ",
                    "model": MODEL,
                    "mode": "ENDPOINTING"
                })
            );
            reply(&mut socket, json!({"sessionId":"mock"})).await;
            assert!(matches!(socket.next().await, Some(Ok(Message::Close(_)))));
        });
        assert!(validate_key_at(Some(&endpoint), KEY).await.is_ok());
        server.await.unwrap();
    }

    #[tokio::test]
    async fn validation_auth_failure_never_echoes_key_or_server_body() {
        let (listener, endpoint) = listener().await;
        let server = tokio::spawn(async move {
            let mut socket = mock(listener).await;
            read_json(&mut socket).await;
            reply(
                &mut socket,
                json!({
                    "type":"error", "errorType":"authentication_error",
                    "errorCode": KEY, "message": format!("{PRIVATE_BODY} {KEY}")
                }),
            )
            .await;
            let _ = socket.next().await;
        });
        assert_eq!(
            validate_key_at(Some(&endpoint), KEY).await.unwrap_err(),
            MuseError::Auth
        );
        let rendered = validation_error(MuseError::Auth);
        assert!(!rendered.contains(KEY));
        assert!(!rendered.contains(PRIVATE_BODY));
        server.await.unwrap();
    }

    fn wav_with_rate(sample_rate: u32, samples: usize) -> tempfile::NamedTempFile {
        let file = tempfile::NamedTempFile::new().unwrap();
        let mut writer = hound::WavWriter::new(
            file.reopen().unwrap(),
            hound::WavSpec {
                channels: 1,
                sample_rate,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for _ in 0..samples {
            writer.write_sample(321_i16).unwrap();
        }
        writer.finalize().unwrap();
        file
    }

    #[tokio::test]
    async fn catalog_adapter_normalizes_audio_and_sends_scoped_keywords() {
        let audio = wav_with_rate(8_000, 16);
        assert!(!is_muse_wav(audio.path()));
        let settings = crate::writing::WritingSettings {
            custom_words: vec![
                crate::writing::CustomWord {
                    phrase: "Voicetypr".into(),
                    enabled: true,
                    ..Default::default()
                },
                crate::writing::CustomWord {
                    phrase: "Hidden".into(),
                    enabled: false,
                    ..Default::default()
                },
                crate::writing::CustomWord {
                    phrase: "French Only".into(),
                    language: Some("fr".into()),
                    enabled: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let (listener, endpoint) = listener().await;
        let server = tokio::spawn(async move {
            let mut socket = mock(listener).await;
            assert_eq!(
                read_json(&mut socket).await,
                json!({
                    "authorization": {"accessToken": format!("Bearer {KEY}")},
                    "audioEncoding": "PCM_16KHZ",
                    "model": MODEL,
                    "mode": "ENDPOINTING",
                    "languageBias": ["English"],
                    "keywords": ["Voicetypr"]
                })
            );
            reply(&mut socket, json!({"sessionId":"mock"})).await;
            assert!(socket.next().await.unwrap().unwrap().is_binary());
            assert_eq!(read_json(&mut socket).await, json!({"type":"endStream"}));
            reply(
                &mut socket,
                json!({"type":"speechComplete","turnId":1,"transcript":"hello"}),
            )
            .await;
            finish(&mut socket).await;
        });
        let transcript = transcribe_typed_at(
            Some(&endpoint),
            KEY,
            audio.path(),
            Some("en"),
            Some(&settings),
        )
        .await
        .unwrap();
        assert_eq!(transcript.text, "hello");
        assert!(!transcript.whisper_style_hint_sent);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn catalog_adapter_maps_auth_failures_without_provider_details() {
        let audio = wav(8);
        let (listener, endpoint) = listener().await;
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let result = accept_hdr_async(tcp, |_: &Request, _: Response| {
                let mut response = ErrorResponse::new(Some(format!("{PRIVATE_BODY} {KEY}")));
                *response.status_mut() = 401.try_into().unwrap();
                Err(response)
            })
            .await;
            assert!(result.is_err());
        });
        let error = transcribe_typed_at(Some(&endpoint), KEY, audio.path(), None, None)
            .await
            .unwrap_err();
        assert!(matches!(error, common::SttError::Auth));
        server.await.unwrap();

        for (error, expected) in [
            (MuseError::RateLimited, "rate"),
            (MuseError::Timeout, "timeout"),
            (MuseError::Network, "network"),
            (MuseError::OversizedAudio, "too_large"),
            (MuseError::Protocol, "bad"),
            (MuseError::InvalidWav, "bad"),
        ] {
            let mapped = stt_error(error);
            let matched = match expected {
                "rate" => matches!(mapped, common::SttError::RateLimited),
                "timeout" => matches!(mapped, common::SttError::Timeout),
                "network" => matches!(mapped, common::SttError::Network),
                "too_large" => matches!(mapped, common::SttError::AudioTooLarge),
                _ => matches!(mapped, common::SttError::BadResponse),
            };
            assert!(matched, "{expected}");
        }
    }

    #[tokio::test]
    async fn quiet_upload_longer_than_read_timeout_does_not_time_out_before_end_stream() {
        // 320 ms of 16 kHz mono PCM (4 chunks of 80 ms) with a 100 ms read timeout.
        // Server emits nothing until EndStream arrives, then returns the final turn.
        let audio = wav(SAMPLE_RATE * 320 / 1000);
        let (listener, endpoint) = listener().await;
        let server = tokio::spawn(async move {
            let mut socket = mock(listener).await;
            read_json(&mut socket).await;
            reply(&mut socket, json!({"sessionId":"mock"})).await;
            let mut chunks = 0;
            loop {
                match socket.next().await.unwrap().unwrap() {
                    Message::Binary(_) => chunks += 1,
                    Message::Text(body) => {
                        let parsed: Value = serde_json::from_str(&body).unwrap();
                        assert_eq!(parsed, json!({"type":"endStream"}));
                        break;
                    }
                    other => panic!("unexpected frame: {other:?}"),
                }
            }
            assert_eq!(chunks, 4);
            reply(
                &mut socket,
                json!({"type":"speechComplete","turnId":1,"transcript":"quiet turn"}),
            )
            .await;
            finish(&mut socket).await;
        });
        let transcript = transcribe_with_read_timeout(
            audio.path(),
            config(&endpoint),
            Duration::from_millis(100),
        )
        .await
        .unwrap();
        assert_eq!(transcript.text, "quiet turn");
        server.await.unwrap();
    }
}
