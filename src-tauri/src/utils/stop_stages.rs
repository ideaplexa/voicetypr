//! Stop-stage marks for the hidden `stop-probe` CLI. Off unless that CLI armed
//! them, when a mark costs one relaxed load. Marks are times only: never call
//! one from the real-time audio callback (it locks and allocates).
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Instant;

/// A stage boundary on the way from a stop to the paste.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mark {
    /// The recorder thread received the stop.
    StopReceived,
    /// The post-roll ended (or was cut short).
    PostRollDone,
    /// The audio callback acknowledged the drain, or the drain timed out.
    DrainDone,
    /// The WAV writer and the stream tap were joined.
    WriterTapJoined,
    /// The normalizer read and resampled the capture.
    NormalizeRead,
    /// The normalizer applied its gain.
    NormalizeGain,
    /// The normalizer trimmed trailing silence.
    NormalizeTrim,
    /// The engine turn was granted.
    EngineAdmitted,
    ModelLoadStart,
    ModelLoadEnd,
    DecodeStart,
    DecodeEnd,
    LeadingSpaceStart,
    LeadingSpaceDone,
    /// About to write the text to the clipboard.
    ClipboardSettleStart,
    /// The clipboard settle delay after the write ended.
    ClipboardSettleDone,
    /// The settle before the paste keys began.
    SendInputSettleStart,
    /// Every paste key was injected (on the retry when the first try was blocked).
    SendInput,
}

static ARMED: AtomicBool = AtomicBool::new(false);
static MARKS: Mutex<Vec<(Mark, Instant)>> = Mutex::new(Vec::new());

/// Record `mark` now, if the probe armed the marks.
pub(crate) fn mark(mark: Mark) {
    if ARMED.load(Ordering::Acquire) {
        let at = Instant::now();
        MARKS
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push((mark, at));
    }
}

/// Marks are recorded while this lives, starting from none; dropping it
/// stops recording on every path.
pub(crate) struct Armed(());

impl Armed {
    pub(crate) fn new() -> Self {
        MARKS
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clear();
        ARMED.store(true, Ordering::Release);
        Self(())
    }

    /// Stop recording and return the marks in the order they were taken.
    pub(crate) fn finish(self) -> Vec<(Mark, Instant)> {
        ARMED.store(false, Ordering::Release);
        std::mem::take(&mut *MARKS.lock().unwrap_or_else(|poison| poison.into_inner()))
    }
}

impl Drop for Armed {
    fn drop(&mut self) {
        ARMED.store(false, Ordering::Release);
    }
}
