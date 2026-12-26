use std::path::Path;
use std::time::Duration;

use reqwest::header::{HeaderValue, ACCEPT, AUTHORIZATION};
use reqwest::multipart::{Form, Part};
use reqwest::Url;
use tokio::sync::watch;
use tokio::time::timeout;

use crate::common;

use super::input::{configured_keywords, language_name, read_bounded, wav_pcm};
use super::protocol::{TranscribeRequest, TranscribeResponse};
use super::types::{
    MuseConfig, MuseError, MAX_TRANSCRIPT_BYTES, MAX_WAV_BYTES, MODEL, SAMPLE_RATE,
};
use super::MuseTranscript;

const DEFAULT_TRANSCRIBE_ENDPOINT: &str = "https://api.meta.ai/v1/asr/transcribe";

/// Deadline for connect, upload and the full response. 16 kHz mono PCM16 is
/// 256 kbps, so 1.5x the recording length lets an uplink that slow finish with
/// room to spare, and a short take on a dead connection still fails in about
/// half a minute. Ten minutes of audio gets 15.5, inside the executor watchdog.
pub fn request_timeout(audio_duration_ms: u64) -> Duration {
    Duration::from_millis(audio_duration_ms * 3 / 2) + Duration::from_secs(30)
}

/// The upload fails when no audio leaves for this long, so a connection that
/// died partway does not hold the take until its full deadline.
const UPLOAD_STALL: Duration = Duration::from_secs(30);
const UPLOAD_CHUNK_BYTES: usize = 64 * 1024;
/// Room for the transcript plus the per-turn copies the server also returns.
pub(super) const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(super) struct Deadlines {
    pub(super) total: fn(u64) -> Duration,
    pub(super) stall: Duration,
}

const DEADLINES: Deadlines = Deadlines {
    total: request_timeout,
    stall: UPLOAD_STALL,
};

pub fn is_muse_wav(path: &Path) -> bool {
    hound::WavReader::open(path).is_ok_and(|reader| {
        let spec = reader.spec();
        spec.channels == 1
            && spec.sample_rate == SAMPLE_RATE as u32
            && spec.bits_per_sample == 16
            && spec.sample_format == hound::SampleFormat::Int
    })
}

fn validate_key_material(key: &str) -> Result<(), MuseError> {
    if key.is_empty() || key.len() > 4096 || key.chars().any(char::is_whitespace) {
        return Err(MuseError::Auth);
    }
    Ok(())
}

pub(super) fn transcribe_endpoint(endpoint: Option<&str>, key: &str) -> Result<Url, MuseError> {
    validate_key_material(key)?;
    let endpoint = endpoint.unwrap_or(DEFAULT_TRANSCRIBE_ENDPOINT);
    let url = Url::parse(endpoint).map_err(|_| MuseError::BadRequest)?;
    let loopback = url
        .host_str()
        .and_then(|host| {
            host.trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .ok()
        })
        .is_some_and(|address| address.is_loopback());
    let secure = url.scheme() == "https" || (cfg!(test) && url.scheme() == "http" && loopback);
    if !secure
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || (endpoint != DEFAULT_TRANSCRIBE_ENDPOINT && endpoint.contains(key))
    {
        return Err(MuseError::BadRequest);
    }
    Ok(url)
}

fn transport_error(error: &reqwest::Error) -> MuseError {
    match common::classify_reqwest_err(error) {
        common::SttError::Timeout => MuseError::Timeout,
        _ => MuseError::Network,
    }
}

fn status_error(status: reqwest::StatusCode) -> MuseError {
    match status.as_u16() {
        401 | 403 => MuseError::Auth,
        408 | 504 => MuseError::Timeout,
        413 => MuseError::OversizedAudio,
        429 => MuseError::RateLimited,
        400..=499 => MuseError::BadRequest,
        500..=599 => MuseError::Network,
        _ => MuseError::Protocol,
    }
}

/// Transcribe a canonical 16 kHz mono 16-bit PCM WAV using precompiled keywords.
/// Callers with non-canonical file formats normalize before calling this function.
pub async fn transcribe_wav_at(
    endpoint: Option<&str>,
    api_key: &str,
    audio_path: &Path,
    language: Option<&str>,
    keywords: Vec<String>,
) -> Result<crate::CloudTranscript, common::SttError> {
    common::check_submission()?;
    let config = MuseConfig {
        api_key,
        endpoint,
        language,
        vocabulary_file: None,
        keywords: Some(keywords),
    };
    let prepared = prepare_upload(audio_path, &config).map_err(stt_error)?;
    common::check_submission()?;
    let transcript = send_upload(prepared, DEADLINES).await.map_err(stt_error)?;
    Ok(crate::CloudTranscript {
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

pub async fn transcribe(path: &Path, config: MuseConfig<'_>) -> Result<MuseTranscript, MuseError> {
    transcribe_with_deadlines(path, config, DEADLINES).await
}

/// A container holding only the audio: a file's own metadata stays on this device.
fn minimal_wav(pcm: &[u8]) -> Result<Vec<u8>, MuseError> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: SAMPLE_RATE as u32,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut wav = std::io::Cursor::new(Vec::with_capacity(pcm.len() + 64));
    let mut writer = hound::WavWriter::new(&mut wav, spec).map_err(|_| MuseError::InvalidWav)?;
    for sample in pcm.chunks_exact(2) {
        writer
            .write_sample(i16::from_le_bytes([sample[0], sample[1]]))
            .map_err(|_| MuseError::InvalidWav)?;
    }
    writer.finalize().map_err(|_| MuseError::InvalidWav)?;
    Ok(wav.into_inner())
}

/// Streams `audio` and reports each chunk pulled by reqwest; `true` marks the
/// last chunk. The total request deadline still bounds stalls after the final
/// chunk enters local socket buffers.
fn tracked_body(audio: Vec<u8>) -> (reqwest::Body, watch::Receiver<bool>) {
    let (progress, uploaded) = watch::channel(false);
    let audio = bytes::Bytes::from(audio);
    let chunks = (0..audio.len())
        .step_by(UPLOAD_CHUNK_BYTES)
        .map(move |start| {
            let end = (start + UPLOAD_CHUNK_BYTES).min(audio.len());
            progress.send_replace(end == audio.len());
            Ok::<_, std::io::Error>(audio.slice(start..end))
        });
    (
        reqwest::Body::wrap_stream(futures_util::stream::iter(chunks)),
        uploaded,
    )
}

/// Resolves only if the upload stops making progress before its last chunk.
async fn upload_stalled(mut uploaded: watch::Receiver<bool>, limit: Duration) {
    while !*uploaded.borrow_and_update() {
        match timeout(limit, uploaded.changed()).await {
            Ok(Ok(())) => {}
            // The request dropped its body; its own result says why.
            Ok(Err(_)) => break,
            Err(_) => return,
        }
    }
    std::future::pending::<()>().await
}

struct PreparedUpload {
    endpoint: Url,
    authorization: HeaderValue,
    settings: Vec<u8>,
    upload: Vec<u8>,
    audio_duration_ms: u64,
}

fn prepare_upload(path: &Path, config: &MuseConfig<'_>) -> Result<PreparedUpload, MuseError> {
    let wav = read_bounded(
        path,
        MAX_WAV_BYTES,
        MuseError::InvalidWav,
        MuseError::OversizedAudio,
    )?;
    let pcm = wav_pcm(&wav)?;
    let audio_duration_ms = pcm.len() as u64 * 1000 / (SAMPLE_RATE as u64 * 2);
    let upload = minimal_wav(pcm)?;
    drop(wav);
    let endpoint = transcribe_endpoint(config.endpoint, config.api_key)?;
    let settings = serde_json::to_vec(&TranscribeRequest {
        model: MODEL,
        audio_encoding: "WAV",
        mode: "ENDPOINTING",
        language_bias: language_name(config.language)?.map(|name| [name]),
        keywords: configured_keywords(config)?,
    })
    .map_err(|_| MuseError::Protocol)?;
    let token = format!("Bearer {}", config.api_key);
    let mut authorization = HeaderValue::from_str(&token).map_err(|_| MuseError::Auth)?;
    authorization.set_sensitive(true);
    Ok(PreparedUpload {
        endpoint,
        authorization,
        settings,
        upload,
        audio_duration_ms,
    })
}

async fn send_upload(
    prepared: PreparedUpload,
    deadlines: Deadlines,
) -> Result<MuseTranscript, MuseError> {
    let request_part = Part::bytes(prepared.settings)
        .mime_str("application/json")
        .map_err(|_| MuseError::BadRequest)?;
    let upload_len = prepared.upload.len() as u64;
    let (audio_body, uploaded) = tracked_body(prepared.upload);
    let audio_part = Part::stream_with_length(audio_body, upload_len)
        .file_name("audio.wav")
        .mime_str("audio/wav")
        .map_err(|_| MuseError::BadRequest)?;
    let form = Form::new()
        .part("request", request_part)
        .part("audio", audio_part);

    let request = common::http_client()
        .post(prepared.endpoint)
        .header(AUTHORIZATION, prepared.authorization)
        .header(ACCEPT, "application/json")
        .multipart(form)
        .timeout((deadlines.total)(prepared.audio_duration_ms))
        .send();
    let mut response = tokio::select! {
        response = request => response.map_err(|error| transport_error(&error))?,
        () = upload_stalled(uploaded, deadlines.stall) => return Err(MuseError::Timeout),
    };
    if !response.status().is_success() {
        let status = response.status();
        let err = status_error(status);
        // Drop the response without buffering an unbounded or stalled error body.
        drop(response);
        log::warn!(
            "provider=Muse status={} code={}",
            status.as_u16(),
            err.code()
        );
        return Err(err);
    }

    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| transport_error(&error))?
    {
        if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Err(MuseError::Protocol);
        }
        body.extend_from_slice(&chunk);
    }
    let body: TranscribeResponse =
        serde_json::from_slice(&body).map_err(|_| MuseError::Protocol)?;
    if body.transcript.len() > MAX_TRANSCRIPT_BYTES {
        return Err(MuseError::Protocol);
    }
    Ok(MuseTranscript {
        text: body.transcript.trim().to_owned(),
        audio_duration_ms: prepared.audio_duration_ms,
        formatted: false,
        needs_polish: true,
    })
}

pub(super) async fn transcribe_with_deadlines(
    path: &Path,
    config: MuseConfig<'_>,
    deadlines: Deadlines,
) -> Result<MuseTranscript, MuseError> {
    let prepared = prepare_upload(path, &config)?;
    send_upload(prepared, deadlines).await
}
