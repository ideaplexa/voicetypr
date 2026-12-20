use super::cleanup::{
    bump_auto_cleanup_progress, bump_record_freed_progress, cleanup_coordinator,
    cleanup_management_error,
};
use super::ownership::{
    active_file_ids, attach_transcription, forget_deleted, is_ambiguous_upload, is_owned,
    remember_owned,
};
use super::transcribe::{restore_unambiguous_upload, CREATE_REFERENCE};
use super::{
    base_url, stored_key, CLEANUP_DEADLINE, CLEANUP_TIMEOUT_MESSAGE, MANAGEMENT_REQUEST_TIMEOUT,
};
use crate::cloud_stt::common;
use tauri::AppHandle;

/// Best-effort cleanup of the Soniox records owned by one dictation flow.
/// Soniox documents that deleting a transcription does NOT cascade to its
/// uploaded file — `DELETE /files/{id}` is a separate call. Therefore:
///
///   * transcription present → delete it; only once the delete lands (2xx)
///     or the record is already gone (404 — e.g. a backlog drain raced us
///     and owns the file too), check fresh references before deleting its file.
///     Unknown, shared, or incomplete references retain the file for later cleanup.
///   * 409 → the job is still processing (a poll timeout, or a flow the outer
///     deadline or a cancel dropped mid-job). The file is still referenced by
///     that live job — deleting it now would fail the job with
///     `file_not_found` — so the delete is asked again until the job
///     finishes or the cleanup deadline passes, when BOTH records linger for
///     a later drain. A processing 409 is never permission to delete the file.
///   * no transcription (creation never succeeded) → the file is a pure
///     orphan and is deleted directly.
///   * no transcription because the create's answer never came (an error or
///     a dropped flow) → the create may still have started a job. It is
///     looked up by this flow's file and this process's create mark
///     ([`CREATE_REFERENCE`]), which no other client's job carries; once found
///     it and the file are this flow's and are deleted. If none shows up, the
///     file is kept, as an uncertain upload always was.
///
/// A 404 on the file delete itself is success: the goal state is "file
/// gone", whoever deleted it. ANY failed transcription delete — 409, 5xx,
/// rate limit, timeout — retains the file: the record may still exist and
/// reference it, and deleting the file would fail the live job with
/// `file_not_found`. Failures are logged and never fatal; leftover records
/// are reaped by the backlog drains. A landed record delete frees record
/// capacity and counts toward the self-heal's record wake; a 404 frees
/// nothing and must not count.
pub(super) async fn cleanup_stored_records(
    client: &reqwest::Client,
    key: &str,
    transcription_id: Option<&str>,
    file_id: &str,
) {
    if cleanup_stored_records_with_deadline(
        client,
        key,
        transcription_id,
        file_id,
        CLEANUP_DEADLINE,
    )
    .await
    .is_err()
    {
        log::warn!("{CLEANUP_TIMEOUT_MESSAGE}");
    }
}

pub(super) async fn cleanup_stored_records_with_deadline(
    client: &reqwest::Client,
    key: &str,
    transcription_id: Option<&str>,
    file_id: &str,
    deadline: std::time::Duration,
) -> Result<(), tokio::time::error::Elapsed> {
    tokio::time::timeout(
        deadline,
        cleanup_stored_records_inner(client, key, transcription_id, file_id),
    )
    .await
}

pub(super) async fn cleanup_stored_records_inner(
    client: &reqwest::Client,
    key: &str,
    transcription_id: Option<&str>,
    file_id: &str,
) {
    let uncertain = transcription_id.is_none() && is_ambiguous_upload(key, file_id);
    let jobs = match transcription_id {
        Some(id) => vec![id.to_string()],
        None if uncertain => match jobs_started_from(client, key, file_id).await {
            Some(jobs) => jobs,
            None => {
                log::info!("Soniox cleanup: an uncertain upload is kept for later cleanup");
                return;
            }
        },
        None => Vec::new(),
    };
    if uncertain {
        // The create's job is found, so the upload is no longer uncertain:
        // both are this flow's, and a backlog drain may reap whatever this
        // cleanup can't finish.
        for job in &jobs {
            attach_transcription(file_id, job, key);
        }
        restore_unambiguous_upload(key, file_id, true);
    }
    for job in &jobs {
        if !delete_transcription_when_done(client, key, job).await {
            return;
        }
    }
    delete_file_best_effort(client, key, file_id).await;
}

/// Every file DELETE needs a fresh reference check immediately before it.
/// Earlier drain snapshots only select candidates. Hold this account's gate
/// through the check and DELETE so local creates cannot race between them.
/// The server has no atomic check-and-delete API; newly visible remote
/// references are protected, but remote creates cannot share this local gate.
/// `flow_owned` lets terminal cleanup proceed under its own active guard.
pub(super) async fn delete_file_if_unreferenced(
    client: &reqwest::Client,
    key: &str,
    file_id: &str,
    flow_owned: bool,
) -> Result<Option<DeleteOutcome>, String> {
    let coordinator = cleanup_coordinator(key);
    let _gate = coordinator.listing_gate.write().await;
    if is_ambiguous_upload(key, file_id)
        || (!flow_owned
            && (!is_owned(key, "files", file_id) || active_file_ids(key).contains(file_id)))
    {
        return Ok(None);
    }
    let (records, skipped) = list_pages::<ListedTranscription>(client, key, "transcriptions")
        .await
        .map_err(cleanup_management_error)?;
    if skipped > 0 {
        return Err("incomplete transcription metadata; file retained".to_string());
    }
    if records
        .iter()
        .any(|record| record.known_file() == Some(file_id))
    {
        return Ok(None);
    }
    delete_one(client, key, &format!("{}/files/{file_id}", base_url()))
        .await
        .map(Some)
}

/// How long a flow cleanup waits before asking again to delete a job that is
/// still processing, and before each look for the job an uncertain create
/// may have started.
#[cfg(not(test))]
pub(super) const PROCESSING_RETRY: std::time::Duration = std::time::Duration::from_secs(3);
#[cfg(test)]
pub(super) const PROCESSING_RETRY: std::time::Duration = std::time::Duration::from_millis(50);
pub(super) const UNCERTAIN_CREATE_LOOKS: usize = 3;

/// A job an uncertain create started that showed up only after its flow's
/// cleanup gave up: it carries this process's create mark and references an
/// uncertain upload no flow holds, so it and the upload are this process's
/// to reap. Called under the drain's write gate.
pub(super) fn adopt_jobs_of_uncertain_creates(key: &str, transcriptions: &[ListedTranscription]) {
    let active_files = active_file_ids(key);
    for item in transcriptions {
        let Some(file_id) = item.known_file() else {
            continue;
        };
        if item.client_reference_id.as_deref() == Some(CREATE_REFERENCE.as_str())
            && is_ambiguous_upload(key, file_id)
            && !active_files.contains(file_id)
        {
            remember_owned(key, "transcriptions", &item.id);
            restore_unambiguous_upload(key, file_id, true);
        }
    }
}

/// The jobs this process's create started on this flow's upload, once any
/// shows up: they reference the file and carry this process's create mark.
/// `None` when none shows up or the listing can't be trusted.
pub(super) async fn jobs_started_from(
    client: &reqwest::Client,
    key: &str,
    file_id: &str,
) -> Option<Vec<String>> {
    for _ in 0..UNCERTAIN_CREATE_LOOKS {
        tokio::time::sleep(PROCESSING_RETRY).await;
        let (records, skipped) = list_pages::<ListedTranscription>(client, key, "transcriptions")
            .await
            .ok()?;
        if skipped > 0 {
            return None;
        }
        let jobs: Vec<String> = records
            .into_iter()
            .filter(|record| {
                record.known_file() == Some(file_id)
                    && record.client_reference_id.as_deref() == Some(CREATE_REFERENCE.as_str())
            })
            .map(|record| record.id)
            .collect();
        if !jobs.is_empty() {
            return Some(jobs);
        }
    }
    None
}

/// Deletes a flow's transcription, asking again while it is still
/// processing. `true` once it is gone.
pub(super) async fn delete_transcription_when_done(
    client: &reqwest::Client,
    key: &str,
    id: &str,
) -> bool {
    let url = format!("{}/transcriptions/{id}", base_url());
    loop {
        match tokio::time::timeout(MANAGEMENT_REQUEST_TIMEOUT, delete_one(client, key, &url)).await
        {
            Ok(Ok(DeleteOutcome::Deleted)) => {
                bump_record_freed_progress(key);
                return true;
            }
            Ok(Ok(DeleteOutcome::AlreadyGone)) => return true,
            Ok(Ok(DeleteOutcome::SkippedProcessing)) => {
                tokio::time::sleep(PROCESSING_RETRY).await;
            }
            Ok(Err(e)) => {
                log::warn!("Soniox cleanup: a transcription delete failed: {e}; its file is left for backlog cleanup");
                return false;
            }
            Err(_) => {
                log::warn!("Soniox cleanup: a transcription delete timed out; its file is left for backlog cleanup");
                return false;
            }
        }
    }
}

/// Deletes a flow-owned uploaded file. 404 counts as success (idempotent
/// goal state); 409 is unexpected — files have no processing state. A
/// successful delete frees real org storage capacity, so it counts as
/// progress for the storage-wall self-heal waiters.
pub(super) async fn delete_file_best_effort(client: &reqwest::Client, key: &str, file_id: &str) {
    match delete_file_if_unreferenced(client, key, file_id, true).await {
        Ok(Some(DeleteOutcome::Deleted)) => bump_auto_cleanup_progress(key),
        Ok(Some(DeleteOutcome::AlreadyGone)) => {}
        Ok(None) => {
            log::info!("Soniox cleanup: a file is retained because references or protection remain")
        }
        Ok(Some(DeleteOutcome::SkippedProcessing)) => {
            log::warn!("Soniox cleanup: unexpected 409 deleting a file")
        }
        Err(err) => log::warn!("Soniox cleanup: a file is retained: {err}"),
    }
}

// ---- Stored-record management (plan 060) ----
//
// Soniox retains every uploaded file AND every transcription record against
// org caps (default 1,000 files / 2,000 transcriptions). Dictations now
// delete their own records on completion; these commands retry proven
// session-owned leftovers, including records previously rejected with 409.
// Historical records without local proof of ownership stay untouched.

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SonioxStorageCounts {
    pub files_total: u64,
    pub transcriptions_total: u64,
}

#[derive(Debug, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SonioxCleanupResult {
    pub deleted_transcriptions: u64,
    pub deleted_files: u64,
    pub skipped_processing: u64,
    /// Files kept because an in-flight dictation flow owns them or a live
    /// (still-processing) job references them — see the active-job
    /// ownership notes on [`drain_stored_records`].
    pub skipped_active: u64,
    /// Transcription records kept because an in-flight dictation flow owns
    /// them (possibly queued or completed-but-not-yet-extracted).
    pub skipped_active_jobs: u64,
    /// Listed records for which this process has no proof of ownership.
    pub skipped_unknown: u64,
    pub errors: Vec<String>,
}

pub(super) async fn get_total(
    client: &reqwest::Client,
    key: &str,
    collection: &str,
) -> Result<u64, common::SttError> {
    get_total_with_timeout(client, key, collection, MANAGEMENT_REQUEST_TIMEOUT).await
}

pub(super) async fn get_total_with_timeout(
    client: &reqwest::Client,
    key: &str,
    collection: &str,
    timeout: std::time::Duration,
) -> Result<u64, common::SttError> {
    let url = format!("{}/{collection}/count", base_url());
    let resp = client
        .get(&url)
        .timeout(timeout)
        .bearer_auth(key)
        .send()
        .await
        .map_err(|e| common::classify_reqwest_err(&e))?;
    if !resp.status().is_success() {
        return Err(common::log_soniox_http_body(resp, "Soniox storage count").await);
    }
    let json: serde_json::Value = resp.json().await.map_err(|err| {
        if err.is_timeout() {
            common::SttError::Timeout
        } else {
            common::SttError::BadResponse
        }
    })?;
    json.get("total")
        .and_then(|v| v.as_u64())
        .ok_or(common::SttError::BadResponse)
}

/// A transcription's file reference, exactly as documented: present for
/// uploaded-file jobs, explicit `null` for jobs without one (e.g. URL-based
/// transcriptions). A MISSING or malformed `file_id` fails the item's
/// decode — the record is counted unparseable and destructive file work
/// fails closed instead of guessing the reference state.
#[derive(serde::Deserialize)]
#[serde(untagged)]
pub(super) enum TranscriptionFileRef {
    File(String),
    NoFile,
}

/// Minimal typed metadata for a listed transcription: only the fields the
/// drain needs, so no full provider JSON pages are retained while paging
/// through up to 100k records.
#[derive(serde::Deserialize)]
pub(super) struct ListedTranscription {
    pub(super) id: String,
    pub(super) file_id: TranscriptionFileRef,
    #[serde(default)]
    pub(super) client_reference_id: Option<String>,
}

impl ListedTranscription {
    /// The known uploaded-file reference, if this job has one.
    pub(super) fn known_file(&self) -> Option<&str> {
        match &self.file_id {
            TranscriptionFileRef::File(file_id) => Some(file_id),
            TranscriptionFileRef::NoFile => None,
        }
    }
}

/// Minimal typed metadata for a listed file.
#[derive(serde::Deserialize)]
pub(super) struct ListedFile {
    pub(super) id: String,
}

/// Cursor-paginated typed listing for a collection ("files" |
/// "transcriptions"). Defensively accepts `items`/`data` array keys; Soniox
/// documents `next_page_cursor` and a 1000-item page cap. Returns the
/// decoded items plus the number of undecodable items — callers MUST treat
/// any skipped item as unknown reference state and fail destructive work
/// closed. A response without a recognized record array is an error, never
/// an empty page.
pub(super) async fn list_pages<T: serde::de::DeserializeOwned>(
    client: &reqwest::Client,
    key: &str,
    collection: &str,
) -> Result<(Vec<T>, usize), common::SttError> {
    list_pages_with_timeout(client, key, collection, MANAGEMENT_REQUEST_TIMEOUT).await
}

pub(super) async fn list_pages_with_timeout<T: serde::de::DeserializeOwned>(
    client: &reqwest::Client,
    key: &str,
    collection: &str,
    timeout: std::time::Duration,
) -> Result<(Vec<T>, usize), common::SttError> {
    let mut items = Vec::new();
    let mut skipped = 0;
    let mut cursor: Option<String> = None;
    let mut seen_cursors = std::collections::HashSet::new();
    let mut pages = 0;
    loop {
        pages += 1;
        if pages > 100 || items.len() + skipped >= 100_000 {
            return Err(common::SttError::BadResponse);
        }
        let url = format!("{}/{collection}", base_url());
        let mut request = client
            .get(&url)
            .timeout(timeout)
            .query(&[("limit", "1000")]);
        if let Some(c) = &cursor {
            request = request.query(&[("cursor", c)]);
        }
        let resp = request
            .bearer_auth(key)
            .send()
            .await
            .map_err(|e| common::classify_reqwest_err(&e))?;
        if !resp.status().is_success() {
            return Err(common::log_soniox_http_body(resp, "Soniox storage list").await);
        }
        let json: serde_json::Value = resp.json().await.map_err(|err| {
            if err.is_timeout() {
                common::classify_reqwest_err(&err)
            } else {
                common::SttError::BadResponse
            }
        })?;
        let Some(page) = json
            .get(collection)
            .or_else(|| json.get("items"))
            .or_else(|| json.get("data"))
            .and_then(|v| v.as_array())
            .cloned()
        else {
            return Err(common::SttError::BadResponse);
        };
        for item in page {
            match serde_json::from_value::<T>(item) {
                Ok(typed) => items.push(typed),
                Err(_) => skipped += 1,
            }
        }
        if items.len() + skipped > 100_000 {
            return Err(common::SttError::BadResponse);
        }
        cursor = match json.get("next_page_cursor") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(value)) if value.is_empty() => None,
            Some(serde_json::Value::String(value)) => Some(value.clone()),
            _ => return Err(common::SttError::BadResponse),
        };
        if let Some(next) = &cursor {
            if !seen_cursors.insert(next.clone()) {
                return Err(common::SttError::BadResponse);
            }
        } else {
            break;
        }
    }
    Ok((items, skipped))
}

/// One paced delete: 409 = record still processing (skipped), 429 = file-
/// management RPM (back off once, then count as an error). File-management
/// RPM is real but its numeric limit is undocumented — pace every request.
pub(super) enum DeleteOutcome {
    Deleted,
    /// 409: record still processing — leave it for a later pass.
    SkippedProcessing,
    /// 404: already gone (raced with another cleanup, or a drain beat us) —
    /// the goal state, not an error. Soniox never cascades deletes.
    AlreadyGone,
}

pub(super) async fn delete_one(
    client: &reqwest::Client,
    key: &str,
    url: &str,
) -> Result<DeleteOutcome, String> {
    delete_one_with_timeout(client, key, url, MANAGEMENT_REQUEST_TIMEOUT).await
}

pub(super) async fn delete_one_with_timeout(
    client: &reqwest::Client,
    key: &str,
    url: &str,
    timeout: std::time::Duration,
) -> Result<DeleteOutcome, String> {
    for attempt in 0..2 {
        let resp = client
            .delete(url)
            .timeout(timeout)
            .bearer_auth(key)
            .send()
            .await
            .map_err(|e| e.without_url().to_string())?;
        let status = resp.status();
        if status.is_success() {
            forget_deleted(key, url);
            return Ok(DeleteOutcome::Deleted);
        }
        if status == reqwest::StatusCode::CONFLICT {
            return Ok(DeleteOutcome::SkippedProcessing);
        }
        if status == reqwest::StatusCode::NOT_FOUND {
            forget_deleted(key, url);
            return Ok(DeleteOutcome::AlreadyGone);
        }
        if status == reqwest::StatusCode::TOO_MANY_REQUESTS && attempt == 0 {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            continue;
        }
        return Err(format!("HTTP {status}"));
    }
    Err("rate limited".to_string())
}

pub(crate) async fn storage_counts(app: &AppHandle) -> Result<SonioxStorageCounts, String> {
    let key = stored_key(app)?;
    let client = common::http_client();
    let (files, transcriptions) = tokio::try_join!(
        get_total(&client, &key, "files"),
        get_total(&client, &key, "transcriptions")
    )
    .map_err(|e| e.message("Soniox"))?;
    Ok(SonioxStorageCounts {
        files_total: files,
        transcriptions_total: transcriptions,
    })
}
