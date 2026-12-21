//! Cross-platform media pause controller.
//!
//! Pauses system media when recording starts and resumes when recording stops.
//! Only resumes if WE paused it (not if user manually paused during recording).

#[cfg(target_os = "macos")]
mod darwin;
#[cfg(target_os = "macos")]
mod now_playing;
#[cfg(test)]
mod tests;
#[cfg(target_os = "windows")]
mod windows;

use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicU32, AtomicU8};

#[cfg(target_os = "macos")]
use darwin::{PendingPause, PAUSE_MECHANISM_NONE};
#[cfg(target_os = "windows")]
use parking_lot::Mutex;

/// Controller for pausing/resuming system media during voice recording.
pub struct MediaPauseController {
    /// Tracks if we paused the media (so we know whether to resume)
    was_playing_before_recording: AtomicBool,

    /// How the current pause was achieved on macOS, so resume inverts the
    /// same mechanism (command vs. media key vs. output mute).
    #[cfg(target_os = "macos")]
    pause_mechanism: AtomicU8,

    /// True when the output device was already muted before we muted it
    /// (never unmute a device the user muted themselves).
    #[cfg(target_os = "macos")]
    was_muted_before_recording: AtomicBool,

    /// In-flight layered pause started at recording begin (macOS only, so
    /// the ~300ms layered logic stays off the `Starting` critical path).
    #[cfg(target_os = "macos")]
    pending_pause: parking_lot::Mutex<Option<PendingPause>>,

    /// The output device we muted (macOS mute layer), so resume unmutes the
    /// same device even if the system default changed mid-recording.
    #[cfg(target_os = "macos")]
    muted_output_device: AtomicU32,

    /// On Windows, track which media session we paused so we only resume the same session.
    #[cfg(target_os = "windows")]
    paused_session_source_app_user_model_id: Mutex<Option<String>>,
}

impl Default for MediaPauseController {
    fn default() -> Self {
        Self::new()
    }
}
impl MediaPauseController {
    pub fn new() -> Self {
        Self {
            was_playing_before_recording: AtomicBool::new(false),
            #[cfg(target_os = "macos")]
            pause_mechanism: AtomicU8::new(PAUSE_MECHANISM_NONE),
            #[cfg(target_os = "macos")]
            was_muted_before_recording: AtomicBool::new(false),
            #[cfg(target_os = "macos")]
            pending_pause: parking_lot::Mutex::new(None),
            #[cfg(target_os = "macos")]
            muted_output_device: AtomicU32::new(0),
            #[cfg(target_os = "windows")]
            paused_session_source_app_user_model_id: Mutex::new(None),
        }
    }

    /// Pause media if currently playing. Call when recording starts.
    /// Returns true if media was paused.
    pub fn pause_if_playing(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.pause_if_playing_macos()
        }

        #[cfg(target_os = "windows")]
        {
            self.pause_if_playing_windows()
        }

        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            log::debug!("Media pause not supported on this platform");
            false
        }
    }

    /// Resume media if we paused it. Call when recording stops.
    /// Returns true if media was resumed.
    #[allow(clippy::needless_return)]
    pub fn resume_if_we_paused(&self) -> bool {
        // Resolve an in-flight pause first (under the lifecycle lock): a
        // very short recording can stop before the pause worker finished,
        // and its outcome must be applied before the decision below. This
        // must happen BEFORE the was_playing swap.
        #[cfg(target_os = "macos")]
        {
            let mut guard = self.pending_pause.lock();
            self.join_pending_pause_locked(&mut guard);
        }

        if self
            .was_playing_before_recording
            .swap(false, Ordering::SeqCst)
        {
            #[cfg(target_os = "macos")]
            {
                self.resume_macos()
            }

            #[cfg(target_os = "windows")]
            {
                return self.resume_windows();
            }

            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            {
                false
            }
        } else {
            false
        }
    }

    /// Reset state without resuming (e.g., if app is closing)
    #[allow(dead_code)]
    pub fn reset(&self) {
        #[cfg(target_os = "macos")]
        {
            let mut guard = self.pending_pause.lock();
            self.join_pending_pause_locked(&mut guard);
        }

        self.was_playing_before_recording
            .store(false, Ordering::SeqCst);

        #[cfg(target_os = "macos")]
        {
            self.pause_mechanism
                .store(PAUSE_MECHANISM_NONE, Ordering::SeqCst);
            self.was_muted_before_recording
                .store(false, Ordering::SeqCst);
        }

        #[cfg(target_os = "windows")]
        {
            *self.paused_session_source_app_user_model_id.lock() = None;
        }
    }
}
