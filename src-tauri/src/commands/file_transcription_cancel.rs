//! Cancel for the Transcribe-a-file dialog. Each file job gets a fresh token
//! of its own, so cancelling it never reaches a dictation's per-take token,
//! and a dictation's cancel never reaches it.
use std::sync::{Arc, Mutex};

use crate::transcription::request::CancellationToken;

/// What the dialog's transcription returns when the user cancelled it.
pub const FILE_TRANSCRIPTION_CANCELLED: &str = "File transcription cancelled";

pub(crate) struct FileTranscriptionCancel {
    current: Mutex<Option<CancellationToken>>,
    /// The dialog's last cancelled upload. Its stages (transcription, then
    /// speaker labels) are separate jobs, so a Cancel landing between them
    /// still reaches the next one.
    cancelled_upload: Mutex<Option<String>>,
}

pub(crate) static FILE_TRANSCRIPTION: FileTranscriptionCancel = FileTranscriptionCancel::new();

impl FileTranscriptionCancel {
    pub(crate) const fn new() -> Self {
        Self {
            current: Mutex::new(None),
            cancelled_upload: Mutex::new(None),
        }
    }

    #[cfg(test)]
    pub(crate) fn begin(&self) -> FileJob<'_> {
        self.begin_for(None)
    }

    /// Starts a file job with a fresh token; the job stops being cancellable
    /// when the returned handle drops. A stage of the dialog's `upload` that
    /// was already cancelled starts cancelled.
    pub(crate) fn begin_for(&self, upload: Option<&str>) -> FileJob<'_> {
        let token = CancellationToken::new();
        if upload.is_some() && self.cancelled_upload().as_deref() == upload {
            token.cancel();
        }
        *self.lock() = Some(token.clone());
        FileJob { owner: self, token }
    }

    /// Cancels the dialog's `upload`: its running stage, and any it starts
    /// later. `false` when there was nothing to cancel.
    pub(crate) fn cancel_upload(&self, upload: Option<String>) -> bool {
        let recorded = upload.is_some();
        if recorded {
            *self.cancelled_upload() = upload;
        }
        self.cancel().is_some() || recorded
    }

    fn cancelled_upload(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        self.cancelled_upload
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    /// Cancels the running file job, if any, and returns its token.
    pub(crate) fn cancel(&self) -> Option<CancellationToken> {
        let token = self.lock().clone()?;
        token.cancel();
        Some(token)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<CancellationToken>> {
        self.current
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }
}

pub(crate) struct FileJob<'a> {
    owner: &'a FileTranscriptionCancel,
    token: CancellationToken,
}

impl FileJob<'_> {
    pub(crate) fn token(&self) -> CancellationToken {
        self.token.clone()
    }

    /// Whether the user pressed Cancel; an engine timeout is not a cancel.
    pub(crate) fn cancelled_by_user(&self) -> bool {
        self.token.cause() == Some(crate::transcription::request::CancelCause::UserDiscard)
    }
}

impl Drop for FileJob<'_> {
    fn drop(&mut self) {
        let mut current = self.owner.lock();
        if current
            .as_ref()
            .is_some_and(|token| Arc::ptr_eq(&token.as_arc(), &self.token.as_arc()))
        {
            *current = None;
        }
    }
}

/// How long a cancelled file job's Polish gets to stop its request before
/// it is dropped.
const POLISH_STOP_GRACE: std::time::Duration = std::time::Duration::from_millis(750);

/// The file job was cancelled by the user; its result must not be used.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Cancelled;

/// Runs a file job's writing so Cancel stops it within about a second: its
/// Polish sees the cancel and stops its request, and a writing step that
/// doesn't stop in [`POLISH_STOP_GRACE`] is dropped. Whatever it produced
/// after a Cancel is discarded. An engine timeout on the token is not a
/// cancel. Without a token (a retry or the CLI) it just runs.
pub(crate) async fn writing_until_cancelled<F: std::future::Future>(
    token: Option<&CancellationToken>,
    work: F,
) -> Result<F::Output, Cancelled> {
    let Some(token) = token else {
        return Ok(work.await);
    };
    let user_cancelled =
        || token.cause() == Some(crate::transcription::request::CancelCause::UserDiscard);
    let polish = tokio_util::sync::CancellationToken::new();
    let work = crate::commands::ai_lifecycle::file_polish(polish.clone(), work);
    tokio::pin!(work);
    tokio::select! {
        biased;
        output = &mut work => {
            return if user_cancelled() { Err(Cancelled) } else { Ok(output) };
        }
        () = token.cancelled() => {}
    }
    if !user_cancelled() {
        // An engine timeout set the token; the writing goes on.
        return Ok(work.await);
    }
    polish.cancel();
    let _ = tokio::time::timeout(POLISH_STOP_GRACE, work).await;
    Err(Cancelled)
}

/// The dialog's Cancel while a file is Processing. Local engines stop at
/// their next check; the GPU sidecar is stopped only if it is serving this
/// job, never a dictation.
#[tauri::command]
pub fn cancel_file_transcription(app: tauri::AppHandle, job_id: Option<String>) -> bool {
    let running = FILE_TRANSCRIPTION.lock().clone();
    if !FILE_TRANSCRIPTION.cancel_upload(job_id) {
        return false;
    }
    log::info!("File transcription cancel requested");
    #[cfg(target_os = "windows")]
    if let Some(token) = running {
        use tauri::Manager;
        app.state::<crate::whisper::gpu_sidecar::GpuSidecarClient>()
            .abort_request(&token.as_arc());
    }
    #[cfg(not(target_os = "windows"))]
    let _ = (app, running);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelling_a_file_job_sets_only_its_own_token() {
        let jobs = FileTranscriptionCancel::new();
        let take = crate::state::app_state::AppState::new();
        take.begin_take_cancellation(7);
        let dictation = take.cancellation_for(7);

        let job = jobs.begin();
        assert!(jobs.cancel().is_some());

        assert!(job.token().is_cancelled());
        assert!(!dictation.is_cancelled());
        assert!(!take.is_cancellation_requested());
    }

    #[test]
    fn a_dictation_cancel_leaves_the_file_job_running() {
        let jobs = FileTranscriptionCancel::new();
        let take = crate::state::app_state::AppState::new();
        take.begin_take_cancellation(7);
        let job = jobs.begin();

        take.request_cancellation();

        assert!(take.is_cancellation_requested());
        assert!(!job.token().is_cancelled());
    }

    #[test]
    fn an_engine_timeout_is_not_a_users_cancel() {
        let jobs = FileTranscriptionCancel::new();
        let job = jobs.begin();
        job.token().time_out();
        assert!(!job.cancelled_by_user());
        jobs.cancel();
        assert!(job.cancelled_by_user());
    }

    #[test]
    fn a_finished_file_job_cannot_be_cancelled_and_never_clears_a_newer_one() {
        let jobs = FileTranscriptionCancel::new();
        let first = jobs.begin();
        let second = jobs.begin();
        drop(first);
        assert!(jobs.cancel().is_some());
        assert!(second.token().is_cancelled());
        drop(second);
        assert!(jobs.cancel().is_none());
    }

    #[test]
    fn a_cancel_between_an_uploads_stages_reaches_its_next_stage_only() {
        let jobs = FileTranscriptionCancel::new();
        drop(jobs.begin_for(Some("upload-1")));

        assert!(jobs.cancel_upload(Some("upload-1".into())));

        let labels = jobs.begin_for(Some("upload-1"));
        assert!(labels.cancelled_by_user());
        drop(labels);
        assert!(!jobs.begin_for(Some("upload-2")).token().is_cancelled());
    }

    /// A stand-in Polish: waits on a gate that never opens, and stops at
    /// once when its cancellation fires, as the real executors do.
    async fn gated_polish(stopped: std::sync::Arc<std::sync::atomic::AtomicBool>) -> &'static str {
        let cancellation = crate::commands::ai_lifecycle::polish_cancellation();
        tokio::select! {
            () = std::future::pending::<()>() => "polished",
            () = cancellation.cancelled() => {
                stopped.store(true, std::sync::atomic::Ordering::SeqCst);
                "stopped"
            }
        }
    }

    fn cancel_soon(token: &CancellationToken) {
        let token = token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            token.cancel();
        });
    }

    #[tokio::test]
    async fn cancel_stops_a_running_polish_within_a_second_and_keeps_nothing() {
        let token = CancellationToken::new();
        let stopped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        cancel_soon(&token);

        let started = std::time::Instant::now();
        let result = writing_until_cancelled(Some(&token), gated_polish(stopped.clone())).await;

        assert_eq!(result, Err(Cancelled));
        assert!(stopped.load(std::sync::atomic::Ordering::SeqCst));
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
    }

    #[tokio::test]
    async fn a_polish_that_ignores_cancel_is_dropped_after_its_grace() {
        let token = CancellationToken::new();
        cancel_soon(&token);

        let started = std::time::Instant::now();
        let result = writing_until_cancelled(Some(&token), std::future::pending::<()>()).await;

        assert_eq!(result, Err(Cancelled));
        assert!(started.elapsed() < std::time::Duration::from_millis(1500));
    }

    #[tokio::test]
    async fn an_engine_timeout_on_the_token_lets_the_writing_finish() {
        let token = CancellationToken::new();
        token.time_out();

        let result = writing_until_cancelled(Some(&token), async { "written" }).await;

        assert_eq!(result, Ok("written"));
    }

    #[tokio::test]
    async fn dictation_polish_still_runs_after_a_cancelled_file_job() {
        let token = CancellationToken::new();
        cancel_soon(&token);
        let stopped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let _ = writing_until_cancelled(Some(&token), gated_polish(stopped)).await;

        crate::commands::ai_lifecycle::begin_recording(41);
        let dictation = crate::commands::ai_lifecycle::recording_polish(41, async {
            crate::commands::ai_lifecycle::polish_cancellation()
        })
        .await;

        assert!(!dictation.is_cancelled());
        crate::commands::ai_lifecycle::cancel_recording();
    }
}
