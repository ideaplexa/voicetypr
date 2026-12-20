use super::ownership::{active_file_ids, active_transcription_ids, is_owned, ownership_scope};
use super::storage::{
    adopt_jobs_of_uncertain_creates, delete_file_if_unreferenced, delete_one, list_pages,
    DeleteOutcome, ListedFile, ListedTranscription, SonioxCleanupResult,
};
use super::{
    base_url, stored_key, CLEANUP_ALREADY_RUNNING_MESSAGE, CLEANUP_DEADLINE,
    CLEANUP_TIMEOUT_MESSAGE,
};
use crate::cloud_stt::common;
use tauri::AppHandle;

pub(crate) async fn cleanup_stored(app: &AppHandle) -> Result<SonioxCleanupResult, String> {
    use tauri::Emitter;

    let key = stored_key(app)?;
    let client = common::http_client();

    let report = |done: u64, total: u64| {
        let _ = app.emit(
            "soniox-cleanup-progress",
            serde_json::json!({ "deleted": done, "total": total }),
        );
    };

    run_manual_cleanup_with_deadline(&client, &key, Some(&report), CLEANUP_DEADLINE).await
}

/// Drains stored Soniox records so retained files free capacity promptly:
/// each transcription record whose delete lands has its file deleted
/// immediately (transcription deletion does NOT cascade server-side —
/// docs), so the storage-wall self-heal only needs the first delete
/// (~tens of ms) instead of a full backlog pass before upload capacity
/// frees. The final fresh listings then reap whatever remains:
/// pre-existing orphans, files whose inline delete was deferred or failed,
/// and files whose owning record no longer exists.
///
/// Both listing passes run under the drain gate's WRITE guard, which makes
/// the protection snapshot exact (see the module-level ownership notes):
/// flows hold READ guards only across upload→register and
/// create→attach, so any record a listing can see is either already
/// registered in the scoped active_jobs registry or was created after the listing and is
/// therefore absent from it. Nothing is deleted that
///   * is registered to an in-flight dictation flow — including queued or
///     completed-but-not-yet-extracted jobs, whose records the API would
///     happily delete;
///   * is referenced by a record whose delete was refused (409 still
///     processing, or a transient failure): the record still exists and
///     its live job still needs the file;
///   * is referenced by ANY record surviving into the fresh pass-2
///     transcription listing — this closes the gap for jobs created after
///     pass 1 whose guard dropped before pass 2;
///   * inline: shares its file with another listed record (API files may
///     back several transcriptions) — only a sole surviving reference may
///     be freed inline, everything else waits for pass 2.
///
/// File cleanup FAILS CLOSED on incomplete metadata: any undecodable
/// record/file item, or a response without the documented array, aborts
/// all file deletion for the run instead of guessing a reference state.
///
/// Pacing: Soniox's file-management RPM is real but its numeric limit is
/// undocumented. Shared by the settings clean-up command (progress events)
/// and the background auto-clean: FILE deletions bump the file-capacity
/// counter and record deletions the record-capacity counter, so the
/// storage-wall retry wakes on capacity that actually freed.
#[cfg(test)]
pub(super) async fn drain_stored_records(
    client: &reqwest::Client,
    key: &str,
    report: Option<&(dyn Fn(u64, u64) + Send + Sync)>,
) -> Result<SonioxCleanupResult, String> {
    drain_stored_records_with_deadline(client, key, report, CLEANUP_DEADLINE).await
}

/// Both manual and automatic cleanup use this bound, including gate waits,
/// pagination, pacing and retries. Timing out drops the inner future and its
/// listing guard; deletions already accepted by the server are not rolled back.
pub(super) async fn drain_stored_records_with_deadline(
    client: &reqwest::Client,
    key: &str,
    report: Option<&(dyn Fn(u64, u64) + Send + Sync)>,
    deadline: std::time::Duration,
) -> Result<SonioxCleanupResult, String> {
    tokio::time::timeout(deadline, drain_stored_records_inner(client, key, report))
        .await
        .map_err(|_| CLEANUP_TIMEOUT_MESSAGE.to_string())?
}

pub(super) fn cleanup_management_error(error: common::SttError) -> String {
    if matches!(error, common::SttError::Timeout) {
        CLEANUP_TIMEOUT_MESSAGE.to_string()
    } else {
        error.message("Soniox")
    }
}

async fn drain_stored_records_inner(
    client: &reqwest::Client,
    key: &str,
    report: Option<&(dyn Fn(u64, u64) + Send + Sync)>,
) -> Result<SonioxCleanupResult, String> {
    let mut result = SonioxCleanupResult::default();

    // Pass 1 — transcription records. Listing + protection snapshot under
    // the write gate; deletes run outside it.
    let (transcriptions, skipped_records, mut protected_files, ref_counts) = {
        let coordinator = cleanup_coordinator(key);
        let _drain_gate = coordinator.listing_gate.write().await;
        let (transcriptions, skipped_records) =
            list_pages::<ListedTranscription>(client, key, "transcriptions")
                .await
                .map_err(cleanup_management_error)?;
        adopt_jobs_of_uncertain_creates(key, &transcriptions);
        let active_tids = active_transcription_ids(key);
        let mut protected_files = std::collections::HashSet::new();
        let mut ref_counts: std::collections::HashMap<String, u64> =
            std::collections::HashMap::new();
        for item in &transcriptions {
            if let Some(file_id) = item.known_file() {
                *ref_counts.entry(file_id.to_string()).or_insert(0) += 1;
                if active_tids.contains(&item.id) {
                    protected_files.insert(file_id.to_string());
                }
            }
        }
        (transcriptions, skipped_records, protected_files, ref_counts)
    };
    // Fail closed: undecodable records have unknown file references, so no
    // file may be classified as unreferenced this run. Record deletes of
    // fully parsed items can still proceed.
    let mut files_fail_closed = skipped_records > 0;
    if files_fail_closed {
        result.errors.push(format!(
            "{skipped_records} transcription records had incomplete metadata; file cleanup skipped"
        ));
    }
    let mut total_ops = transcriptions.len() as u64;
    let mut done_ops: u64 = 0;

    for item in &transcriptions {
        // Every inspected record counts, including unknown and active skips.
        done_ops += 1;
        if !is_owned(key, "transcriptions", &item.id) {
            result.skipped_unknown += 1;
            if let Some(file_id) = item.known_file() {
                protected_files.insert(file_id.to_string());
            }
            if done_ops.is_multiple_of(25) {
                if let Some(report) = report {
                    report(done_ops, total_ops);
                }
            }
            continue;
        }
        // App-owned job — the gate normally keeps these out of the snapshot
        // path entirely; this re-check covers attaches that raced between
        // the pass-1 snapshot and this delete. Never delete the record, and
        // keep its file protected for the file pass.
        if active_transcription_ids(key).contains(&item.id) {
            result.skipped_active_jobs += 1;
            if let Some(file_id) = item.known_file() {
                protected_files.insert(file_id.to_string());
            }
            if done_ops.is_multiple_of(25) {
                if let Some(report) = report {
                    report(done_ops, total_ops);
                }
            }
            continue;
        }
        let url = format!("{}/transcriptions/{}", base_url(), item.id);
        match delete_one(client, key, &url).await {
            Ok(DeleteOutcome::SkippedProcessing) => {
                result.skipped_processing += 1;
                if let Some(file_id) = item.known_file() {
                    protected_files.insert(file_id.to_string());
                }
            }
            Err(e) => {
                result
                    .errors
                    .push(format!("transcription {}: {e}", item.id));
                // The record still exists and references its file — the
                // file pass must not break the live job.
                if let Some(file_id) = item.known_file() {
                    protected_files.insert(file_id.to_string());
                }
            }
            outcome => {
                // Deleted or AlreadyGone: its file is an inline candidate.
                // Recheck fresh references so capacity can free without
                // waiting for the whole backlog pass. Only when this was the
                // record's SOLE listed reference, no failed/processing
                // record retains the file, no flow owns it, and no metadata
                // was undecodable (unknown refs possible).
                if matches!(outcome, Ok(DeleteOutcome::Deleted)) {
                    result.deleted_transcriptions += 1;
                    bump_record_freed_progress(key);
                }
                if let Some(file_id) = item.known_file() {
                    if is_owned(key, "files", file_id)
                        && !files_fail_closed
                        && ref_counts.get(file_id).copied() == Some(1)
                        && !protected_files.contains(file_id)
                        && !active_file_ids(key).contains(file_id)
                    {
                        // The old sole-reference snapshot selects a candidate;
                        // only a fresh check may authorize its actual DELETE.
                        // Retained/failed candidates remain for the file pass.
                        if let Ok(Some(DeleteOutcome::Deleted)) =
                            delete_file_if_unreferenced(client, key, file_id, false).await
                        {
                            result.deleted_files += 1;
                            // Inline work is real work: keep the
                            // progress counts monotonic and truthful.
                            done_ops += 1;
                            total_ops += 1;
                            bump_auto_cleanup_progress(key);
                        }
                    }
                }
            }
        }
        if done_ops.is_multiple_of(25) {
            if let Some(report) = report {
                report(done_ops, total_ops);
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }

    // Pass 2 — fresh listings under the write gate. The fresh transcription
    // listing closes the post-pass-1 gap: jobs created while pass 1 was
    // deleting, whose guard then dropped, still reference their files and
    // appear here. A file is deletable only when no surviving record and no
    // in-flight flow references it.
    if !files_fail_closed {
        let mut protected = protected_files;
        let mut file_items: Vec<ListedFile> = Vec::new();
        {
            let coordinator = cleanup_coordinator(key);
            let _drain_gate = coordinator.listing_gate.write().await;
            let (fresh_transcriptions, fresh_skipped) =
                list_pages::<ListedTranscription>(client, key, "transcriptions")
                    .await
                    .map_err(cleanup_management_error)?;
            for file_id in fresh_transcriptions.iter().filter_map(|t| t.known_file()) {
                protected.insert(file_id.to_string());
            }
            if fresh_skipped > 0 {
                files_fail_closed = true;
                result.errors.push(format!(
                    "{fresh_skipped} transcription records had incomplete metadata; file cleanup skipped"
                ));
            }
            if !files_fail_closed {
                let (items, skipped_files) = list_pages::<ListedFile>(client, key, "files")
                    .await
                    .map_err(cleanup_management_error)?;
                if skipped_files > 0 {
                    files_fail_closed = true;
                    result.errors.push(format!(
                        "{skipped_files} file records had incomplete metadata; file cleanup skipped"
                    ));
                } else {
                    file_items = items;
                }
            }
            // Registry snapshot under the same gate as the listings.
            protected.extend(active_file_ids(key));
        }
        if !files_fail_closed {
            total_ops += file_items.len() as u64;
            for item in &file_items {
                done_ops += 1;
                if !is_owned(key, "files", &item.id) {
                    result.skipped_unknown += 1;
                } else if protected.contains(&item.id) {
                    result.skipped_active += 1;
                } else {
                    match delete_file_if_unreferenced(client, key, &item.id, false).await {
                        Ok(Some(DeleteOutcome::Deleted)) => {
                            result.deleted_files += 1;
                            bump_auto_cleanup_progress(key);
                        }
                        Ok(Some(DeleteOutcome::AlreadyGone)) => {}
                        // Files have no processing state; a 409 here is
                        // unexpected.
                        Ok(Some(DeleteOutcome::SkippedProcessing)) => {
                            result.errors.push(format!("file {}: HTTP 409", item.id))
                        }
                        Ok(None) => result.skipped_active += 1,
                        Err(e) => result.errors.push(format!("file {}: {e}", item.id)),
                    }
                }
                if done_ops.is_multiple_of(25) {
                    if let Some(report) = report {
                        report(done_ops, total_ops);
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        }
    }
    if let Some(report) = report {
        report(done_ops, total_ops);
    }
    Ok(result)
}

// --- Storage-limit self-heal (plan 060) --------------------------------------
//
// When a dictation hits Soniox's storage wall, retry cleanup of records
// proven to belong to this app session, then retry dictation once. Unknown
// historical records and ambiguous uploads stay untouched. If capacity is
// still exhausted, surface the recovery route and provider-console guidance.

#[derive(Default)]
pub(super) struct CleanupCoordinator {
    pub(super) listing_gate: tokio::sync::RwLock<()>,
    pub(super) active_jobs: std::sync::Mutex<std::collections::HashMap<String, Option<String>>>,
    pub(super) running: std::sync::atomic::AtomicBool,
    pub(super) files_freed: std::sync::atomic::AtomicU64,
    pub(super) records_freed: std::sync::atomic::AtomicU64,
}

pub(super) type CleanupCoordinators =
    std::collections::HashMap<[u8; 32], std::sync::Arc<CleanupCoordinator>>;
pub(super) static CLEANUP_COORDINATORS: std::sync::LazyLock<std::sync::Mutex<CleanupCoordinators>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

pub(super) fn cleanup_coordinator(key: &str) -> std::sync::Arc<CleanupCoordinator> {
    CLEANUP_COORDINATORS
        .lock()
        .expect("cleanup coordinators poisoned")
        .entry(ownership_scope(key))
        .or_default()
        .clone()
}

pub(super) struct CleanupRunningGuard(std::sync::Arc<CleanupCoordinator>);

impl CleanupRunningGuard {
    pub(super) fn acquire(coordinator: std::sync::Arc<CleanupCoordinator>) -> Option<Self> {
        if coordinator
            .running
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            None
        } else {
            Some(Self(coordinator))
        }
    }
}

impl Drop for CleanupRunningGuard {
    fn drop(&mut self) {
        self.0
            .running
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

pub(super) fn try_acquire_cleanup(key: &str) -> Option<CleanupRunningGuard> {
    CleanupRunningGuard::acquire(cleanup_coordinator(key))
}

pub(super) async fn run_manual_cleanup_with_deadline(
    client: &reqwest::Client,
    key: &str,
    report: Option<&(dyn Fn(u64, u64) + Send + Sync)>,
    deadline: std::time::Duration,
) -> Result<SonioxCleanupResult, String> {
    let _guard =
        try_acquire_cleanup(key).ok_or_else(|| CLEANUP_ALREADY_RUNNING_MESSAGE.to_string())?;
    drain_stored_records_with_deadline(client, key, report, deadline).await
}

/// Progress counters for the storage-wall self-heal. FILE deletions free
/// retained-audio capacity (file-count/size walls gate the retried
/// upload); record deletions free transcription-count capacity (they gate
/// the retried create). Soniox does not cascade, and old records may carry
/// no file at all, so each kind is tracked separately and the retry waits
/// on the kind its wall actually capped.
pub(super) fn bump_auto_cleanup_progress(key: &str) {
    cleanup_coordinator(key)
        .files_freed
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

pub(super) fn bump_record_freed_progress(key: &str) {
    cleanup_coordinator(key)
        .records_freed
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

/// Baselines for [`wait_for_cleanup_progress`]. MUST be captured before
/// `spawn_auto_cleanup` so the drain's first deletion can never be missed.
pub(super) fn auto_cleanup_progress_baselines(key: &str) -> (u64, u64) {
    use std::sync::atomic::Ordering;
    let coordinator = cleanup_coordinator(key);
    (
        coordinator.files_freed.load(Ordering::SeqCst),
        coordinator.records_freed.load(Ordering::SeqCst),
    )
}

/// Starts the background drain unless one is already running. Each deleted
/// file immediately frees org storage capacity, so a blocked dictation only
/// needs the FIRST relevant deletion before retrying.
pub(super) fn spawn_auto_cleanup(client: reqwest::Client, key: String) {
    spawn_auto_cleanup_with_deadline(client, key, CLEANUP_DEADLINE);
}

pub(super) fn spawn_auto_cleanup_with_deadline(
    client: reqwest::Client,
    key: String,
    deadline: std::time::Duration,
) {
    let Some(guard) = try_acquire_cleanup(&key) else {
        return;
    };
    tokio::spawn(async move {
        let _guard = guard;
        log::info!("Soniox storage limit hit: background cleanup started");
        match drain_stored_records_with_deadline(&client, &key, None, deadline).await {
            Ok(totals) => log::info!(
                "Soniox background cleanup finished: {} transcriptions + {} files deleted, {} processing-skipped, {} active-protected files, {} active-protected jobs, {} errors",
                totals.deleted_transcriptions,
                totals.deleted_files,
                totals.skipped_processing,
                totals.skipped_active,
                totals.skipped_active_jobs,
                totals.errors.len()
            ),
            Err(e) => log::warn!("Soniox background cleanup failed: {e}"),
        }
    });
}

/// Waits (polled, bounded) until the capacity kind the wall capped has
/// actually been freed: file-storage walls wake on FILE deletions,
/// record-count walls wake on transcription deletions — unblocking on the
/// wrong kind would retry straight into the same wall. Also returns as
/// soon as the owned drain FINISHES (everything it can free has been
/// freed; the retry attempt is the source of truth) or when `budget`
/// elapses. Baselines must come from `auto_cleanup_progress_baselines`
/// captured BEFORE the drain was spawned.
pub(super) async fn wait_for_cleanup_progress(
    key: &str,
    file_storage: bool,
    files_baseline: u64,
    records_baseline: u64,
    budget: std::time::Duration,
) {
    use std::sync::atomic::Ordering;
    let coordinator = cleanup_coordinator(key);
    let start = std::time::Instant::now();
    while start.elapsed() < budget {
        let freed = if file_storage {
            coordinator.files_freed.load(Ordering::SeqCst) > files_baseline
        } else {
            coordinator.records_freed.load(Ordering::SeqCst) > records_baseline
        };
        if freed || !coordinator.running.load(Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
}

/// Content-free island blocker; dashboard feedback only if already visible.
pub(super) async fn notify_storage_limit(app: &AppHandle, generation: u64) {
    use tauri::{Emitter, Manager};
    crate::outcome::present(
        app,
        crate::outcome::Scope::take(generation),
        crate::outcome::Outcome::Refused(crate::outcome::Refusal::SonioxStorageFull),
    );
    if !app
        .get_webview_window("main")
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false)
    {
        return;
    }
    let _ = app.emit(
        "soniox-storage-limit",
        serde_json::json!({
            "title": "Soniox storage limit reached",
            "message": "Automatic cleanup could not free enough space. Sources → Cloud → Clean up stored files retries records from this app session. Manage older or other-client records in the Soniox console.",
            "autoHealed": false,
        }),
    );
}
