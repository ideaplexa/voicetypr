use super::base_url;
use super::cleanup::{cleanup_coordinator, CleanupCoordinator};
use super::storage::cleanup_stored_records;

// --- Active-job ownership and drain gating ------------------------------------
//
// Backlog drains (settings action + storage-wall auto-heal) must never delete
// the records of in-flight dictation flows: Soniox documents that deleting a
// file still referenced by a not-yet-processing transcription fails that job
// with `file_not_found`, and a queued/completed-but-not-yet-extracted
// transcription can be deleted server-side, which would kill a healthy
// dictation mid-flight.
//
// Two primitives make that decision race-free:
//
//   * Per-key listing_gate — a short-lived async gate. A flow holds a READ guard only
//     across its upload request (until the file id is registered) and across
//     its create request (until the transcription id is attached). This
//     closes the visibility window: a record becomes server-side list-visible
//     BEFORE its id reaches the client, so a drain listing taken while an id
//     is still in flight could see the record without the registration. A
//     drain takes a WRITE guard only around each listing + protection
//     snapshot — writes wait for in-flight upload/create windows, and flows
//     starting afterwards list absent records. Never held across a poll or
//     a whole dictation.
//   * Per-key active_jobs — RAII registry of app-owned uploads (file_id →
//     Option<transcription_id>). Drains snapshot it under the gate and skip
//     protected records in BOTH passes. Guards deregister on drop, so a
//     cancelled dictation cannot leak protection; its proven session-owned
//     leftovers remain eligible for the next drain.

// Only IDs actually returned to this client are cleanup candidates. Account
// listings, filenames and age cannot prove ownership. Unknown historical data
// and other installations' jobs are deliberately left untouched. This ledger
// lasts until process exit; failed deletions remain eligible for another try.
pub(super) type OwnedRecord = ([u8; 32], String, String);
pub(super) static OWNED_RECORDS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashSet<OwnedRecord>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));

pub(super) fn ownership_scope(key: &str) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    digest.update(base_url().as_bytes());
    digest.update([0]);
    digest.update(key.as_bytes());
    digest.finalize().into()
}

pub(super) fn remember_owned(key: &str, collection: &str, id: &str) {
    OWNED_RECORDS
        .lock()
        .expect("ownership ledger poisoned")
        .insert((ownership_scope(key), collection.to_string(), id.to_string()));
}

pub(super) fn is_owned(key: &str, collection: &str, id: &str) -> bool {
    OWNED_RECORDS
        .lock()
        .expect("ownership ledger poisoned")
        .contains(&(ownership_scope(key), collection.to_string(), id.to_string()))
}

// An uncertain create response or transport failure may still represent
// a live server job. Never reinterpret its upload as an orphan after the flow
// ends, even if a later listing omits that job or lacks its metadata.
pub(super) type AmbiguousUpload = ([u8; 32], String);
pub(super) static AMBIGUOUS_UPLOADS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashSet<AmbiguousUpload>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));

pub(super) fn preserve_ambiguous_upload(key: &str, file_id: &str) {
    let scope = ownership_scope(key);
    AMBIGUOUS_UPLOADS
        .lock()
        .expect("ambiguous uploads poisoned")
        .insert((scope, file_id.to_string()));
    OWNED_RECORDS
        .lock()
        .expect("ownership ledger poisoned")
        .remove(&(scope, "files".to_string(), file_id.to_string()));
}

pub(super) fn is_ambiguous_upload(key: &str, file_id: &str) -> bool {
    AMBIGUOUS_UPLOADS
        .lock()
        .expect("ambiguous uploads poisoned")
        .contains(&(ownership_scope(key), file_id.to_string()))
}

pub(super) fn forget_deleted(key: &str, url: &str) {
    let Some(relative) = url.strip_prefix(&format!("{}/", base_url())) else {
        return;
    };
    let Some((collection, id)) = relative.split_once('/') else {
        return;
    };
    OWNED_RECORDS
        .lock()
        .expect("ownership ledger poisoned")
        .remove(&(ownership_scope(key), collection.to_string(), id.to_string()));
}

/// RAII ownership of one flow's uploaded file and, once created, its
/// transcription. Dropping the guard releases the protection — cancellation
/// cannot leak it.
pub(super) struct ActiveJobGuard {
    file_id: String,
    coordinator: std::sync::Arc<CleanupCoordinator>,
    /// A dictation flow's own upload: dropping the guard deletes the flow's
    /// records however the flow ended — a result, an error, a cancel, or the
    /// outer deadline dropping it mid-request.
    flow: Option<(reqwest::Client, String)>,
}

impl ActiveJobGuard {
    pub(super) fn register(file_id: &str, key: &str) -> Self {
        remember_owned(key, "files", file_id);
        let coordinator = cleanup_coordinator(key);
        coordinator
            .active_jobs
            .lock()
            .expect("active-jobs registry poisoned")
            .insert(file_id.to_string(), None);
        Self {
            file_id: file_id.to_string(),
            coordinator,
            flow: None,
        }
    }

    /// [`register`](Self::register) for a flow's upload, cleaned up on drop.
    pub(super) fn register_flow(file_id: &str, key: &str, client: &reqwest::Client) -> Self {
        let mut guard = Self::register(file_id, key);
        guard.flow = Some((client.clone(), key.to_string()));
        guard
    }
}

impl Drop for ActiveJobGuard {
    fn drop(&mut self) {
        if let Some((client, key)) = self.flow.take() {
            // The cleanup runs in a task of its own, not tied to the dropped
            // flow, and keeps the upload protected until it finishes.
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                let transcription_id = self
                    .coordinator
                    .active_jobs
                    .lock()
                    .expect("active-jobs registry poisoned")
                    .get(&self.file_id)
                    .cloned()
                    .flatten();
                let protection = ActiveJobGuard {
                    file_id: self.file_id.clone(),
                    coordinator: self.coordinator.clone(),
                    flow: None,
                };
                runtime.spawn(async move {
                    let file_id = protection.file_id.clone();
                    cleanup_stored_records(&client, &key, transcription_id.as_deref(), &file_id)
                        .await;
                    drop(protection);
                });
                return;
            }
        }
        self.coordinator
            .active_jobs
            .lock()
            .expect("active-jobs registry poisoned")
            .remove(&self.file_id);
    }
}

/// Attaches a created transcription to its already-registered upload. Called
/// under the gate's read guard inside the create window; the flow always
/// registered the file first, so the entry exists. The returned transcription
/// ID proves record ownership independently; it does not prove file ownership.
pub(super) fn attach_transcription(file_id: &str, transcription_id: &str, key: &str) {
    // Protected before it is owned, so a drain never sees it owned but not
    // yet active.
    if let Some(slot) = cleanup_coordinator(key)
        .active_jobs
        .lock()
        .expect("active-jobs registry poisoned")
        .get_mut(file_id)
    {
        *slot = Some(transcription_id.to_string());
    }
    remember_owned(key, "transcriptions", transcription_id);
}

/// Snapshot of files owned by in-flight flows. The lock is never held across
/// an await point.
pub(super) fn active_file_ids(key: &str) -> std::collections::HashSet<String> {
    cleanup_coordinator(key)
        .active_jobs
        .lock()
        .expect("active-jobs registry poisoned")
        .keys()
        .cloned()
        .collect()
}

/// Snapshot of transcription ids owned by in-flight flows.
pub(super) fn active_transcription_ids(key: &str) -> std::collections::HashSet<String> {
    cleanup_coordinator(key)
        .active_jobs
        .lock()
        .expect("active-jobs registry poisoned")
        .values()
        .filter_map(|tid| tid.clone())
        .collect()
}
