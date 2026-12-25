//! AssemblyAI Universal Streaming v3 over WebSocket.
//!
//! Audio is converted to 16 kHz mono s16le on this provider task, framed in
//! 100 ms binary messages, and committed only after formatted end-of-turn
//! updates so live preview text never rewrites or shrinks.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{Sink, SinkExt, StreamExt};
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::{
    client::IntoClientRequest,
    handshake::client::Request,
    http::{header::AUTHORIZATION, HeaderValue},
    protocol::{CloseFrame, WebSocketConfig},
    Error as WsError, Message,
};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::cloud_stt::common::{samples_to_le_bytes, SttError};
use crate::cloud_stt::pcm16::Mono16Input;
use crate::cloud_stt::ws_audio::Control;
use crate::cloud_stt::ws_session::{self, AudioQueue, StreamHandle};

use super::{
    ASSEMBLYAI_37_RT_AGENT_MODEL, ASSEMBLYAI_37_RT_MODEL, DEFAULT_MODEL, DEFAULT_WS_ENDPOINT,
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_MESSAGE_BYTES: usize = 64 * 1024;
// AssemblyAI accepts 20–1000 ms chunks and recommends 50–100 ms; pad short tails to 50 ms.
const FRAME_SAMPLES: usize = 1_600; // 100 ms at 16 kHz mono.
const MIN_FRAME_SAMPLES: usize = 800;

/// Connection parameters. The API key is used only in the upgrade header and
/// is never logged or placed in the URL.
pub(crate) struct AssemblyAiStreamConfig {
    pub api_key: String,
    /// Test-only loopback override; production uses AssemblyAI's endpoint.
    pub endpoint: Option<String>,
    pub model: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub language: Option<String>,
    pub keyterms: Vec<String>,
}

/// Connect on the tap worker; recording can enqueue bounded audio immediately.
pub(crate) fn open_on(
    runtime: &tokio::runtime::Handle,
    config: AssemblyAiStreamConfig,
    on_partial: impl Fn(String, String) + Send + 'static,
) -> StreamHandle {
    ws_session::spawn_on(runtime, config.sample_rate, config.channels, |audio| async move {
        run(config, audio, on_partial).await
    })
}

#[cfg(test)]
pub(crate) fn open(
    config: AssemblyAiStreamConfig,
    on_partial: impl Fn(String, String) + Send + 'static,
) -> StreamHandle {
    open_on(&tokio::runtime::Handle::current(), config, on_partial)
}

async fn run(
    config: AssemblyAiStreamConfig,
    audio: AudioQueue,
    on_partial: impl Fn(String, String),
) -> Result<String, SttError> {
    let converter =
        Mono16Input::new(config.sample_rate, config.channels).map_err(|_| SttError::BadResponse)?;
    let request = upgrade_request(
        config.endpoint.as_deref(),
        &config.api_key,
        &config.model,
        config.language.as_deref(),
    )?;
    let stream = connect_bounded(request).await?;
    let expected_model = rt_model(&config.model);
    let mut stream = handshake(stream, expected_model).await?;
    if !config.keyterms.is_empty() {
        let configuration = serde_json::json!({
            "type": "UpdateConfiguration",
            "keyterms_prompt": config.keyterms,
        });
        send_text(&mut stream, &configuration.to_string()).await?;
    }
    let (write, read) = stream.split();
    run_connected_parts(write, read, audio, converter, on_partial).await
}

pub(super) fn rt_model(model: &str) -> &'static str {
    if model == DEFAULT_MODEL {
        ASSEMBLYAI_37_RT_AGENT_MODEL
    } else {
        ASSEMBLYAI_37_RT_MODEL
    }
}

pub(super) fn ws_url(
    endpoint: Option<&str>,
    model: &str,
    key: &str,
    language: Option<&str>,
) -> Result<reqwest::Url, SttError> {
    if key.is_empty() || key.len() > 4096 || key.chars().any(char::is_whitespace) {
        return Err(SttError::Auth);
    }
    let endpoint = endpoint.unwrap_or(DEFAULT_WS_ENDPOINT);
    let mut url = reqwest::Url::parse(endpoint).map_err(|_| SttError::BadResponse)?;
    let host = url.host_str().ok_or(SttError::BadResponse)?;
    if !(url.scheme() == "wss" || (url.scheme() == "ws" && super::is_loopback_host(host)))
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || endpoint.contains(key)
    {
        return Err(SttError::BadResponse);
    }
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("sample_rate", "16000");
        query.append_pair("encoding", "pcm_s16le");
        query.append_pair("speech_model", rt_model(model));
        if let Some(language) = language
            .map(str::trim)
            .filter(|language| !language.is_empty())
        {
            if !super::uses_streaming_language_detection(language) {
                let language =
                    super::normalize_streaming_language(language).ok_or(SttError::BadResponse)?;
                let codes = serde_json::json!([language]).to_string();
                query.append_pair("language_codes", &codes);
            }
        }
    }
    Ok(url)
}

fn upgrade_request(
    endpoint: Option<&str>,
    key: &str,
    model: &str,
    language: Option<&str>,
) -> Result<Request, SttError> {
    let url = ws_url(endpoint, model, key, language)?;
    let mut request = url
        .as_str()
        .into_client_request()
        .map_err(|_| SttError::BadResponse)?;
    let mut auth = HeaderValue::from_str(key).map_err(|_| SttError::Auth)?;
    auth.set_sensitive(true);
    request.headers_mut().insert(AUTHORIZATION, auth);
    Ok(request)
}

fn map_ws_error(error: WsError) -> SttError {
    match error {
        WsError::Http(response) => match response.status().as_u16() {
            401 | 403 => SttError::Auth,
            408 | 504 => SttError::Timeout,
            429 => SttError::RateLimited,
            500..=599 => SttError::Server,
            _ => SttError::BadResponse,
        },
        WsError::Protocol(_) | WsError::Capacity(_) | WsError::Utf8 => SttError::BadResponse,
        _ => SttError::Network,
    }
}

fn socket_bounds() -> WebSocketConfig {
    WebSocketConfig::default()
        .read_buffer_size(16 * 1024)
        .write_buffer_size(0)
        .max_write_buffer_size(MAX_MESSAGE_BYTES * 2)
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES))
}

async fn connect_bounded(
    request: Request,
) -> Result<WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>, SttError> {
    let connector = crate::tls::websocket_connector().map_err(|_| SttError::Network)?;
    timeout(
        CONNECT_TIMEOUT,
        tokio_tungstenite::connect_async_tls_with_config(
            request,
            Some(socket_bounds()),
            false,
            Some(connector),
        ),
    )
    .await
    .map_err(|_| SttError::Timeout)?
    .map(|(stream, _)| stream)
    .map_err(map_ws_error)
}

async fn next<S>(stream: &mut WebSocketStream<S>) -> Result<Message, SttError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    stream
        .next()
        .await
        .ok_or(SttError::Network)?
        .map_err(map_ws_error)
}

async fn handshake<S>(
    mut stream: WebSocketStream<S>,
    expected_model: &str,
) -> Result<WebSocketStream<S>, SttError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    timeout(HANDSHAKE_TIMEOUT, async {
        loop {
            match next(&mut stream).await? {
                Message::Text(body) => {
                    let value: serde_json::Value =
                        serde_json::from_str(&body).map_err(|_| SttError::BadResponse)?;
                    if value.get("type").and_then(|v| v.as_str()) == Some("Begin") {
                        let applied = value
                            .get("configuration")
                            .and_then(|configuration| configuration.get("model"))
                            .and_then(|model| model.as_str())
                            .ok_or(SttError::BadResponse)?;
                        if applied != expected_model {
                            return Err(SttError::ModelUnavailable);
                        }
                        return Ok(stream);
                    }
                    if is_error_message(&value) {
                        return Err(server_error(&value));
                    }
                    return Err(SttError::BadResponse);
                }
                Message::Ping(_) | Message::Pong(_) => {}
                Message::Close(Some(frame)) => return Err(close_error(&frame)),
                _ => return Err(SttError::BadResponse),
            }
        }
    })
    .await
    .map_err(|_| SttError::Timeout)?
}

pub(super) fn is_error_message(value: &serde_json::Value) -> bool {
    value.get("type").and_then(|v| v.as_str()) == Some("Error")
        || value.get("error").is_some_and(|v| !v.is_null())
}

fn server_error(value: &serde_json::Value) -> SttError {
    let code = value
        .get("error_code")
        .and_then(|v| v.as_u64())
        .unwrap_or_default() as u16;
    let message = value.get("error").and_then(|error| {
        error
            .as_str()
            .or_else(|| error.get("message").and_then(|message| message.as_str()))
    });
    classify_assemblyai_error(code, message)
}

pub(super) fn classify_assemblyai_error(code: u16, message: Option<&str>) -> SttError {
    match code {
        1008 => {
            if message.is_some_and(|message| {
                message
                    .to_lowercase()
                    .contains("too many concurrent sessions")
            }) {
                SttError::RateLimited
            } else {
                SttError::Auth
            }
        }
        4001 => SttError::Auth,
        3009 | 4029 | 4102 => SttError::RateLimited,
        4002 | 4003 => SttError::ModelUnavailable,
        1011 | 1013 | 3005 => SttError::Server,
        _ => SttError::Network,
    }
}

fn close_error(frame: &CloseFrame) -> SttError {
    classify_assemblyai_error(u16::from(frame.code), Some(frame.reason.as_str()))
}

#[derive(Default)]
pub(super) struct PreviewState {
    committed: String,
    last_committed_order: Option<u64>,
    held_unformatted: Option<(u64, String)>,
    current_order: Option<u64>,
    current_text: String,
}

impl PreviewState {
    fn append(committed: &mut String, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        if !committed.is_empty() {
            committed.push(' ');
        }
        committed.push_str(text);
    }

    fn already_committed(&self, order: u64) -> bool {
        self.last_committed_order.is_some_and(|last| order <= last)
    }

    fn commit(&mut self, order: u64, text: &str) {
        if self.already_committed(order) {
            return;
        }
        Self::append(&mut self.committed, text);
        self.last_committed_order = Some(order);
    }

    fn release_held_before(&mut self, order: u64) {
        let release = self
            .held_unformatted
            .as_ref()
            .is_some_and(|(held_order, _)| *held_order < order);
        if release {
            let (held_order, text) = self.held_unformatted.take().expect("checked above");
            self.commit(held_order, &text);
        }
    }

    pub(super) fn turn(&mut self, order: u64, transcript: &str, end: bool, formatted: bool) {
        self.release_held_before(order);
        if end {
            if formatted {
                self.commit(order, transcript);
                if self
                    .held_unformatted
                    .as_ref()
                    .is_some_and(|(held, _)| *held == order)
                {
                    self.held_unformatted = None;
                }
            } else if !self.already_committed(order)
                && self
                    .held_unformatted
                    .as_ref()
                    .is_none_or(|(held, _)| order >= *held)
            {
                self.held_unformatted = Some((order, transcript.trim().to_owned()));
            }
            if self.current_order == Some(order) {
                self.current_order = None;
                self.current_text.clear();
            }
        } else if !self.already_committed(order)
            && self
                .held_unformatted
                .as_ref()
                .is_none_or(|(held, _)| order >= *held)
            && self.current_order.is_none_or(|current| order >= current)
        {
            self.current_order = Some(order);
            self.current_text = transcript.to_owned();
        }
    }

    pub(super) fn tentative(&self) -> String {
        let mut tentative = String::new();
        if let Some((_, text)) = &self.held_unformatted {
            Self::append(&mut tentative, text);
        }
        if self.current_order.is_some() {
            Self::append(&mut tentative, &self.current_text);
        }
        tentative
    }

    fn finish(mut self) -> String {
        // Only an end-of-turn transcript is authoritative. A still-open partial
        // turn is retranscribed by the server and must not become final text.
        if let Some((order, text)) = self.held_unformatted.take() {
            self.commit(order, &text);
        }
        self.committed
    }
}

async fn run_connected_parts<W, R>(
    write: W,
    mut read: R,
    audio: AudioQueue,
    converter: Mono16Input,
    on_partial: impl Fn(String, String),
) -> Result<String, SttError>
where
    W: Sink<Message, Error = WsError> + Unpin,
    R: futures_util::Stream<Item = Result<Message, WsError>> + Unpin,
{
    let terminate_sent = Arc::new(AtomicBool::new(false));
    let sender = send_audio(
        write,
        audio.control,
        &audio.queued_samples,
        converter,
        terminate_sent.clone(),
    );
    tokio::pin!(sender);
    let mut writer: Option<W> = None;
    let mut finalizing = false;
    let mut state = PreviewState::default();
    let mut last_committed = String::new();
    let mut last_tentative = String::new();

    loop {
        tokio::select! {
            biased;
            incoming = read.next() => match incoming {
                Some(Ok(Message::Text(body))) => {
                    let value: serde_json::Value = serde_json::from_str(&body)
                        .map_err(|_| SttError::BadResponse)?;
                    if is_error_message(&value) {
                        return Err(server_error(&value));
                    }
                    match value.get("type").and_then(|v| v.as_str()) {
                        Some("Turn") => {
                            let order = value.get("turn_order").and_then(|v| v.as_u64())
                                .ok_or(SttError::BadResponse)?;
                            let transcript = value.get("transcript").and_then(|v| v.as_str())
                                .ok_or(SttError::BadResponse)?;
                            let end = value.get("end_of_turn").and_then(|v| v.as_bool())
                                .ok_or(SttError::BadResponse)?;
                            let formatted = value.get("turn_is_formatted").and_then(|v| v.as_bool())
                                .ok_or(SttError::BadResponse)?;
                            state.turn(order, transcript, end, formatted);
                            let committed = state.committed.clone();
                            let tentative = state.tentative();
                            if committed != last_committed || tentative != last_tentative {
                                if !committed.starts_with(&last_committed) {
                                    return Err(SttError::BadResponse);
                                }
                                last_committed = committed.clone();
                                last_tentative = tentative.clone();
                                on_partial(committed, tentative);
                            }
                        }
                        Some("Termination") if terminate_sent.load(Ordering::Relaxed) => {
                            if let Some(mut writer) = writer.take() {
                                let _ = timeout(WRITE_TIMEOUT, writer.flush()).await;
                            }
                            return Ok(state.finish());
                        }
                        Some("Termination") => return Err(SttError::Network),
                        Some(_) => {}
                        None => return Err(SttError::BadResponse),
                    }
                }
                // Any socket close before an explicit `Termination` message is
                // premature — fail closed so stop falls back to batch REST.
                Some(Ok(Message::Close(Some(frame)))) => return Err(close_error(&frame)),
                Some(Ok(Message::Close(None))) | None => return Err(SttError::Network),
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(_)) => return Err(SttError::BadResponse),
                Some(Err(error)) => return Err(map_ws_error(error)),
            },
            sent = &mut sender, if !finalizing => {
                writer = Some(sent?);
                finalizing = true;
            }
        }
    }
}

async fn send_audio<W>(
    mut write: W,
    mut control: mpsc::Receiver<Control>,
    queued_samples: &AtomicUsize,
    mut converter: Mono16Input,
    terminate_sent: Arc<AtomicBool>,
) -> Result<W, SttError>
where
    W: Sink<Message, Error = WsError> + Unpin,
{
    let mut pending = Vec::new();
    let mut hold = super::super::ws_audio::LeadingZeroHold::new();
    loop {
        match control.recv().await {
            Some(Control::Chunk(samples)) => {
                let queued = samples.len();
                if hold.hold(&samples) {
                    queued_samples.fetch_sub(queued, Ordering::Relaxed);
                    continue;
                }
                let converted = converter.push(&samples);
                queued_samples.fetch_sub(queued, Ordering::Relaxed);
                pending.extend_from_slice(&converted.map_err(|_| SttError::BadResponse)?);
                send_full_frames(&mut write, &mut pending).await?;
            }
            Some(Control::Finalize) => {
                if !hold.started() {
                    // A fully digital-zero take never billed a turn: close
                    // without terminating so dead-input recovery owns it.
                    let _ = timeout(WRITE_TIMEOUT, write.send(Message::Close(None))).await;
                    return Err(SttError::Network);
                }
                let tail = converter.finish().map_err(|_| SttError::BadResponse)?;
                pending.extend_from_slice(&tail);
                send_full_frames(&mut write, &mut pending).await?;
                if !pending.is_empty() {
                    if pending.len() < MIN_FRAME_SAMPLES {
                        pending.resize(MIN_FRAME_SAMPLES, 0);
                    }
                    send_frame(&mut write, &pending).await?;
                    pending.clear();
                }
                send_text(&mut write, r#"{"type":"Terminate"}"#).await?;
                terminate_sent.store(true, Ordering::Relaxed);
                return Ok(write);
            }
            None => {
                let _ = timeout(WRITE_TIMEOUT, write.send(Message::Close(None))).await;
                return Err(SttError::Network);
            }
        }
    }
}

async fn send_full_frames<W>(write: &mut W, pending: &mut Vec<i16>) -> Result<(), SttError>
where
    W: Sink<Message, Error = WsError> + Unpin,
{
    while pending.len() >= FRAME_SAMPLES {
        let frame: Vec<i16> = pending.drain(..FRAME_SAMPLES).collect();
        send_frame(write, &frame).await?;
    }
    Ok(())
}

async fn send_frame<W>(write: &mut W, samples: &[i16]) -> Result<(), SttError>
where
    W: Sink<Message, Error = WsError> + Unpin,
{
    timeout(
        WRITE_TIMEOUT,
        write.send(Message::binary(samples_to_le_bytes(samples))),
    )
    .await
    .map_err(|_| SttError::Timeout)?
    .map_err(map_ws_error)
}

async fn send_text<W>(write: &mut W, text: &str) -> Result<(), SttError>
where
    W: Sink<Message, Error = WsError> + Unpin,
{
    timeout(WRITE_TIMEOUT, write.send(Message::text(text)))
        .await
        .map_err(|_| SttError::Timeout)?
        .map_err(map_ws_error)
}
