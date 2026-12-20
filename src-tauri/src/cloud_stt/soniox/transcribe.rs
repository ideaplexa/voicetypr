use super::base_url;
use super::cleanup::{
    auto_cleanup_progress_baselines, cleanup_coordinator, notify_storage_limit, spawn_auto_cleanup,
    wait_for_cleanup_progress,
};
use super::ownership::{
    attach_transcription, is_ambiguous_upload, is_owned, ownership_scope,
    preserve_ambiguous_upload, remember_owned, ActiveJobGuard, AMBIGUOUS_UPLOADS,
};
use crate::cloud_stt::common;
use std::path::Path;
use tauri::AppHandle;

pub(super) fn build_create_payload(
    model: &str,
    file_id: &str,
    language: Option<&str>,
    context: Option<crate::writing::SonioxContext>,
    diarize: bool,
) -> serde_json::Value {
    let mut payload = serde_json::json!({
        "model": model,
        "file_id": file_id,
    });

    if let Some(lang) = language.map(str::trim).filter(|lang| !lang.is_empty()) {
        payload["language_hints"] = serde_json::json!([lang]);
    }

    if let Some(context) = context {
        if let Ok(context_value) = serde_json::to_value(context) {
            if context_value
                .as_object()
                .is_some_and(|object| !object.is_empty())
            {
                payload["context"] = context_value;
            }
        }
    }

    if diarize {
        payload["enable_speaker_diarization"] = serde_json::json!(true);
    }

    payload
}

pub(in crate::cloud_stt) async fn transcribe_typed(
    app: &AppHandle,
    key: &str,
    model: &str,
    wav_path: &Path,
    language: Option<&str>,
    vocabulary: &crate::writing::WritingSettings,
) -> Result<String, common::SttError> {
    use tokio::fs;
    let generation = crate::commands::audio::current_recording_generation();

    let wav_bytes = fs::read(wav_path)
        .await
        .map_err(|_| common::SttError::BadResponse)?;
    let client = common::http_client();
    let soniox_context = crate::writing::compile_soniox_context(vocabulary, language);

    let result = transcribe_typed_with_autoheal(
        &client,
        key,
        model,
        wav_path,
        wav_bytes,
        language,
        soniox_context,
    )
    .await;
    if matches!(result, Err(common::SttError::LimitExceeded { .. })) {
        notify_storage_limit(app, generation).await;
    }
    result
}

/// Upload → transcribe → delete-records with the plan-060 storage-limit
/// self-heal: on `LimitExceeded`, a background cleanup drains stored
/// records (each deleted file immediately frees upload capacity); once the
/// first FILE is gone the WHOLE flow restarts from upload — the
/// just-uploaded file may itself have been deleted by the cleanup, so the
/// create step must not be reused. The retry's fresh upload is registered
/// as active, so the still-running drain cannot delete it out from under
/// its transcription. One retry; a second limit wall is terminal.
pub(super) async fn transcribe_typed_with_autoheal(
    client: &reqwest::Client,
    key: &str,
    model: &str,
    wav_path: &Path,
    wav_bytes: Vec<u8>,
    language: Option<&str>,
    soniox_context: Option<crate::writing::SonioxContext>,
) -> Result<String, common::SttError> {
    const LIMIT_ATTEMPTS: usize = 2;
    for attempt in 1..=LIMIT_ATTEMPTS {
        match attempt_typed_once(
            client,
            key,
            model,
            wav_path,
            &wav_bytes,
            language,
            soniox_context.clone(),
        )
        .await
        {
            Ok(text) => return Ok(text),
            Err(common::SttError::LimitExceeded { file_storage }) if attempt < LIMIT_ATTEMPTS => {
                // Baselines BEFORE spawn: the drain's first deletion must
                // never be missed by the wait.
                let (files_baseline, records_baseline) = auto_cleanup_progress_baselines(key);
                spawn_auto_cleanup(client.clone(), key.to_string());
                wait_for_cleanup_progress(
                    key,
                    file_storage,
                    files_baseline,
                    records_baseline,
                    std::time::Duration::from_secs(8),
                )
                .await;
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!("attempt loop always returns within LIMIT_ATTEMPTS")
}

/// One full attempt: upload + create/poll/extract + record cleanup. The
/// uploaded file is registered as an active upload until cleanup finishes.
pub(super) async fn attempt_typed_once(
    client: &reqwest::Client,
    key: &str,
    model: &str,
    wav_path: &Path,
    wav_bytes: &[u8],
    language: Option<&str>,
    soniox_context: Option<crate::writing::SonioxContext>,
) -> Result<String, common::SttError> {
    use reqwest::multipart::{Form, Part};

    // 1) Upload file -> file_id
    let filename = wav_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("audio.wav")
        .to_string();
    let upload_url = format!("{}/files", base_url());
    // The gate's read guard spans exactly the window in which the upload
    // becomes server-side list-visible (during the POST) but its id is not
    // yet registered — a drain listing cannot interleave here. Released
    // right after registration; never held across poll/extract.
    let coordinator = cleanup_coordinator(key);
    let _upload_gate = coordinator.listing_gate.read().await;
    let upload_resp = common::with_retry(|| {
        let client = client.clone();
        let filename = filename.clone();
        let upload_url = upload_url.clone();
        let wav_bytes = wav_bytes.to_vec();
        async move {
            let file_part = Part::bytes(wav_bytes)
                .file_name(filename)
                .mime_str("audio/wav")
                .map_err(|_| common::SttError::BadResponse)?;
            let form = Form::new().part("file", file_part);

            common::check_submission()?;
            let resp = client
                .post(&upload_url)
                .bearer_auth(key)
                .multipart(form)
                .send()
                .await
                .map_err(|e| common::classify_reqwest_err(&e))?;
            if resp.status().is_success() {
                Ok(resp)
            } else {
                Err(common::log_soniox_http_body(resp, "Soniox upload").await)
            }
        }
    })
    .await?;
    let upload_json: serde_json::Value = upload_resp
        .json()
        .await
        .map_err(|_| common::SttError::BadResponse)?;
    let file_id = upload_json
        .get("id")
        .and_then(|v| v.as_str())
        .ok_or(common::SttError::BadResponse)?
        .to_string();
    // Own the upload for the rest of this attempt: drains must never see
    // it as unreferenced backlog. Dropped on return or cancellation, so
    // protection cannot leak; proven session-owned leftovers remain drainable.
    //
    // Soniox stores every uploaded file + transcription record against the
    // org's caps (1k files / 2k transcriptions). Delete-after-extract on
    // ALL exits — success included (plan 060) — when this guard drops, so a
    // flow dropped mid-request by the outer deadline or a cancel cleans up
    // too. The transcription delete does NOT cascade to the file
    // server-side, so the file is deleted explicitly.
    let _active_file = ActiveJobGuard::register_flow(&file_id, key, client);
    drop(_upload_gate);

    let (_, result) =
        run_typed_transcription(client, key, model, &file_id, language, soniox_context).await;
    result
}

/// Marks every job this process creates, so a job a create whose answer never
/// came started can be told from one any other client started on the file.
pub(super) static CREATE_REFERENCE: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| format!("voicetypr-{}", uuid::Uuid::new_v4()));

/// Creating a job is non-idempotent: transport failures and 5xx may hide an
/// accepted job. Protect the upload before sending and never retry ambiguous
/// outcomes. Only a definitive throttle rejection gets one bounded retry.
pub(super) async fn create_transcription(
    client: &reqwest::Client,
    key: &str,
    file_id: &str,
    payload: &serde_json::Value,
) -> Result<String, common::SttError> {
    // Listing must not interleave with create/ownership registration.
    let coordinator = cleanup_coordinator(key);
    let _create_gate = coordinator.listing_gate.read().await;
    let owned_upload = is_owned(key, "files", file_id);
    // Do not create additional jobs against an already uncertain upload.
    if is_ambiguous_upload(key, file_id) {
        return Err(common::SttError::BadResponse);
    }
    let mut payload = payload.clone();
    payload["client_reference_id"] = serde_json::json!(*CREATE_REFERENCE);
    for attempt in 0..2 {
        common::check_submission()?;
        preserve_ambiguous_upload(key, file_id);
        let response = client
            .post(format!("{}/transcriptions", base_url()))
            .bearer_auth(key)
            .json(&payload)
            .send()
            .await
            .map_err(|err| common::classify_reqwest_err(&err))?;
        let status = response.status();
        if !status.is_success() {
            // These statuses explicitly reject the request. A timeout,
            // connection loss, 5xx, or other status cannot prove rejection.
            let rejected = matches!(status.as_u16(), 400 | 401 | 402 | 403 | 404 | 422 | 429);
            if rejected {
                restore_unambiguous_upload(key, file_id, owned_upload);
            }
            let err = common::log_soniox_http_body(response, "Soniox create transcription").await;
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS
                && matches!(err, common::SttError::RateLimited)
                && attempt == 0
            {
                tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                continue;
            }
            return Err(err);
        }
        let json: serde_json::Value = response
            .json()
            .await
            .map_err(|_| common::SttError::BadResponse)?;
        let id = json
            .get("id")
            .and_then(|value| value.as_str())
            .filter(|id| !id.is_empty())
            .ok_or(common::SttError::BadResponse)?;
        restore_unambiguous_upload(key, file_id, owned_upload);
        attach_transcription(file_id, id, key);
        return Ok(id.to_string());
    }
    unreachable!("create returns after at most two definitive throttle rejections")
}

pub(super) fn restore_unambiguous_upload(key: &str, file_id: &str, owned_upload: bool) {
    AMBIGUOUS_UPLOADS
        .lock()
        .expect("ambiguous uploads poisoned")
        .remove(&(ownership_scope(key), file_id.to_string()));
    if owned_upload {
        remember_owned(key, "files", file_id);
    }
}

/// Steps 2-4 of the typed flow: create transcription, poll to terminal
/// status, extract text. App-free so tests can drive it against wiremock.
/// Returns the transcription id (once created) alongside the outcome so the
/// caller can always clean up the stored records.
pub(super) async fn run_typed_transcription(
    client: &reqwest::Client,
    key: &str,
    model: &str,
    file_id: &str,
    language: Option<&str>,
    soniox_context: Option<crate::writing::SonioxContext>,
) -> (Option<String>, Result<String, common::SttError>) {
    // 2) Create transcription -> transcription_id
    let payload = build_create_payload(model, file_id, language, soniox_context, false);

    let transcription_id = match create_transcription(client, key, file_id, &payload).await {
        Ok(id) => id,
        Err(err) => return (None, Err(err)),
    };

    let result = async {
        // 3) Poll status
        let status_url = format!("{}/transcriptions/{}", base_url(), transcription_id);
        let started = std::time::Instant::now();
        let timeout = std::time::Duration::from_secs(180);
        loop {
            let resp = common::with_retry(|| {
                let client = client.clone();
                let status_url = status_url.clone();
                async move {
                    let resp = client
                        .get(&status_url)
                        .bearer_auth(key)
                        .send()
                        .await
                        .map_err(|e| common::classify_reqwest_err(&e))?;
                    if resp.status().is_success() {
                        Ok(resp)
                    } else {
                        Err(common::log_soniox_http_body(resp, "Soniox status").await)
                    }
                }
            })
            .await?;
            let json: serde_json::Value = resp
                .json()
                .await
                .map_err(|_| common::SttError::BadResponse)?;
            let status = json.get("status").and_then(|v| v.as_str()).unwrap_or("");
            match status {
                "completed" => break,
                "error" => {
                    log::warn!("Soniox transcription job failed");
                    return Err(common::SttError::Server);
                }
                _ => {
                    if started.elapsed() > timeout {
                        return Err(common::SttError::Timeout);
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
                }
            }
        }

        // 4) Fetch transcript
        let transcript_url = format!(
            "{}/transcriptions/{}/transcript",
            base_url(),
            transcription_id
        );
        let resp = common::with_retry(|| {
            let client = client.clone();
            let transcript_url = transcript_url.clone();
            async move {
                let resp = client
                    .get(&transcript_url)
                    .bearer_auth(key)
                    .send()
                    .await
                    .map_err(|e| common::classify_reqwest_err(&e))?;
                if resp.status().is_success() {
                    Ok(resp)
                } else {
                    Err(common::log_soniox_http_body(resp, "Soniox transcript").await)
                }
            }
        })
        .await?;
        let json: serde_json::Value = resp
            .json()
            .await
            .map_err(|_| common::SttError::BadResponse)?;

        // Prefer direct text if present, else join tokens
        if let Some(text) = json.get("text").and_then(|v| v.as_str()) {
            return Ok(text.to_string());
        }
        if let Some(tokens) = json.get("tokens").and_then(|v| v.as_array()) {
            let out = crate::cloud_stt::soniox_tokens::text(tokens);
            if !out.is_empty() {
                return Ok(out);
            }
        }
        Err(common::SttError::BadResponse)
    }
    .await;

    (Some(transcription_id), result)
}

pub(in crate::cloud_stt) async fn transcribe_typed_diarized(
    app: &AppHandle,
    key: &str,
    model: &str,
    wav_path: &Path,
    language: Option<&str>,
) -> Result<crate::cloud_stt::CloudTranscript, common::SttError> {
    use tokio::fs;
    let generation = crate::commands::audio::current_recording_generation();

    let wav_bytes = fs::read(wav_path)
        .await
        .map_err(|_| common::SttError::BadResponse)?;
    let client = common::http_client();
    let soniox_context = crate::writing::compile_soniox_context(
        &crate::writing::vocabulary_scope::load(app, None).unwrap_or_default(),
        language,
    );

    let result = transcribe_diarized_with_autoheal(
        &client,
        key,
        model,
        wav_path,
        wav_bytes,
        language,
        soniox_context,
    )
    .await;
    if matches!(result, Err(common::SttError::LimitExceeded { .. })) {
        notify_storage_limit(app, generation).await;
    }
    result
}

/// Diarized twin of [`transcribe_typed_with_autoheal`] — same storage-limit
/// self-heal: background cleanup waits for the first FILE deletion, then
/// one full restart from upload with the fresh upload registered active.
pub(super) async fn transcribe_diarized_with_autoheal(
    client: &reqwest::Client,
    key: &str,
    model: &str,
    wav_path: &Path,
    wav_bytes: Vec<u8>,
    language: Option<&str>,
    soniox_context: Option<crate::writing::SonioxContext>,
) -> Result<crate::cloud_stt::CloudTranscript, common::SttError> {
    const LIMIT_ATTEMPTS: usize = 2;
    for attempt in 1..=LIMIT_ATTEMPTS {
        match attempt_diarized_once(
            client,
            key,
            model,
            wav_path,
            &wav_bytes,
            language,
            soniox_context.clone(),
        )
        .await
        {
            Ok(transcript) => return Ok(transcript),
            Err(common::SttError::LimitExceeded { file_storage }) if attempt < LIMIT_ATTEMPTS => {
                // Baselines BEFORE spawn (mirrors the typed flow).
                let (files_baseline, records_baseline) = auto_cleanup_progress_baselines(key);
                spawn_auto_cleanup(client.clone(), key.to_string());
                wait_for_cleanup_progress(
                    key,
                    file_storage,
                    files_baseline,
                    records_baseline,
                    std::time::Duration::from_secs(8),
                )
                .await;
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!("attempt loop always returns within LIMIT_ATTEMPTS")
}

/// One full diarized attempt: upload + create/poll/extract + record
/// cleanup. The uploaded file is registered as an active upload until
/// cleanup finishes.
pub(super) async fn attempt_diarized_once(
    client: &reqwest::Client,
    key: &str,
    model: &str,
    wav_path: &Path,
    wav_bytes: &[u8],
    language: Option<&str>,
    soniox_context: Option<crate::writing::SonioxContext>,
) -> Result<crate::cloud_stt::CloudTranscript, common::SttError> {
    use reqwest::multipart::{Form, Part};

    // 1) Upload file -> file_id
    let filename = wav_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("audio.wav")
        .to_string();
    let upload_url = format!("{}/files", base_url());
    // Gate window 1 (mirrors the typed flow): upload POST until the file id
    // is registered — a drain listing cannot interleave with the
    // list-visible-before-registered gap.
    let coordinator = cleanup_coordinator(key);
    let _upload_gate = coordinator.listing_gate.read().await;
    let upload_resp = common::with_retry(|| {
        let client = client.clone();
        let filename = filename.clone();
        let upload_url = upload_url.clone();
        let wav_bytes = wav_bytes.to_vec();
        async move {
            let file_part = Part::bytes(wav_bytes)
                .file_name(filename)
                .mime_str("audio/wav")
                .map_err(|_| common::SttError::BadResponse)?;
            let form = Form::new().part("file", file_part);
            common::check_submission()?;
            let resp = client
                .post(&upload_url)
                .bearer_auth(key)
                .multipart(form)
                .send()
                .await
                .map_err(|e| common::classify_reqwest_err(&e))?;
            if resp.status().is_success() {
                Ok(resp)
            } else {
                Err(common::log_soniox_http_body(resp, "Soniox upload (diarized)").await)
            }
        }
    })
    .await?;
    let upload_json: serde_json::Value = upload_resp
        .json()
        .await
        .map_err(|_| common::SttError::BadResponse)?;
    let file_id = upload_json
        .get("id")
        .and_then(|v| v.as_str())
        .ok_or(common::SttError::BadResponse)?
        .to_string();
    // Own the upload for the rest of this attempt (mirrors the typed flow):
    // drains must never see it as unreferenced backlog, and dropping the
    // guard on return/cancellation cannot leak the protection.
    let _active_file = ActiveJobGuard::register_flow(&file_id, key, client);
    drop(_upload_gate);

    let (_, result) =
        run_diarized_transcription(client, key, model, &file_id, language, soniox_context).await;
    result
}

/// Steps 2-4 of the diarized flow; mirrors [`run_typed_transcription`] but
/// requests speaker diarization and extracts per-word speaker data.
pub(super) async fn run_diarized_transcription(
    client: &reqwest::Client,
    key: &str,
    model: &str,
    file_id: &str,
    language: Option<&str>,
    soniox_context: Option<crate::writing::SonioxContext>,
) -> (
    Option<String>,
    Result<crate::cloud_stt::CloudTranscript, common::SttError>,
) {
    // 2) Create transcription with diarization -> transcription_id
    let payload = build_create_payload(model, file_id, language, soniox_context, true);

    let transcription_id = match create_transcription(client, key, file_id, &payload).await {
        Ok(id) => id,
        Err(err) => return (None, Err(err)),
    };

    let result = async {
        // 3) Poll status
        let status_url = format!("{}/transcriptions/{}", base_url(), transcription_id);
        let started = std::time::Instant::now();
        let timeout = std::time::Duration::from_secs(180);
        loop {
            let resp = common::with_retry(|| {
                let client = client.clone();
                let status_url = status_url.clone();
                async move {
                    let resp = client
                        .get(&status_url)
                        .bearer_auth(key)
                        .send()
                        .await
                        .map_err(|e| common::classify_reqwest_err(&e))?;
                    if resp.status().is_success() {
                        Ok(resp)
                    } else {
                        Err(common::log_soniox_http_body(resp, "Soniox status (diarized)").await)
                    }
                }
            })
            .await?;
            let json: serde_json::Value = resp
                .json()
                .await
                .map_err(|_| common::SttError::BadResponse)?;
            let status = json.get("status").and_then(|v| v.as_str()).unwrap_or("");
            match status {
                "completed" => break,
                "error" => {
                    log::warn!("Soniox diarized transcription job failed");
                    return Err(common::SttError::Server);
                }
                _ => {
                    if started.elapsed() > timeout {
                        return Err(common::SttError::Timeout);
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
                }
            }
        }

        // 4) Fetch transcript
        let transcript_url = format!(
            "{}/transcriptions/{}/transcript",
            base_url(),
            transcription_id
        );
        let resp = common::with_retry(|| {
            let client = client.clone();
            let transcript_url = transcript_url.clone();
            async move {
                let resp = client
                    .get(&transcript_url)
                    .bearer_auth(key)
                    .send()
                    .await
                    .map_err(|e| common::classify_reqwest_err(&e))?;
                if resp.status().is_success() {
                    Ok(resp)
                } else {
                    Err(common::log_soniox_http_body(resp, "Soniox transcript (diarized)").await)
                }
            }
        })
        .await?;
        let json: serde_json::Value = resp
            .json()
            .await
            .map_err(|_| common::SttError::BadResponse)?;

        // Extract text (prefer top-level `text`, else join tokens)
        let text = json
            .get("text")
            .and_then(|v| v.as_str())
            .map(String::from)
            .or_else(|| {
                json.get("tokens")
                    .and_then(|v| v.as_array())
                    .map(|tokens| crate::cloud_stt::soniox_tokens::text(tokens))
            })
            .filter(|s| !s.is_empty())
            .ok_or(common::SttError::BadResponse)?;

        // Parse per-word speaker data from tokens
        let words = json
            .get("tokens")
            .and_then(|v| v.as_array())
            .map(|tokens| {
                crate::cloud_stt::soniox_tokens::words(tokens.iter().filter_map(parse_soniox_token))
            })
            .unwrap_or_default();

        Ok(crate::cloud_stt::CloudTranscript {
            words,
            ..text.into()
        })
    }
    .await;

    (Some(transcription_id), result)
}

pub(super) fn parse_soniox_token(
    t: &serde_json::Value,
) -> Option<crate::transcription::TranscriptionWord> {
    let text = t.get("text").and_then(|v| v.as_str())?.to_string();
    let start_ms = t
        .get("start_ms")
        .and_then(|v| v.as_i64())
        .map(|ms| ms as u64);
    let end_ms = t.get("end_ms").and_then(|v| v.as_i64()).map(|ms| ms as u64);
    let speaker_id = t.get("speaker").and_then(|v| {
        v.as_i64()
            .map(|n| format!("Speaker {n}"))
            .or_else(|| v.as_str().map(|s| format!("Speaker {s}")))
    });
    Some(crate::transcription::TranscriptionWord {
        text,
        start_ms,
        end_ms,
        speaker_id,
        confidence: None,
    })
}
