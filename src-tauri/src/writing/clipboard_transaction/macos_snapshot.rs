//! Bounded, zeroizing macOS `NSPasteboard` snapshot capture.
use std::sync::atomic::{compiler_fence, AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use objc2_app_kit::NSPasteboard;

/// Hard aggregate byte cap for clipboard snapshot reads so screenshots, Office
/// documents, or Figma payloads cannot stall dictation delivery.
pub(super) const SNAPSHOT_MAX_BYTES: usize = 16 * 1024 * 1024;
/// Hard wall-clock budget for snapshotting all clipboard items/representations.
pub(super) const SNAPSHOT_TIME_BUDGET: Duration = Duration::from_millis(50);

/// Overwrite sensitive clipboard bytes using volatile writes so the compiler
/// cannot elide zeroization when a snapshot is dropped.
pub(super) fn zeroize_bytes(bytes: &mut [u8]) {
    for byte in bytes {
        // SAFETY: `byte` is a valid, aligned, mutable reference to an
        // initialized `u8` owned by the slice.
        unsafe {
            std::ptr::write_volatile(byte, 0);
        }
    }
    compiler_fence(Ordering::SeqCst);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ZeroizingBytes(Vec<u8>);

impl ZeroizingBytes {
    pub(super) fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    pub(super) fn as_slice(&self) -> &[u8] {
        &self.0
    }
}

impl From<Vec<u8>> for ZeroizingBytes {
    fn from(bytes: Vec<u8>) -> Self {
        Self::new(bytes)
    }
}

impl Drop for ZeroizingBytes {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.0);
    }
}

pub(super) type Snapshot = Vec<Vec<(String, ZeroizingBytes)>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SnapshotAbort {
    BudgetExceeded,
    TimedOut,
    Unavailable,
}

impl SnapshotAbort {
    pub(super) fn error_message(self) -> &'static str {
        match self {
            Self::BudgetExceeded => {
                "Clipboard exceeds restore size budget; preserving existing clipboard"
            }
            Self::TimedOut => "Clipboard snapshot timed out; preserving existing clipboard",
            Self::Unavailable => "Clipboard snapshot unavailable; preserving existing clipboard",
        }
    }
}

// Materialize every representation of every item before overwriting the board.
// A failed/lazy/unreadable representation or exceeding the byte/time budget
// disqualifies the whole snapshot; RTF, images and file URLs must never be
// silently downgraded to plain text.
pub(super) fn snapshot(board: &NSPasteboard) -> Option<Snapshot> {
    // The first pasteboard read on a loaded CI runner can outlast the real budget.
    let time_budget = if cfg!(test) {
        Duration::from_secs(10)
    } else {
        SNAPSHOT_TIME_BUDGET
    };
    snapshot_with_limits(board, SNAPSHOT_MAX_BYTES, time_budget)
}

pub(super) fn snapshot_with_limits(
    board: &NSPasteboard,
    max_bytes: usize,
    time_budget: Duration,
) -> Option<Snapshot> {
    let cancelled = AtomicBool::new(false);
    snapshot_with_limits_cancel(board, max_bytes, time_budget, &cancelled).ok()
}

pub(super) fn snapshot_with_limits_cancel(
    board: &NSPasteboard,
    max_bytes: usize,
    time_budget: Duration,
    cancelled: &AtomicBool,
) -> Result<Snapshot, SnapshotAbort> {
    if time_budget.is_zero() || cancelled.load(Ordering::Acquire) {
        return Err(SnapshotAbort::TimedOut);
    }
    let started = Instant::now();
    let count = board.changeCount();
    let mut total_bytes: usize = 0;
    let mut result = Vec::new();
    let items = board.pasteboardItems().ok_or(SnapshotAbort::Unavailable)?;
    for item in items.iter() {
        if cancelled.load(Ordering::Acquire) || started.elapsed() > time_budget {
            log::debug!(
                "Clipboard snapshot exceeded {}ms budget; preserving existing clipboard",
                time_budget.as_millis()
            );
            return Err(SnapshotAbort::TimedOut);
        }
        let mut formats = Vec::new();
        for kind in item.types().iter() {
            if cancelled.load(Ordering::Acquire) || started.elapsed() > time_budget {
                log::debug!(
                    "Clipboard snapshot exceeded {}ms budget; preserving existing clipboard",
                    time_budget.as_millis()
                );
                return Err(SnapshotAbort::TimedOut);
            }
            let data = item.dataForType(&kind).ok_or(SnapshotAbort::Unavailable)?;
            let next_total = total_bytes.saturating_add(data.len());
            if next_total > max_bytes {
                log::debug!(
                    "Clipboard snapshot exceeded {} byte cap; preserving existing clipboard",
                    max_bytes
                );
                return Err(SnapshotAbort::BudgetExceeded);
            }
            total_bytes = next_total;
            formats.push((kind.to_string(), ZeroizingBytes::new(data.to_vec())));
        }
        if formats.is_empty() {
            return Err(SnapshotAbort::Unavailable);
        }
        result.push(formats);
    }
    if board.changeCount() == count {
        Ok(result)
    } else {
        Err(SnapshotAbort::Unavailable)
    }
}

/// Run a potentially blocking clipboard snapshot on a dedicated helper thread
/// bounded strictly by `time_budget`. If a slow provider blocks inside
/// `dataForType`, the caller returns `Err(SnapshotAbort::TimedOut)` at the
/// deadline and any late result drops and zeroizes cleanly.
pub(super) fn snapshot_with_runner<T: Send + 'static>(
    time_budget: Duration,
    work: impl FnOnce(Arc<AtomicBool>, Duration) -> Result<T, SnapshotAbort> + Send + 'static,
) -> Result<T, SnapshotAbort> {
    if time_budget.is_zero() {
        return Err(SnapshotAbort::TimedOut);
    }
    let cancelled = Arc::new(AtomicBool::new(false));
    let worker_cancelled = Arc::clone(&cancelled);
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let spawned = thread::Builder::new()
        .name("clipboard-snapshot".into())
        .spawn(move || {
            let result = work(worker_cancelled, time_budget);
            let _ = tx.try_send(result);
        });
    if spawned.is_err() {
        return Err(SnapshotAbort::Unavailable);
    }
    match rx.recv_timeout(time_budget) {
        Ok(result) => result,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            cancelled.store(true, Ordering::SeqCst);
            Err(SnapshotAbort::TimedOut)
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(SnapshotAbort::Unavailable),
    }
}

pub(super) fn snapshot_general_bounded(
    max_bytes: usize,
    time_budget: Duration,
) -> Result<(isize, Snapshot), SnapshotAbort> {
    snapshot_with_runner(time_budget, move |cancelled, budget| {
        objc2::rc::autoreleasepool(|_| {
            let board = NSPasteboard::generalPasteboard();
            let before = board.changeCount();
            snapshot_with_limits_cancel(&board, max_bytes, budget, &cancelled)
                .map(|snap| (before, snap))
        })
    })
}
