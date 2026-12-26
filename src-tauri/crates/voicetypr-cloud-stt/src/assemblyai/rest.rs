//! AssemblyAI v2 upload/create/poll transcription and key validation.

use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use reqwest::header::{HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use reqwest::{StatusCode, Url};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;

use crate::common;
use crate::CloudTranscript;
use crate::TranscriptionWord;

use super::{DEFAULT_BASE_URL, DEFAULT_MODEL, UNIVERSAL_2_MODEL};

const LABEL: &str = "AssemblyAI";
// AssemblyAI documents a 2.2 GB upload cap. Keep the read bounded even though
// ordinary dictation WAVs are orders of magnitude smaller.
const MAX_AUDIO_BYTES: usize = 2_200_000_000;
pub const POLL_TIMEOUT: Duration = common::REQUEST_TIMEOUT;
const DELETE_TIMEOUT: Duration = Duration::from_secs(3);
/// Slightly longer than one delete, so a delete that uses its whole bound still ends first.
const DELETE_DRAIN_TIMEOUT: Duration = Duration::from_millis(3_500);

fn authorization(key: &str) -> Result<HeaderValue, common::SttError> {
    let mut value = HeaderValue::from_str(key).map_err(|_| common::SttError::Auth)?;
    value.set_sensitive(true);
    Ok(value)
}

fn validate_base_url(base_url: &str) -> Result<(), common::SttError> {
    let url = Url::parse(base_url).map_err(|_| common::SttError::BadResponse)?;
    let host = url.host_str().ok_or(common::SttError::BadResponse)?;
    if url.scheme() != "https" && !(url.scheme() == "http" && super::is_loopback_host(host)) {
        return Err(common::SttError::BadResponse);
    }
    Ok(())
}

fn endpoint(base_url: &str, path: &str) -> String {
    format!("{}/{}", base_url.trim_end_matches('/'), path)
}

async fn validation_failure(resp: reqwest::Response) -> common::SttError {
    let status = resp.status();
    if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
        log::warn!(
            "provider=AssemblyAI status={} code=unauthorized",
            status.as_u16()
        );
        common::SttError::Auth
    } else {
        common::log_http_body(resp, LABEL).await
    }
}

pub async fn validate_key(api_key: &str) -> Result<(), String> {
    validate_key_at(DEFAULT_BASE_URL, api_key)
        .await
        .map_err(|e| e.message(LABEL))
}

pub(super) async fn validate_key_at(base_url: &str, api_key: &str) -> Result<(), common::SttError> {
    validate_base_url(base_url)?;
    let client = common::validation_client();
    common::with_retry(|| {
        let client = client.clone();
        async move {
            let resp = client
                .get(endpoint(base_url, "v2/transcript"))
                .query(&[("limit", "1")])
                .header(AUTHORIZATION, authorization(api_key)?)
                .send()
                .await
                .map_err(|e| common::classify_reqwest_err(&e))?;
            if resp.status().is_success() {
                Ok(())
            } else {
                Err(validation_failure(resp).await)
            }
        }
    })
    .await
}

pub async fn transcribe_typed(
    api_key: &str,
    model: &str,
    audio_path: &Path,
    language: Option<&str>,
    keyterms: &[String],
) -> Result<CloudTranscript, common::SttError> {
    transcribe_at(
        DEFAULT_BASE_URL,
        api_key,
        model,
        audio_path,
        language,
        keyterms,
        false,
    )
    .await
}

pub async fn transcribe_diarized_typed(
    api_key: &str,
    model: &str,
    audio_path: &Path,
    language: Option<&str>,
    keyterms: &[String],
) -> Result<CloudTranscript, common::SttError> {
    transcribe_at(
        DEFAULT_BASE_URL,
        api_key,
        model,
        audio_path,
        language,
        keyterms,
        true,
    )
    .await
}

fn speech_models(model: &str) -> Vec<&'static str> {
    if model == DEFAULT_MODEL {
        vec![DEFAULT_MODEL, UNIVERSAL_2_MODEL]
    } else {
        vec![UNIVERSAL_2_MODEL]
    }
}

async fn read_audio(path: &Path) -> Result<bytes::Bytes, common::SttError> {
    let metadata = tokio::fs::metadata(path)
        .await
        .map_err(|_| common::SttError::BadResponse)?;
    if !metadata.is_file() || metadata.len() == 0 {
        return Err(common::SttError::BadResponse);
    }
    if metadata.len() > MAX_AUDIO_BYTES as u64 {
        return Err(common::SttError::AudioTooLarge);
    }
    let file = tokio::fs::File::open(path)
        .await
        .map_err(|_| common::SttError::BadResponse)?;
    let mut bytes = Vec::with_capacity((metadata.len() as usize).min(64 * 1024 * 1024));
    file.take(MAX_AUDIO_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| common::SttError::BadResponse)?;
    if bytes.len() > MAX_AUDIO_BYTES {
        return Err(common::SttError::AudioTooLarge);
    }
    if bytes.is_empty() {
        return Err(common::SttError::BadResponse);
    }
    Ok(bytes::Bytes::from(bytes))
}

#[derive(Serialize)]
struct CreateTranscriptRequest<'a> {
    audio_url: &'a str,
    speech_models: Vec<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    language_code: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    language_detection: Option<bool>,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    keyterms_prompt: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    speaker_labels: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    disfluencies: Option<bool>,
}

#[derive(Deserialize)]
struct UploadResponse {
    upload_url: String,
}

#[derive(Deserialize)]
struct TranscriptResponse {
    id: Option<String>,
    status: Option<String>,
    text: Option<String>,
    words: Option<Vec<AssemblyWord>>,
}

#[derive(Deserialize)]
struct AssemblyWord {
    text: String,
    start: Option<u64>,
    end: Option<u64>,
    speaker: Option<String>,
    confidence: Option<f32>,
}

fn word(word: AssemblyWord) -> TranscriptionWord {
    TranscriptionWord {
        text: word.text,
        start_ms: word.start,
        end_ms: word.end,
        speaker_id: word.speaker.map(|speaker| format!("Speaker {speaker}")),
        confidence: word.confidence,
    }
}

fn parse_completed(response: TranscriptResponse) -> Result<CloudTranscript, common::SttError> {
    let text = response
        .text
        .filter(|text| !text.is_empty())
        .ok_or(common::SttError::BadResponse)?;
    let words = response
        .words
        .unwrap_or_default()
        .into_iter()
        .map(word)
        .collect();
    Ok(CloudTranscript {
        text,
        words,
        whisper_style_hint_sent: false,
    })
}

async fn upload_audio(
    client: &reqwest::Client,
    base_url: &str,
    key: &str,
    audio: bytes::Bytes,
) -> Result<String, common::SttError> {
    let response = common::with_retry(|| {
        let client = client.clone();
        let audio = audio.clone();
        async move {
            common::check_submission()?;
            let resp = client
                .post(endpoint(base_url, "v2/upload"))
                .header(AUTHORIZATION, authorization(key)?)
                .header(CONTENT_TYPE, "application/octet-stream")
                .body(audio)
                .send()
                .await
                .map_err(|e| common::classify_reqwest_err(&e))?;
            if resp.status().is_success() {
                Ok(resp)
            } else {
                Err(common::log_http_body(resp, LABEL).await)
            }
        }
    })
    .await?;
    let parsed: UploadResponse = response
        .json()
        .await
        .map_err(|_| common::SttError::BadResponse)?;
    if parsed.upload_url.is_empty() {
        return Err(common::SttError::BadResponse);
    }
    Ok(parsed.upload_url)
}

pub(super) fn is_valid_transcript_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

async fn create_transcript(
    client: &reqwest::Client,
    base_url: &str,
    key: &str,
    payload: &CreateTranscriptRequest<'_>,
) -> Result<String, common::SttError> {
    common::check_submission()?;
    let resp = client
        .post(endpoint(base_url, "v2/transcript"))
        .header(AUTHORIZATION, authorization(key)?)
        .json(payload)
        .send()
        .await
        .map_err(|e| common::classify_reqwest_err(&e))?;
    if !resp.status().is_success() {
        return Err(common::log_http_body(resp, LABEL).await);
    }
    let parsed: TranscriptResponse = resp
        .json()
        .await
        .map_err(|_| common::SttError::BadResponse)?;
    parsed
        .id
        .filter(|id| is_valid_transcript_id(id))
        .ok_or(common::SttError::BadResponse)
}

async fn delete_transcript(client: &reqwest::Client, base_url: &str, key: &str, id: &str) {
    if !is_valid_transcript_id(id) {
        return;
    }
    let Ok(auth) = authorization(key) else {
        return;
    };
    let request = client
        .delete(endpoint(base_url, &format!("v2/transcript/{id}")))
        .header(AUTHORIZATION, auth)
        .send();
    let _ = tokio::time::timeout(DELETE_TIMEOUT, request).await;
}

struct PendingDelete {
    base_url: String,
    task: tokio::task::JoinHandle<()>,
}

static PENDING_DELETES: Mutex<Vec<PendingDelete>> = Mutex::new(Vec::new());

fn track_delete(base_url: String, task: tokio::task::JoinHandle<()>) {
    let mut pending = PENDING_DELETES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    pending.retain(|entry| !entry.task.is_finished());
    pending.push(PendingDelete { base_url, task });
}

fn take_pending_deletes(base_url: Option<&str>) -> Vec<PendingDelete> {
    let mut pending = PENDING_DELETES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut selected = Vec::new();
    let mut remaining = Vec::new();
    for entry in pending.drain(..) {
        if base_url.is_some_and(|base_url| entry.base_url != base_url) {
            remaining.push(entry);
        } else {
            selected.push(entry);
        }
    }
    *pending = remaining;
    selected
}

async fn drain_matching_deletes(base_url: Option<&str>, limit: Duration) -> bool {
    let entries = take_pending_deletes(base_url);
    if entries.is_empty() {
        return true;
    }
    let deadline = tokio::time::Instant::now() + limit;
    let mut unfinished = Vec::new();
    let mut iter = entries.into_iter();
    for mut entry in iter.by_ref() {
        if tokio::time::timeout_at(deadline, &mut entry.task)
            .await
            .is_err()
        {
            unfinished.push(entry);
            break;
        }
    }
    unfinished.extend(iter);
    if unfinished.is_empty() {
        return true;
    }
    let mut pending = PENDING_DELETES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    pending.retain(|entry| !entry.task.is_finished());
    pending.extend(unfinished.into_iter().filter(|e| !e.task.is_finished()));
    false
}

/// Wait up to `limit` for in-flight AssemblyAI transcript deletes to finish.
pub async fn drain_pending_deletes_within(limit: Duration) {
    let _ = drain_matching_deletes(None, limit).await;
}

/// A one-shot CLI or MCP process must not exit before its deletes have been sent.
pub async fn drain_pending_deletes() {
    drain_pending_deletes_within(DELETE_DRAIN_TIMEOUT).await;
}

#[cfg(test)]
pub(super) async fn drain_pending_deletes_for(base_url: &str) -> bool {
    drain_matching_deletes(Some(base_url), DELETE_DRAIN_TIMEOUT).await
}

/// Deletes the provider's copy when transcription ends for any reason, without making
/// the caller wait for that round trip.
struct DeleteTranscriptOnDrop {
    runtime: Option<tokio::runtime::Handle>,
    client: reqwest::Client,
    base_url: String,
    key: String,
    id: String,
}

impl Drop for DeleteTranscriptOnDrop {
    fn drop(&mut self) {
        let Some(runtime) = self
            .runtime
            .take()
            .or_else(|| tokio::runtime::Handle::try_current().ok())
        else {
            return;
        };
        let client = self.client.clone();
        let base_url = std::mem::take(&mut self.base_url);
        let key = std::mem::take(&mut self.key);
        let id = std::mem::take(&mut self.id);
        let registry_base_url = base_url.clone();
        let task = runtime.spawn(async move {
            delete_transcript(&client, &base_url, &key, &id).await;
        });
        track_delete(registry_base_url, task);
    }
}

async fn poll_transcript(
    client: &reqwest::Client,
    base_url: &str,
    key: &str,
    id: &str,
) -> Result<CloudTranscript, common::SttError> {
    let started = Instant::now();
    let mut delay = Duration::from_millis(250);
    loop {
        common::check_submission()?;
        let remaining = POLL_TIMEOUT
            .checked_sub(started.elapsed())
            .ok_or(common::SttError::Timeout)?;
        let request = client
            .get(endpoint(base_url, &format!("v2/transcript/{id}")))
            .header(AUTHORIZATION, authorization(key)?)
            .send();
        let resp = match tokio::time::timeout(remaining, request).await {
            Ok(result) => result.map_err(|e| common::classify_reqwest_err(&e))?,
            Err(_) => return Err(common::SttError::Timeout),
        };
        if !resp.status().is_success() {
            return Err(common::log_http_body(resp, LABEL).await);
        }
        let parsed: TranscriptResponse = resp
            .json()
            .await
            .map_err(|_| common::SttError::BadResponse)?;
        match parsed.status.as_deref() {
            Some("completed") => return parse_completed(parsed),
            Some("error") => {
                log::warn!("provider=AssemblyAI status=200 code=unavailable");
                return Err(common::SttError::Server);
            }
            Some("queued" | "processing") => {}
            _ => return Err(common::SttError::BadResponse),
        }
        let sleep_for = POLL_TIMEOUT
            .checked_sub(started.elapsed())
            .ok_or(common::SttError::Timeout)?
            .min(delay);
        tokio::time::sleep(sleep_for).await;
        delay = (delay * 2).min(Duration::from_secs(1));
    }
}

pub(super) async fn transcribe_at(
    base_url: &str,
    api_key: &str,
    model: &str,
    audio_path: &Path,
    language: Option<&str>,
    keyterms: &[String],
    diarize: bool,
) -> Result<CloudTranscript, common::SttError> {
    validate_base_url(base_url)?;
    common::check_submission()?;
    let language = language
        .map(str::trim)
        .filter(|language| !language.is_empty());
    let audio = read_audio(audio_path).await?;
    let client = common::http_client();
    let upload_url = upload_audio(&client, base_url, api_key, audio).await?;
    let payload = CreateTranscriptRequest {
        audio_url: &upload_url,
        speech_models: speech_models(model),
        language_code: language,
        language_detection: language.is_none().then_some(true),
        keyterms_prompt: keyterms,
        speaker_labels: diarize.then_some(true),
        // Keep server-side filler words verbatim, matching Deepgram's
        // `filler_words=true` and realtime streaming. Voicetypr's writing
        // pipeline owns filler removal instead of the engine silently doing it.
        disfluencies: Some(true),
    };
    let id = create_transcript(&client, base_url, api_key, &payload).await?;
    let _delete = DeleteTranscriptOnDrop {
        runtime: tokio::runtime::Handle::try_current().ok(),
        client: client.clone(),
        base_url: base_url.to_string(),
        key: api_key.to_string(),
        id: id.clone(),
    };
    poll_transcript(&client, base_url, api_key, &id).await
}
