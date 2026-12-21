//! AssemblyAI v2 upload/create/poll transcription and key validation.

use std::collections::HashSet;
use std::path::Path;
use std::time::{Duration, Instant};

use reqwest::header::{HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use reqwest::{StatusCode, Url};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;

use crate::cloud_stt::common;
use crate::cloud_stt::CloudTranscript;
use crate::transcription::TranscriptionWord;

use super::{DEFAULT_BASE_URL, DEFAULT_MODEL, UNIVERSAL_2_MODEL};

const LABEL: &str = "AssemblyAI";
// AssemblyAI documents a 2.2 GB upload cap. Keep the read bounded even though
// ordinary dictation WAVs are orders of magnitude smaller.
const MAX_AUDIO_BYTES: usize = 2_200_000_000;
const POLL_TIMEOUT: Duration = Duration::from_secs(120);
const DELETE_TIMEOUT: Duration = Duration::from_secs(3);
const KEYTERM_LIMIT: usize = 100;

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

pub(crate) async fn validate_key(api_key: &str) -> Result<(), String> {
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

pub(crate) async fn transcribe_typed(
    api_key: &str,
    model: &str,
    audio_path: &Path,
    language: Option<&str>,
    vocabulary: Option<&crate::writing::WritingSettings>,
) -> Result<CloudTranscript, common::SttError> {
    transcribe_impl(
        DEFAULT_BASE_URL,
        api_key,
        model,
        audio_path,
        language,
        vocabulary,
        false,
    )
    .await
}

pub(crate) async fn transcribe_diarized_typed(
    api_key: &str,
    model: &str,
    audio_path: &Path,
    language: Option<&str>,
    vocabulary: Option<&crate::writing::WritingSettings>,
) -> Result<CloudTranscript, common::SttError> {
    transcribe_impl(
        DEFAULT_BASE_URL,
        api_key,
        model,
        audio_path,
        language,
        vocabulary,
        true,
    )
    .await
}

async fn transcribe_impl(
    base_url: &str,
    api_key: &str,
    model: &str,
    audio_path: &Path,
    language: Option<&str>,
    vocabulary: Option<&crate::writing::WritingSettings>,
    diarize: bool,
) -> Result<CloudTranscript, common::SttError> {
    let keyterms = vocabulary
        .map(|settings| {
            sanitize_keyterms(crate::writing::effective_vocabulary_terms(
                settings, language,
            ))
        })
        .unwrap_or_default();
    transcribe_at(
        base_url, api_key, model, audio_path, language, &keyterms, diarize,
    )
    .await
}

pub(super) fn sanitize_keyterms(terms: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    terms
        .iter()
        .map(|term| term.trim())
        .filter(|term| !term.is_empty())
        .filter(|term| seen.insert(term.to_lowercase()))
        .take(KEYTERM_LIMIT)
        .map(str::to_owned)
        .collect()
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
    };
    let id = create_transcript(&client, base_url, api_key, &payload).await?;
    let result = poll_transcript(&client, base_url, api_key, &id).await;
    delete_transcript(&client, base_url, api_key, &id).await;
    result
}
