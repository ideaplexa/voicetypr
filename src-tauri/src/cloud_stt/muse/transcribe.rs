use std::path::Path;
use std::time::Duration;

use crate::cloud_stt::common;
use futures_util::{SinkExt, StreamExt};
use tokio::time::{sleep, timeout};
use tokio_tungstenite::tungstenite::{
    protocol::{frame::coding::CloseCode, WebSocketConfig},
    Message,
};

use super::input::{configured_keywords, language_name, read_bounded, wav_pcm};
use super::protocol::{
    Authorization, ClientEvent, Handshake, HandshakeAck, HandshakeReply, ServerEvent,
};
use super::transport::{
    close_error, json_frame, map_ws_error, next, send, server_error, upgrade_request, FinalTurns,
};
use super::types::{
    MuseConfig, MuseError, CHUNK_BYTES, CONNECT_TIMEOUT, HANDSHAKE_TIMEOUT, MAX_MESSAGE_BYTES,
    MAX_WAV_BYTES, MODEL, READ_TIMEOUT, SAMPLE_RATE, WRITE_TIMEOUT,
};
use super::MuseTranscript;

pub(super) fn is_muse_wav(path: &Path) -> bool {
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
pub(in crate::cloud_stt) async fn transcribe_typed(
    api_key: &str,
    audio_path: &Path,
    language: Option<&str>,
    vocabulary: Option<&crate::writing::WritingSettings>,
) -> Result<crate::cloud_stt::CloudTranscript, common::SttError> {
    transcribe_typed_at(None, api_key, audio_path, language, vocabulary).await
}

pub(in crate::cloud_stt) async fn transcribe_typed_at(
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

pub(super) fn stt_error(error: MuseError) -> common::SttError {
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

pub(super) async fn transcribe_with_read_timeout(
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
