//! Gemini Live transcription over WebSocket (`VERBATIM`, manual VAD).
//!
//! Isolated: only the CLI probe calls this. The desktop app stays REST-only for
//! Gemini until a live-key smoke confirms header auth and event ordering.
//!
//! The provider task converts device audio to 16 kHz mono and brackets it with
//! `activityStart`/`activityEnd`. Text accumulates as it arrives, but a take
//! resolves only if a turn completion is read after `activityEnd` finished
//! writing. `inputTranscription` is unordered against that signal, so a short
//! grace window collects late text. Anything else is an error, so a caller's
//! REST-on-WAV fallback owns the take.
//!
//! Errors and logs never carry the key, transcript or vendor error text.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use futures_util::{Sink, SinkExt, StreamExt};
use serde::{de::IgnoredAny, Deserialize};
use serde_json::json;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::{sleep_until, timeout, Instant};
use tokio_tungstenite::tungstenite::{
    client::IntoClientRequest, http::HeaderValue, protocol::WebSocketConfig, Error as WsError,
    Message,
};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use super::common::{classify_status, samples_to_le_bytes, SttError};
use super::gemini::{is_language_hint, sanitize_vocabulary, valid_model};
use super::pcm16::MonoPcmInput;
use super::ws_audio::{Control, LeadingZeroHold};
use super::ws_session::{self, AudioQueue, StreamHandle};

const ENDPOINT: &str = "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
pub(crate) const DEFAULT_MODEL: &str = "gemini-transcribe-live-1";
const SAMPLE_RATE: u32 = 16_000;
/// 100 ms of 16 kHz mono.
const CHUNK_SAMPLES: usize = 1_600;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const SETUP_TIMEOUT: Duration = Duration::from_secs(10);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// Below the 3 s `StreamHandle::finalize` cap, so this module classifies the stall.
const FINALIZE_TIMEOUT: Duration = Duration::from_millis(2_500);
const POST_COMPLETE_GRACE: Duration = Duration::from_millis(250);
const MAX_MESSAGE_BYTES: usize = 1024 * 1024;
const MAX_TRANSCRIPT_BYTES: usize = 1024 * 1024;

/// Connection parameters. Deliberately not `Debug`: it holds the API key.
pub(crate) struct GeminiStreamConfig {
    pub api_key: String,
    /// Test-only override; anything but a loopback `ws` URL is rejected.
    pub endpoint: Option<String>,
    pub model: String,
    pub sample_rate: u32,
    pub channels: u16,
    /// BCP-47 hints. Empty (or `auto`) lets the model detect.
    pub languages: Vec<String>,
    pub vocabulary: Vec<String>,
    /// How long to keep collecting text after the turn completes.
    pub post_complete_grace: Duration,
    /// How long to wait for completion after `activityEnd`.
    pub finalize_timeout: Duration,
}

impl GeminiStreamConfig {
    pub(crate) fn new(api_key: String, sample_rate: u32, channels: u16) -> Self {
        Self {
            api_key,
            endpoint: None,
            model: DEFAULT_MODEL.to_string(),
            sample_rate,
            channels,
            languages: Vec::new(),
            vocabulary: Vec::new(),
            post_complete_grace: POST_COMPLETE_GRACE,
            finalize_timeout: FINALIZE_TIMEOUT,
        }
    }
}

/// Connect on a worker; audio can be enqueued (bounded) immediately.
/// `on_partial` receives `(committed, tentative)`; committed text only grows.
pub(crate) fn open_on(
    runtime: &tokio::runtime::Handle,
    config: GeminiStreamConfig,
    on_partial: impl Fn(String, String) + Send + 'static,
) -> StreamHandle {
    ws_session::spawn_on(runtime, config.sample_rate, config.channels, |audio| {
        run(config, audio, on_partial)
    })
}

#[cfg(test)]
pub(crate) fn open(
    config: GeminiStreamConfig,
    on_partial: impl Fn(String, String) + Send + 'static,
) -> StreamHandle {
    open_on(&tokio::runtime::Handle::current(), config, on_partial)
}

async fn run(
    config: GeminiStreamConfig,
    audio: AudioQueue,
    on_partial: impl Fn(String, String),
) -> Result<String, SttError> {
    // Reject a bad capture shape before opening a billable socket.
    let converter = MonoPcmInput::new(config.sample_rate, config.channels, SAMPLE_RATE)
        .map_err(|_| SttError::BadResponse)?;
    let setup = setup(&config)?;
    let mut stream = connect(&config).await?;
    send(&mut stream, setup).await?;
    timeout(SETUP_TIMEOUT, await_setup(&mut stream))
        .await
        .map_err(|_| SttError::Timeout)??;
    run_connected(stream, audio, converter, &config, on_partial).await
}

fn endpoint_url(endpoint: Option<&str>) -> Result<reqwest::Url, SttError> {
    let url =
        reqwest::Url::parse(endpoint.unwrap_or(ENDPOINT)).map_err(|_| SttError::BadResponse)?;
    let loopback = url
        .host_str()
        .and_then(|host| {
            host.trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .ok()
        })
        .is_some_and(|address| address.is_loopback());
    let bare = url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none();
    if endpoint.is_some() && !(url.scheme() == "ws" && loopback && bare) {
        return Err(SttError::BadResponse);
    }
    Ok(url)
}

/// The key travels only in a sensitive header, never in the URL.
async fn connect(
    config: &GeminiStreamConfig,
) -> Result<WebSocketStream<MaybeTlsStream<TcpStream>>, SttError> {
    let mut request = endpoint_url(config.endpoint.as_deref())?
        .as_str()
        .into_client_request()
        .map_err(|_| SttError::BadResponse)?;
    let mut key = HeaderValue::from_str(config.api_key.trim()).map_err(|_| SttError::Auth)?;
    if key.is_empty() {
        return Err(SttError::Auth);
    }
    key.set_sensitive(true);
    request.headers_mut().insert("x-goog-api-key", key);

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
        Ok(Err(WsError::Http(response))) => Err(status_error(response.status().as_u16())),
        Ok(Err(_)) => Err(SttError::Network),
        Err(_) => Err(SttError::Timeout),
    }
}

fn status_error(status: u16) -> SttError {
    match reqwest::StatusCode::from_u16(status) {
        Ok(reqwest::StatusCode::FORBIDDEN) => SttError::Auth,
        Ok(status) => classify_status(status),
        Err(_) => SttError::BadResponse,
    }
}

fn setup(config: &GeminiStreamConfig) -> Result<Message, SttError> {
    let model = config.model.trim();
    let model = model.strip_prefix("models/").unwrap_or(model);
    if !valid_model(model) {
        return Err(SttError::BadResponse);
    }
    let model = format!("models/{model}");
    let mut transcription = json!({ "mode": "VERBATIM" });
    let mut languages: Vec<&str> = Vec::new();
    for language in config.languages.iter().map(|language| language.trim()) {
        if is_language_hint(language)
            && !language.eq_ignore_ascii_case("auto")
            && !languages
                .iter()
                .any(|kept| kept.eq_ignore_ascii_case(language))
        {
            languages.push(language);
        }
    }
    if !languages.is_empty() {
        transcription["languageCodes"] = json!(languages);
    }
    let vocabulary = sanitize_vocabulary(&config.vocabulary.join("\n"));
    if !vocabulary.is_empty() {
        transcription["customVocabulary"] = json!(vocabulary);
    }
    Ok(Message::text(
        json!({ "setup": {
            "model": model,
            "generationConfig": { "responseModalities": ["TEXT"] },
            "realtimeInputConfig": { "automaticActivityDetection": { "disabled": true } },
            "inputAudioTranscription": transcription,
        }})
        .to_string(),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerMessage {
    setup_complete: Option<IgnoredAny>,
    server_content: Option<ServerContent>,
    error: Option<ServerError>,
}

/// `modelTurn` is deliberately not deserialized: only input text is wanted.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ServerContent {
    input_transcription: Option<Transcription>,
    interim_input_transcription: Option<Transcription>,
    turn_complete: bool,
    generation_complete: bool,
}

#[derive(Deserialize)]
struct Transcription {
    text: Option<String>,
}

/// Only the numeric classifier is read; the vendor message never is.
#[derive(Deserialize)]
struct ServerError {
    code: Option<u16>,
}

/// Google sends JSON in both text and binary frames. `None` is a control frame.
fn parse(message: Message) -> Result<Option<ServerMessage>, SttError> {
    let parsed: Result<ServerMessage, _> = match &message {
        Message::Text(body) => serde_json::from_str(body),
        Message::Binary(body) => serde_json::from_slice(body),
        Message::Ping(_) | Message::Pong(_) => return Ok(None),
        Message::Close(_) => return Err(SttError::Network),
        _ => return Err(SttError::BadResponse),
    };
    let parsed = parsed.map_err(|_| SttError::BadResponse)?;
    if let Some(error) = &parsed.error {
        return Err(error.code.map_or(SttError::BadResponse, status_error));
    }
    Ok(Some(parsed))
}

async fn await_setup<S>(stream: &mut WebSocketStream<S>) -> Result<(), SttError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    loop {
        let message = stream
            .next()
            .await
            .ok_or(SttError::Network)?
            .map_err(|_| SttError::Network)?;
        if parse(message)?.is_some_and(|message| message.setup_complete.is_some()) {
            return Ok(());
        }
    }
}

#[derive(Default)]
struct Transcript {
    committed: String,
    tentative: String,
}

impl Transcript {
    /// True when the preview changed.
    fn accept(&mut self, content: ServerContent) -> Result<bool, SttError> {
        let mut changed = false;
        if let Some(segment) = content
            .input_transcription
            .and_then(|t| t.text)
            .filter(|text| !text.trim().is_empty())
        {
            let suffix = joined(&self.committed, &segment);
            if self.committed.len() + suffix.len() > MAX_TRANSCRIPT_BYTES {
                return Err(SttError::BadResponse);
            }
            self.committed.push_str(&suffix);
            self.tentative.clear();
            changed = true;
        }
        // Present but empty (proto JSON may omit `text`) withdraws the interim.
        if let Some(interim) = content.interim_input_transcription {
            let text = interim.text.unwrap_or_default();
            // The pill draws the two spans back to back.
            let next = if text.trim().is_empty() {
                String::new()
            } else {
                joined(&self.committed, &text)
            };
            changed |= next != self.tentative;
            self.tentative = next;
        }
        Ok(changed)
    }

    /// Interim text that was never finalized means the take is truncated.
    fn resolve(&self) -> Result<String, SttError> {
        let text = self.committed.trim();
        if text.is_empty() || !self.tentative.is_empty() {
            return Err(SttError::BadResponse);
        }
        Ok(text.to_string())
    }
}

/// `next` as it reads after `before`: one space where neither side brought one
/// and `next` is not punctuation, never a doubled one.
fn joined(before: &str, next: &str) -> String {
    if before.is_empty() || before.ends_with(char::is_whitespace) {
        return next.trim_start().to_string();
    }
    let punctuation = next.starts_with(['.', ',', '!', '?', ';', ':', '।', '。', '，', '？', '！']);
    if punctuation || next.starts_with(char::is_whitespace) {
        next.to_string()
    } else {
        format!(" {next}")
    }
}

async fn run_connected<S>(
    stream: WebSocketStream<S>,
    audio: AudioQueue,
    converter: MonoPcmInput,
    config: &GeminiStreamConfig,
    on_partial: impl Fn(String, String),
) -> Result<String, SttError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (mut write, mut read) = stream.split();
    let sender = send_audio(&mut write, audio.control, &audio.queued_samples, converter);
    tokio::pin!(sender);
    let mut end_written = false;
    let mut turn_complete = false;
    let mut in_grace = false;
    let mut deadline: Option<Instant> = None;
    let mut transcript = Transcript::default();

    loop {
        tokio::select! {
            biased;
            // First, so a chatty server cannot starve it.
            () = sleep_until(deadline.unwrap_or_else(Instant::now)), if deadline.is_some() => {
                return if in_grace { transcript.resolve() } else { Err(SttError::Timeout) };
            }
            // Ahead of the reader, so a reply to `activityEnd` is never read first.
            sent = &mut sender, if !end_written => {
                sent?;
                end_written = true;
                deadline = Some(Instant::now() + config.finalize_timeout);
            }
            incoming = read.next() => match incoming {
                // A hang-up after completion cannot retract the turn.
                None | Some(Err(_) | Ok(Message::Close(_))) => {
                    return if in_grace { transcript.resolve() } else { Err(SttError::Network) };
                }
                Some(Ok(message)) => {
                    let Some(content) = parse(message)?.and_then(|m| m.server_content) else {
                        continue;
                    };
                    // Completion only counts once our `activityEnd` is written.
                    turn_complete |=
                        end_written && (content.turn_complete || content.generation_complete);
                    if transcript.accept(content)? {
                        on_partial(transcript.committed.clone(), transcript.tentative.clone());
                    }
                }
            },
        }
        if end_written && turn_complete && !in_grace {
            in_grace = true;
            deadline = Some(Instant::now() + config.post_complete_grace);
        }
    }
}

/// Stream audio until finalize, then flush the conversion tail and end the
/// activity. `audioStreamEnd` belongs to automatic VAD and is never sent.
async fn send_audio<W>(
    write: &mut W,
    mut control: mpsc::Receiver<Control>,
    queued_samples: &AtomicUsize,
    mut converter: MonoPcmInput,
) -> Result<(), SttError>
where
    W: Sink<Message, Error = WsError> + Unpin,
{
    let mut hold = LeadingZeroHold::new();
    let mut activity_started = false;
    let mut pending: Vec<i16> = Vec::with_capacity(CHUNK_SAMPLES * 2);
    loop {
        match control.recv().await {
            Some(Control::Chunk(samples)) => {
                if !hold.hold(&samples) {
                    if !activity_started {
                        send(write, activity("activityStart")).await?;
                        activity_started = true;
                    }
                    let converted = converter
                        .push(&samples)
                        .map_err(|_| SttError::BadResponse)?;
                    pending.extend_from_slice(&converted);
                }
                queued_samples.fetch_sub(samples.len(), Ordering::Relaxed);
                while pending.len() >= CHUNK_SAMPLES {
                    send(write, audio_frame(&pending[..CHUNK_SAMPLES])).await?;
                    pending.drain(..CHUNK_SAMPLES);
                }
            }
            Some(Control::Finalize) if hold.started() => {
                pending.extend(converter.finish().map_err(|_| SttError::BadResponse)?);
                for chunk in pending.chunks(CHUNK_SAMPLES) {
                    send(write, audio_frame(chunk)).await?;
                }
                return send(write, activity("activityEnd")).await;
            }
            // A take with no speech sent: close and report it as empty.
            Some(Control::Finalize) => {
                let _ = timeout(Duration::from_secs(1), write.send(Message::Close(None))).await;
                return Err(SttError::BadResponse);
            }
            // Cancelled.
            None => {
                let _ = timeout(Duration::from_secs(1), write.send(Message::Close(None))).await;
                return Err(SttError::Network);
            }
        }
    }
}

fn activity(kind: &str) -> Message {
    Message::text(json!({ "realtimeInput": { kind: {} } }).to_string())
}

fn audio_frame(samples: &[i16]) -> Message {
    Message::text(
        json!({ "realtimeInput": { "audio": {
            "data": STANDARD.encode(samples_to_le_bytes(samples)),
            "mimeType": "audio/pcm;rate=16000",
        }}})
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
#[path = "gemini_ws_tests.rs"]
mod tests;
