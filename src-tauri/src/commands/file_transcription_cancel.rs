//! Cancel for the Transcribe-a-file dialog. Each file job gets a fresh token
//! of its own, so cancelling it never reaches a dictation's per-take token,
//! and a dictation's cancel never reaches it.
use std::sync::{Arc, Mutex};

use crate::transcription::request::CancellationToken;

/// What the dialog's transcription returns when the user cancelled it.
pub const FILE_TRANSCRIPTION_CANCELLED: &str = "File transcription cancelled";

pub(crate) struct FileTranscriptionCancel {
    current: Mutex<Option<CancellationToken>>,
}

pub(crate) static FILE_TRANSCRIPTION: FileTranscriptionCancel = FileTranscriptionCancel::new();

impl FileTranscriptionCancel {
    pub(crate) const fn new() -> Self {
        Self {
            current: Mutex::new(None),
        }
    }

    /// Starts a file job with a fresh token; the job stops being cancellable
    /// when the returned handle drops.
    pub(crate) fn begin(&self) -> FileJob<'_> {
        let token = CancellationToken::new();
        *self.lock() = Some(token.clone());
        FileJob { owner: self, token }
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

/// The dialog's Cancel while a file is Processing. Local engines stop at
/// their next check; the GPU sidecar is stopped only if it is serving this
/// job, never a dictation.
#[tauri::command]
pub fn cancel_file_transcription(app: tauri::AppHandle) -> bool {
    let Some(token) = FILE_TRANSCRIPTION.cancel() else {
        return false;
    };
    log::info!("File transcription cancel requested");
    #[cfg(target_os = "windows")]
    {
        use tauri::Manager;
        app.state::<crate::whisper::gpu_sidecar::GpuSidecarClient>()
            .abort_request(&token.as_arc());
    }
    #[cfg(not(target_os = "windows"))]
    let _ = (app, token);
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
}
