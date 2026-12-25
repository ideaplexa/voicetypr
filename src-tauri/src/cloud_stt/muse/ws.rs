//! Meta Muse realtime speech transcription over its WebSocket protocol.
//!
//! Unlike the batch adapter, audio is streamed while the user speaks. The
//! provider task owns all PCM conversion (device-rate interleaved input to
//! 16 kHz mono), emits only contiguous completed turns as append-only preview
//! text, and treats any incomplete shutdown as an error so the caller's batch
//! transcription fallback owns the result.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use futures_util::{stream::SplitSink, Sink, SinkExt, StreamExt};
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::{
    protocol::frame::coding::CloseCode, Error as WsError, Message,
};

use crate::cloud_stt::common::samples_to_le_bytes;
use crate::cloud_stt::ws_session::{self, AudioQueue, StreamHandle};

use super::input::{configured_keywords, language_name};
use super::protocol::{Authorization, ClientEvent, Handshake, ServerEvent};
use super::transcribe::stt_error;
use super::transport::{
    close_error, connect_bounded, handshake_exchange, json_frame, map_ws_error, send,
    upgrade_request, FinalTurns,
};
use super::types::{MuseConfig, MuseError, CHUNK_BYTES, MODEL, WRITE_TIMEOUT};
use crate::cloud_stt::pcm16::Mono16Input;

/// Connection parameters. The API key is used only in the upgrade header and
/// Muse handshake frame; it is never logged.
pub(crate) struct MuseStreamConfig {
    pub api_key: String,
    /// Test-only loopback override; production uses Muse's default endpoint.
    pub endpoint: Option<String>,
    pub sample_rate: u32,
    pub channels: u16,
    pub language: Option<String>,
    pub keywords: Vec<String>,
}

/// Connect on the tap worker; recording can enqueue bounded audio immediately.
pub(crate) fn open_on(
    runtime: &tokio::runtime::Handle,
    config: MuseStreamConfig,
    on_partial: impl Fn(String, String) + Send + 'static,
) -> StreamHandle {
    ws_session::spawn_on(runtime, config.sample_rate, config.channels, |audio| async move {
        run(config, audio, on_partial).await.map_err(stt_error)
    })
}

#[cfg(test)]
pub(crate) fn open(
    config: MuseStreamConfig,
    on_partial: impl Fn(String, String) + Send + 'static,
) -> StreamHandle {
    open_on(&tokio::runtime::Handle::current(), config, on_partial)
}

async fn run(
    config: MuseStreamConfig,
    audio: AudioQueue,
    on_partial: impl Fn(String, String),
) -> Result<String, MuseError> {
    // Validate the capture shape before opening a billable socket. Conversion
    // itself happens only after the handshake, on this async worker.
    let converter = Mono16Input::new(config.sample_rate, config.channels)?;
    let keywords = configured_keywords(&MuseConfig {
        api_key: &config.api_key,
        endpoint: config.endpoint.as_deref(),
        language: config.language.as_deref(),
        vocabulary_file: None,
        keywords: Some(config.keywords.clone()),
    })?;
    let (request, token) = upgrade_request(config.endpoint.as_deref(), &config.api_key)?;
    let handshake = json_frame(&Handshake {
        authorization: Authorization {
            access_token: &token,
        },
        audio_encoding: "PCM_16KHZ",
        model: MODEL,
        mode: "ENDPOINTING",
        language_bias: language_name(config.language.as_deref())?.map(|name| [name]),
        keywords,
    })?;
    let mut stream = connect_bounded(request).await?;
    handshake_exchange(&mut stream, handshake).await?;
    run_connected(stream, audio, converter, on_partial).await
}

/// Drive an authenticated socket. `converter` is pre-validated before connect;
/// buffered control audio starts draining immediately after the handshake.
pub(super) async fn run_connected<S>(
    stream: tokio_tungstenite::WebSocketStream<S>,
    audio: AudioQueue,
    converter: Mono16Input,
    on_partial: impl Fn(String, String),
) -> Result<String, MuseError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (write, mut read) = stream.split();
    let sender = send_audio(write, audio.control, &audio.queued_samples, converter);
    tokio::pin!(sender);
    let mut writer: Option<SplitSink<tokio_tungstenite::WebSocketStream<S>, Message>> = None;
    let mut finalizing = false;
    let mut turns = FinalTurns::default();
    let mut emitted = String::new();

    loop {
        tokio::select! {
            biased;
            incoming = read.next() => match incoming {
                Some(Ok(Message::Text(body))) => {
                    let event: ServerEvent = serde_json::from_str(&body)
                        .map_err(|_| MuseError::Protocol)?;
                    let completed = matches!(event, ServerEvent::SpeechComplete { .. });
                    turns.accept(event)?;
                    if completed {
                        let committed = turns.committed_prefix();
                        if committed != emitted {
                            // The contiguous-prefix construction should make this
                            // impossible; treat a violation as a protocol failure
                            // rather than ever rewinding live preview text.
                            if !committed.starts_with(&emitted) {
                                return Err(MuseError::Protocol);
                            }
                            emitted = committed.clone();
                            on_partial(committed, String::new());
                        }
                    }
                }
                Some(Ok(Message::Close(Some(frame)))) => {
                    if frame.code == CloseCode::Normal && finalizing {
                        if let Some(mut writer) = writer.take() {
                            let _ = timeout(WRITE_TIMEOUT, writer.flush()).await;
                        }
                        return Ok(turns.finish());
                    }
                    return Err(close_error(frame.code));
                }
                Some(Ok(Message::Close(None))) | None => return Err(MuseError::Network),
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(_)) => return Err(MuseError::Protocol),
                Some(Err(error)) => return Err(map_ws_error(error)),
            },
            sent = &mut sender, if !finalizing => {
                writer = Some(sent?);
                finalizing = true;
            }
        }
    }
}

/// Send device chunks until finalize, then flush the conversion tail and send
/// Muse's end-of-stream event. Returning the writer lets the receiver half
/// complete the WebSocket close handshake after the server's normal close.
async fn send_audio<W>(
    mut write: W,
    mut control: mpsc::Receiver<super::super::ws_audio::Control>,
    queued_samples: &AtomicUsize,
    mut converter: Mono16Input,
) -> Result<W, MuseError>
where
    W: Sink<Message, Error = WsError> + Unpin,
{
    let mut hold = super::super::ws_audio::LeadingZeroHold::new();
    loop {
        match control.recv().await {
            Some(super::super::ws_audio::Control::Chunk(samples)) => {
                let queued = samples.len();
                if hold.hold(&samples) {
                    queued_samples.fetch_sub(queued, Ordering::Relaxed);
                    continue;
                }
                let converted = converter.push(&samples);
                queued_samples.fetch_sub(queued, Ordering::Relaxed);
                send_pcm(&mut write, &converted?).await?;
            }
            Some(super::super::ws_audio::Control::Finalize) => {
                if !hold.started() {
                    // A fully digital-zero take never billed a turn: close
                    // without end-of-stream so dead-input recovery owns it.
                    let _ = timeout(Duration::from_secs(1), write.send(Message::Close(None))).await;
                    return Err(MuseError::Network);
                }
                send_pcm(&mut write, &converter.finish()?).await?;
                send(&mut write, json_frame(&ClientEvent::EndStream)?).await?;
                return Ok(write);
            }
            None => {
                let _ = timeout(Duration::from_secs(1), write.send(Message::Close(None))).await;
                return Err(MuseError::Network);
            }
        }
    }
}

async fn send_pcm<W>(write: &mut W, samples: &[i16]) -> Result<(), MuseError>
where
    W: Sink<Message, Error = WsError> + Unpin,
{
    // `CHUNK_BYTES` is Muse's 80 ms byte budget; halve it to samples.
    for chunk in samples.chunks(CHUNK_BYTES / 2) {
        if !chunk.is_empty() {
            send(write, Message::binary(samples_to_le_bytes(chunk))).await?;
        }
    }
    Ok(())
}
