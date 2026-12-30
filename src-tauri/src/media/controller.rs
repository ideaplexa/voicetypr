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

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicU32, AtomicU8};

#[cfg(target_os = "macos")]
use darwin::{PendingPause, PAUSE_MECHANISM_NONE};
#[cfg(not(target_os = "macos"))]
use parking_lot::Mutex;

/// Controller for pausing/resuming system media during voice recording.
pub struct MediaPauseController {
    /// Tracks if we paused the media (so we know whether to resume)
    was_playing_before_recording: AtomicBool,

    /// Monotonically incremented on every pause/reset/exit so an offloaded
    /// stop-path resume can never undo a subsequent recording's pause.
    epoch: AtomicU64,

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

    /// Serializes pause/resume/reset lifecycle operations on non-macOS targets
    /// (macOS uses `pending_pause` for the same critical section).
    #[cfg(not(target_os = "macos"))]
    lifecycle_lock: Mutex<()>,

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
            epoch: AtomicU64::new(0),
            #[cfg(target_os = "macos")]
            pause_mechanism: AtomicU8::new(PAUSE_MECHANISM_NONE),
            #[cfg(target_os = "macos")]
            was_muted_before_recording: AtomicBool::new(false),
            #[cfg(target_os = "macos")]
            pending_pause: parking_lot::Mutex::new(None),
            #[cfg(target_os = "macos")]
            muted_output_device: AtomicU32::new(0),
            #[cfg(not(target_os = "macos"))]
            lifecycle_lock: Mutex::new(()),
            #[cfg(target_os = "windows")]
            paused_session_source_app_user_model_id: Mutex::new(None),
        }
    }

    /// Current pause lifecycle epoch, captured on the stop path before
    /// offloading `resume_if_we_paused_at` to `spawn_blocking`.
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }

    /// Cheap lock-free/try-lock check for whether there is a paused session or
    /// an in-flight pause worker that needs to be resumed on stop.
    pub fn has_pending_or_active_pause(&self) -> bool {
        if self.was_playing_before_recording.load(Ordering::SeqCst) {
            return true;
        }
        #[cfg(target_os = "macos")]
        {
            self.pending_pause
                .try_lock()
                .is_none_or(|guard| guard.is_some())
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    /// Decide whether a back-to-back dictation on Windows should carry forward
    /// an already-owned paused session rather than re-probing and wiping it.
    #[cfg(any(target_os = "windows", test))]
    pub(super) fn should_carry_forward_owned_pause(was_playing: bool, has_session: bool) -> bool {
        was_playing && has_session
    }

    /// Pause media if currently playing. Call when recording starts.
    /// Returns true if media was paused.
    pub fn pause_if_playing(&self) -> bool {
        // Advance epoch before acquiring the lifecycle lock so any in-flight
        // async resume from a previous take yields immediately.
        self.epoch.fetch_add(1, Ordering::SeqCst);

        #[cfg(target_os = "macos")]
        {
            self.pause_if_playing_macos()
        }

        #[cfg(target_os = "windows")]
        {
            let _guard = self.lifecycle_lock.lock();
            if Self::should_carry_forward_owned_pause(
                self.was_playing_before_recording.load(Ordering::SeqCst),
                self.paused_session_source_app_user_model_id
                    .lock()
                    .is_some(),
            ) {
                log::debug!("Media already paused by previous recording; keeping it paused");
                return true;
            }
            self.pause_if_playing_windows()
        }

        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let _guard = self.lifecycle_lock.lock();
            log::debug!("Media pause not supported on this platform");
            false
        }
    }

    /// Resume media if we paused it. Call when recording stops.
    /// Returns true if media was resumed.
    pub fn resume_if_we_paused(&self) -> bool {
        self.resume_if_we_paused_inner(None)
    }

    /// Resume media only if no newer pause/reset has started since `expected_epoch`.
    /// Safe to run off-thread via `tokio::task::spawn_blocking`.
    pub fn resume_if_we_paused_at(&self, expected_epoch: u64) -> bool {
        self.resume_if_we_paused_inner(Some(expected_epoch))
    }

    pub(super) fn epoch_superseded(&self, expected_epoch: Option<u64>) -> bool {
        expected_epoch.is_some_and(|expected| self.epoch.load(Ordering::SeqCst) != expected)
    }

    #[allow(clippy::needless_return)]
    fn resume_if_we_paused_inner(&self, expected_epoch: Option<u64>) -> bool {
        if self.epoch_superseded(expected_epoch) {
            return false;
        }

        #[cfg(target_os = "macos")]
        {
            // Hold the lifecycle lock across pending-pause join, flag swap, and
            // resume so a concurrent start/exit can never interleave mid-resume.
            let mut guard = self.pending_pause.lock();
            if self.epoch_superseded(expected_epoch) {
                return false;
            }
            self.join_pending_pause_locked(&mut guard);
            if self.epoch_superseded(expected_epoch) {
                return false;
            }
            if self
                .was_playing_before_recording
                .swap(false, Ordering::SeqCst)
            {
                self.resume_macos_locked(expected_epoch)
            } else {
                false
            }
        }

        #[cfg(not(target_os = "macos"))]
        {
            let _guard = self.lifecycle_lock.lock();
            if self.epoch_superseded(expected_epoch) {
                return false;
            }
            if self
                .was_playing_before_recording
                .swap(false, Ordering::SeqCst)
            {
                #[cfg(target_os = "windows")]
                {
                    return self.resume_windows();
                }

                #[cfg(not(target_os = "windows"))]
                {
                    false
                }
            } else {
                false
            }
        }
    }

    /// Reset state without resuming (e.g., if app is closing)
    #[allow(dead_code)]
    pub fn reset(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);

        #[cfg(target_os = "macos")]
        {
            let mut guard = self.pending_pause.lock();
            self.join_pending_pause_locked(&mut guard);
            self.was_playing_before_recording
                .store(false, Ordering::SeqCst);
            self.pause_mechanism
                .store(PAUSE_MECHANISM_NONE, Ordering::SeqCst);
            self.was_muted_before_recording
                .store(false, Ordering::SeqCst);
        }

        #[cfg(not(target_os = "macos"))]
        {
            let _guard = self.lifecycle_lock.lock();
            self.was_playing_before_recording
                .store(false, Ordering::SeqCst);
            #[cfg(target_os = "windows")]
            {
                *self.paused_session_source_app_user_model_id.lock() = None;
            }
        }
    }
}
