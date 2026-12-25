//! OpenAI Realtime transcription over WebSocket.
//!
//! The provider task converts device audio to 24 kHz mono, appends it as base64
//! JSON frames and commits once on hotkey-up (server VAD is off). Text is
//! authoritative only after that commit was written, the server acknowledged it
//! and every item completed. Anything else is an error, so the caller's
//! REST-on-WAV fallback owns the result.
//!
//! Errors and logs never carry the key, transcript or vendor error text.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use futures_util::{Sink, SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::json;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::{
    client::IntoClientRequest,
    http::{header::AUTHORIZATION, HeaderValue},
    protocol::WebSocketConfig,
    Error as WsError, Message,
};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use super::common::{classify_status, samples_to_le_bytes, SttError};
use super::pcm16::MonoPcmInput;
use super::ws_audio::{Control, LeadingZeroHold};
use super::ws_session::{self, AudioQueue, StreamHandle};

const ENDPOINT: &str = "wss://api.openai.com/v1/realtime";
pub(crate) const DEFAULT_MODEL: &str = "gpt-live-transcribe";
pub(crate) const DEFAULT_DELAY: &str = "low";
const SAMPLE_RATE: u32 = 24_000;
/// 100 ms of 24 kHz mono.
const APPEND_SAMPLES: usize = 2_400;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_MESSAGE_BYTES: usize = 1024 * 1024;
const MAX_ITEMS: usize = 256;
const MAX_TRANSCRIPT_BYTES: usize = 1024 * 1024;

/// Connection parameters. Deliberately not `Debug`: it holds the API key.
pub(crate) struct OpenAiStreamConfig {
    pub api_key: String,
    /// Test-only override; anything but a loopback `ws` URL is rejected.
    pub endpoint: Option<String>,
    pub model: String,
    pub sample_rate: u32,
    pub channels: u16,
    /// Language hints. Empty (or `auto`) lets the model detect.
    pub languages: Vec<String>,
    pub keywords: Vec<String>,
    pub delay: Option<String>,
}

impl OpenAiStreamConfig {
    pub(crate) fn new(api_key: String, sample_rate: u32, channels: u16) -> Self {
        Self {
            api_key,
            endpoint: None,
            model: DEFAULT_MODEL.to_string(),
            sample_rate,
            channels,
            languages: Vec::new(),
            keywords: Vec::new(),
            delay: Some(DEFAULT_DELAY.to_string()),
        }
    }
}

/// Connect on the tap worker; recording can enqueue bounded audio immediately.
/// `on_partial` receives `(committed, tentative)`; committed text only grows.
pub(crate) fn open_on(
    runtime: &tokio::runtime::Handle,
    config: OpenAiStreamConfig,
    on_partial: impl Fn(String, String) + Send + 'static,
) -> StreamHandle {
    ws_session::spawn_on(runtime, config.sample_rate, config.channels, |audio| {
        run(config, audio, on_partial)
    })
}

#[cfg(test)]
pub(crate) fn open(
    config: OpenAiStreamConfig,
    on_partial: impl Fn(String, String) + Send + 'static,
) -> StreamHandle {
    open_on(&tokio::runtime::Handle::current(), config, on_partial)
}

async fn run(
    config: OpenAiStreamConfig,
    audio: AudioQueue,
    on_partial: impl Fn(String, String),
) -> Result<String, SttError> {
    // Reject a bad capture shape before opening a billable socket.
    let converter = MonoPcmInput::new(config.sample_rate, config.channels, SAMPLE_RATE)
        .map_err(|_| SttError::BadResponse)?;
    let mut stream = connect(&config).await?;
    send(&mut stream, session_update(&config)).await?;
    run_connected(stream, audio, converter, on_partial).await
}

fn endpoint_url(endpoint: Option<&str>) -> Result<reqwest::Url, SttError> {
    let mut url =
        reqwest::Url::parse(endpoint.unwrap_or(ENDPOINT)).map_err(|_| SttError::BadResponse)?;
    let loopback = url
        .host_str()
        .and_then(|host| {
            host.trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .ok()
        })
        .is_some_and(|address| address.is_loopback());
    if endpoint.is_some() && !(url.scheme() == "ws" && loopback) {
        return Err(SttError::BadResponse);
    }
    // The model belongs in `session.update`: a `model` query parameter would
    // open a conversation session instead.
    url.set_query(Some("intent=transcription"));
    Ok(url)
}

async fn connect(
    config: &OpenAiStreamConfig,
) -> Result<WebSocketStream<MaybeTlsStream<TcpStream>>, SttError> {
    let mut request = endpoint_url(config.endpoint.as_deref())?
        .as_str()
        .into_client_request()
        .map_err(|_| SttError::BadResponse)?;
    let mut auth =
        HeaderValue::from_str(&format!("Bearer {}", config.api_key)).map_err(|_| SttError::Auth)?;
    auth.set_sensitive(true);
    request.headers_mut().insert(AUTHORIZATION, auth);

    let connector = crate::tls::websocket_connector().map_err(|_| SttError::Network)?;
    let limits = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES));
    let connecting = tokio_tungstenite::connect_async_tls_with_config(
        request,
        Some(limits),
        false,
        Some(connector),
    );
    match timeout(CONNECT_TIMEOUT, connecting).await {
        Ok(Ok((stream, _))) => Ok(stream),
        Ok(Err(WsError::Http(response))) => {
            Err(reqwest::StatusCode::from_u16(response.status().as_u16())
                .map_or(SttError::Network, classify_status))
        }
        Ok(Err(_)) => Err(SttError::Network),
        Err(_) => Err(SttError::Timeout),
    }
}

fn session_update(config: &OpenAiStreamConfig) -> Message {
    let mut transcription = json!({ "model": config.model });
    let languages: Vec<String> = config
        .languages
        .iter()
        .map(|language| language.trim().to_ascii_lowercase())
        .filter(|language| !language.is_empty() && language != "auto")
        .collect();
    if let Some(first) = languages.first() {
        // These two take `languages`; older models take a single `language`.
        if matches!(config.model.as_str(), DEFAULT_MODEL | "gpt-transcribe") {
            transcription["languages"] = json!(languages);
        } else {
            transcription["language"] = json!(first);
        }
    }
    let keywords = sanitize_keywords(&config.keywords);
    if !keywords.is_empty() {
        transcription["keywords"] = json!(keywords);
    }
    let delay = config.delay.as_deref().map(str::trim);
    if let Some(delay) = delay.filter(|delay| !delay.is_empty()) {
        transcription["delay"] = json!(delay);
    }
    Message::text(
        json!({
            "type": "session.update",
            "session": {
                "type": "transcription",
                "audio": { "input": {
                    "format": { "type": "audio/pcm", "rate": SAMPLE_RATE },
                    "transcription": transcription,
                    "turn_detection": null,
                }},
            },
        })
        .to_string(),
    )
}

/// The API rejects the whole session update over one of these characters.
fn sanitize_keywords(keywords: &[String]) -> Vec<String> {
    keywords
        .iter()
        .map(|keyword| {
            keyword
                .replace(['<', '>', '\r', '\n'], "")
                .trim()
                .to_string()
        })
        .filter(|keyword| !keyword.is_empty())
        .collect()
}

#[derive(Deserialize)]
struct ServerEvent {
    #[serde(rename = "type")]
    kind: String,
    item_id: Option<String>,
    delta: Option<String>,
    transcript: Option<String>,
    error: Option<ServerError>,
}

/// Only the classifiers are read; the vendor message is never deserialized.
#[derive(Deserialize)]
struct ServerError {
    #[serde(rename = "type")]
    kind: Option<String>,
    code: Option<String>,
}

fn server_error(error: Option<&ServerError>) -> SttError {
    let Some(error) = error else {
        return SttError::BadResponse;
    };
    for value in [&error.code, &error.kind].into_iter().flatten() {
        match value.as_str() {
            "invalid_api_key" | "authentication_error" => return SttError::Auth,
            "permission_error" | "model_not_found" => return SttError::ModelUnavailable,
            "rate_limit_exceeded" | "rate_limit_error" | "insufficient_quota" => {
                return SttError::RateLimited
            }
            "server_error" => return SttError::Server,
            _ => {}
        }
    }
    SttError::BadResponse
}

#[derive(Default)]
struct Item {
    delta: String,
    completed: Option<String>,
}

/// Transcript state keyed by `item_id`. Deltas and completions may arrive
/// before their commit acknowledgement, and completions in any order.
#[derive(Default)]
struct Items {
    by_id: HashMap<String, Item>,
    /// Arrival order, then `committed` order: the latter is the transcript's.
    seen: Vec<String>,
    committed: Vec<String>,
    /// An item was committed after our commit frame started going out.
    acknowledged: bool,
    bytes: usize,
    preview: (String, String),
}

impl Items {
    fn item(&mut self, id: Option<String>) -> Result<&mut Item, SttError> {
        let id = id
            .filter(|id| !id.is_empty())
            .ok_or(SttError::BadResponse)?;
        if !self.by_id.contains_key(&id) {
            if self.seen.len() == MAX_ITEMS {
                return Err(SttError::BadResponse);
            }
            self.seen.push(id.clone());
        }
        Ok(self.by_id.entry(id).or_default())
    }

    fn grow(&mut self, bytes: usize) -> Result<(), SttError> {
        self.bytes = self.bytes.saturating_add(bytes);
        if self.bytes > MAX_TRANSCRIPT_BYTES {
            return Err(SttError::BadResponse);
        }
        Ok(())
    }

    fn accept(&mut self, event: ServerEvent, commit_started: bool) -> Result<(), SttError> {
        match event.kind.as_str() {
            "conversation.item.input_audio_transcription.delta" => {
                let delta = event.delta.ok_or(SttError::BadResponse)?;
                self.grow(delta.len())?;
                self.item(event.item_id)?.delta.push_str(&delta);
            }
            "conversation.item.input_audio_transcription.completed" => {
                let transcript = event.transcript.ok_or(SttError::BadResponse)?;
                self.grow(transcript.len())?;
                let item = self.item(event.item_id)?;
                if item.completed.is_some() {
                    return Err(SttError::BadResponse);
                }
                item.completed = Some(transcript.trim().to_string());
            }
            "input_audio_buffer.committed" => {
                let id = event.item_id.clone().unwrap_or_default();
                self.item(event.item_id)?;
                // A repeat would otherwise pass for our commit's acknowledgement.
                if self.committed.contains(&id) {
                    return Err(SttError::BadResponse);
                }
                self.committed.push(id);
                self.acknowledged |= commit_started;
            }
            "conversation.item.input_audio_transcription.failed" | "error" => {
                return Err(server_error(event.error.as_ref()));
            }
            _ => {}
        }
        Ok(())
    }

    /// The preview, when it changed. Committed text is the completed prefix in
    /// commit order, so it never passes a gap and never rewinds.
    fn preview(&mut self) -> Option<(String, String)> {
        let mut committed = String::new();
        let mut settled = 0;
        for id in &self.committed {
            let Some(text) = self.by_id[id].completed.as_deref() else {
                break;
            };
            append_words(&mut committed, text);
            settled += 1;
        }
        let pending = self.committed[settled..]
            .iter()
            .chain(self.seen.iter().filter(|id| !self.committed.contains(id)));
        let mut tentative = String::new();
        for id in pending {
            let item = &self.by_id[id];
            append_words(
                &mut tentative,
                item.completed.as_deref().unwrap_or(&item.delta).trim(),
            );
        }
        // The pill draws the two spans back to back.
        if !committed.is_empty() && !tentative.is_empty() {
            tentative.insert(0, ' ');
        }
        let next = (committed, tentative);
        (next != self.preview).then(|| {
            self.preview = next.clone();
            next
        })
    }

    /// `None` while anything is outstanding.
    fn resolve(&self) -> Option<Result<String, SttError>> {
        if !self.acknowledged || self.committed.len() != self.seen.len() {
            return None;
        }
        let mut transcript = String::new();
        let mut empty = false;
        for id in &self.committed {
            let text = self.by_id[id].completed.as_deref()?;
            empty |= text.is_empty();
            append_words(&mut transcript, text);
        }
        Some(if empty {
            Err(SttError::BadResponse)
        } else {
            Ok(transcript)
        })
    }
}

fn append_words(target: &mut String, text: &str) {
    if !target.is_empty() && !text.is_empty() {
        target.push(' ');
    }
    target.push_str(text);
}

async fn run_connected<S>(
    stream: WebSocketStream<S>,
    audio: AudioQueue,
    converter: MonoPcmInput,
    on_partial: impl Fn(String, String),
) -> Result<String, SttError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (mut write, mut read) = stream.split();
    let commit_started = AtomicBool::new(false);
    let sender = send_audio(
        &mut write,
        audio.control,
        &audio.queued_samples,
        converter,
        &commit_started,
    );
    tokio::pin!(sender);
    let mut committed_written = false;
    let mut items = Items::default();

    loop {
        tokio::select! {
            biased;
            incoming = read.next() => match incoming {
                Some(Ok(Message::Text(body))) => {
                    let event: ServerEvent =
                        serde_json::from_str(&body).map_err(|_| SttError::BadResponse)?;
                    items.accept(event, commit_started.load(Ordering::Relaxed))?;
                    if let Some((committed, tentative)) = items.preview() {
                        on_partial(committed, tentative);
                    }
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(Message::Close(_))) | None => return Err(SttError::Network),
                Some(Ok(_)) => return Err(SttError::BadResponse),
                Some(Err(_)) => return Err(SttError::Network),
            },
            sent = &mut sender, if !committed_written => {
                sent?;
                committed_written = true;
            }
        }
        if committed_written {
            if let Some(result) = items.resolve() {
                return result;
            }
        }
    }
}

/// Append audio until finalize, then flush the conversion tail and commit.
async fn send_audio<W>(
    write: &mut W,
    mut control: mpsc::Receiver<Control>,
    queued_samples: &AtomicUsize,
    mut converter: MonoPcmInput,
    commit_started: &AtomicBool,
) -> Result<(), SttError>
where
    W: Sink<Message, Error = WsError> + Unpin,
{
    let mut hold = LeadingZeroHold::new();
    let mut pending: Vec<i16> = Vec::with_capacity(APPEND_SAMPLES * 2);
    loop {
        match control.recv().await {
            Some(Control::Chunk(samples)) => {
                if !hold.hold(&samples) {
                    let converted = converter
                        .push(&samples)
                        .map_err(|_| SttError::BadResponse)?;
                    pending.extend_from_slice(&converted);
                }
                queued_samples.fetch_sub(samples.len(), Ordering::Relaxed);
                while pending.len() >= APPEND_SAMPLES {
                    send(write, append(&pending[..APPEND_SAMPLES])).await?;
                    pending.drain(..APPEND_SAMPLES);
                }
            }
            Some(Control::Finalize) if hold.started() => {
                pending.extend(converter.finish().map_err(|_| SttError::BadResponse)?);
                for chunk in pending.chunks(APPEND_SAMPLES) {
                    send(write, append(chunk)).await?;
                }
                commit_started.store(true, Ordering::Relaxed);
                let commit = json!({ "type": "input_audio_buffer.commit" });
                return send(write, Message::text(commit.to_string())).await;
            }
            // Cancelled, or a fully digital-zero take that sent no audio: close
            // without committing so nothing is transcribed.
            Some(Control::Finalize) | None => {
                let _ = timeout(Duration::from_secs(1), write.send(Message::Close(None))).await;
                return Err(SttError::Network);
            }
        }
    }
}

fn append(samples: &[i16]) -> Message {
    Message::text(
        json!({
            "type": "input_audio_buffer.append",
            "audio": STANDARD.encode(samples_to_le_bytes(samples)),
        })
        .to_string(),
    )
}

async fn send<W>(write: &mut W, message: Message) -> Result<(), SttError>
where
    W: Sink<Message, Error = WsError> + Unpin,
{
    timeout(WRITE_TIMEOUT, write.send(message))
        .await
        .map_err(|_| SttError::Timeout)?
        .map_err(|_| SttError::Network)
}

#[cfg(test)]
#[path = "openai_ws_tests.rs"]
mod tests;
