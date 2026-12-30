#[cfg(test)]
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSPasteboard, NSPasteboardItem, NSPasteboardWriting};
use objc2_foundation::{ns_string, NSArray, NSData, NSString};

#[path = "macos_snapshot.rs"]
mod snapshot_io;
use snapshot_io::{
    snapshot, snapshot_general_bounded, Snapshot, SnapshotAbort, SNAPSHOT_MAX_BYTES,
    SNAPSHOT_TIME_BUDGET,
};
#[cfg(test)]
use snapshot_io::{snapshot_with_limits, snapshot_with_runner, zeroize_bytes};

// Explicit fallback policy: a provider read cannot identify the destination,
// and a lazy promise loses its data if Voicetypr crashes before the first read.
// Keep eager data and today's timer; do not describe this as a read receipt.
const RESTORE_DELAY: Duration = Duration::from_millis(500);

struct Pending {
    generation: u64,
    change_count: isize,
    original: Option<Arc<Snapshot>>,
    dispatched: Option<Instant>,
    rollback_attempts: u8,
}

#[derive(Default)]
struct Transactions {
    generation: u64,
    pending: Option<Pending>,
}

static TRANSACTIONS: Mutex<Transactions> = Mutex::new(Transactions {
    generation: 0,
    pending: None,
});

fn restore(board: &NSPasteboard, original: &Snapshot, owned: isize) -> bool {
    restore_owned(board, original, owned, 1)
}

fn restore_owned(
    board: &NSPasteboard,
    original: &Snapshot,
    mut owned: isize,
    attempts: u8,
) -> bool {
    // Prepare objects before the final OS ownership check. NSPasteboard has no
    // compare-and-swap operation; keep the check/write gap as small as possible.
    let mut items = Vec::with_capacity(original.len());
    for formats in original {
        let item = NSPasteboardItem::new();
        for (kind, bytes) in formats {
            if !item.setData_forType(
                &NSData::with_bytes(bytes.as_slice()),
                &NSString::from_str(kind),
            ) {
                return false;
            }
        }
        items.push(item);
    }
    let objects: Vec<_> = items
        .iter()
        .map(|item| ProtocolObject::<dyn NSPasteboardWriting>::from_ref(&**item))
        .collect();
    let objects = NSArray::from_slice(&objects);
    for _ in 0..attempts {
        if board.changeCount() != owned {
            return false;
        }
        owned = board.clearContents();
        // Also fail closed if another writer won immediately after clearContents.
        if board.changeCount() != owned {
            return false;
        }
        if original.is_empty() || board.writeObjects(&objects) {
            return true;
        }
    }
    false
}

/// Capture a read-only pasteboard snapshot outside `TRANSACTIONS` unless `keep`
/// is true or we already own `before` from a rapid back-to-back take.
/// When `keep == false` and the snapshot exceeds the byte cap or 50 ms budget,
/// returns `Err` so the caller preserves the user's clipboard untouched.
fn prepare_snapshot_unlocked(
    board: &NSPasteboard,
    keep: bool,
) -> Result<(isize, Option<Arc<Snapshot>>), String> {
    let before = board.changeCount();
    if keep {
        return Ok((before, None));
    }
    if let Some(carried) = TRANSACTIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .carried_original(before)
    {
        return Ok((before, Some(carried)));
    }
    // Read-only snapshot runs OUTSIDE `TRANSACTIONS` on a deadline-bounded
    // worker so slow providers cannot block `owns`/`finish`/`abandon` or stall
    // dictation past 50 ms.
    let (snap_before, captured) =
        snapshot_general_bounded(SNAPSHOT_MAX_BYTES, SNAPSHOT_TIME_BUDGET)
            .map_err(|abort| abort.error_message().to_string())?;
    if snap_before != before {
        return Err("Clipboard changed before delivery; try again".into());
    }
    Ok((before, Some(Arc::new(captured))))
}

impl Transactions {
    fn carried_original(&self, before: isize) -> Option<Arc<Snapshot>> {
        self.pending
            .as_ref()
            .filter(|p| p.change_count == before)
            .and_then(|p| p.original.clone())
    }

    fn begin(&mut self, board: &NSPasteboard, text: &str, keep: bool) -> Result<u64, String> {
        self.begin_if_current(board, text, keep, None, || true)
    }

    fn begin_if_current(
        &mut self,
        board: &NSPasteboard,
        text: &str,
        keep: bool,
        retry: Option<&dyn Fn() -> Result<(), String>>,
        seal: impl FnOnce() -> bool,
    ) -> Result<u64, String> {
        let before = board.changeCount();
        let original = if keep {
            None
        } else if let Some(carried) = self.carried_original(before) {
            Some(carried)
        } else {
            snapshot(board).map(Arc::new)
        };
        self.commit_begin(board, text, keep, before, original, retry, seal)
    }

    #[allow(clippy::too_many_arguments)]
    fn commit_begin(
        &mut self,
        board: &NSPasteboard,
        text: &str,
        keep: bool,
        before: isize,
        original: Option<Arc<Snapshot>>,
        retry: Option<&dyn Fn() -> Result<(), String>>,
        seal: impl FnOnce() -> bool,
    ) -> Result<u64, String> {
        let original = if keep {
            None
        } else {
            self.carried_original(before).or(original)
        };
        let item = NSPasteboardItem::new();
        if !item.setString_forType(
            &NSString::from_str(text),
            ns_string!("public.utf8-plain-text"),
        ) {
            return Err("Clipboard text unavailable".into());
        }
        if !keep {
            // Mark transient dictation writes so clipboard history managers
            // (Raycast, Alfred, Maccy, Paste, etc.) do not permanently record
            // temporary paste payloads.
            let empty = NSData::new();
            let _ = item.setData_forType(&empty, ns_string!("org.nspasteboard.TransientType"));
            let _ = item.setData_forType(&empty, ns_string!("org.nspasteboard.AutoGeneratedType"));
        }
        // Snapshotting may invoke another app's slow provider. Never overwrite
        // a new copy that arrived during that operation, and never overwrite
        // the user's clipboard when `keep == false` without a restorable
        // snapshot (budget exhaustion, timeout, or unreadable provider).
        if let Some(current) = retry {
            current()?;
        }
        if !keep && original.is_none() {
            return Err(SnapshotAbort::Unavailable.error_message().into());
        }
        if board.changeCount() != before {
            return Err("Clipboard changed before delivery; try again".into());
        }
        // A held take can still be discarded during native preparation.
        // Seal only after the writer is ready and before changing ownership.
        if !seal() {
            return Err("Copy cancelled".into());
        }
        self.generation = self.generation.wrapping_add(1);
        self.pending = None;
        let rollback_attempts = if retry.is_some() { 2 } else { 1 };
        let owned = board.clearContents();
        if board.changeCount() != owned
            || !board.writeObjects(&NSArray::from_slice(&[ProtocolObject::<
                dyn NSPasteboardWriting,
            >::from_ref(&*item)]))
            || board.changeCount() != owned
        {
            if let Some(original) = &original {
                restore_owned(board, original, owned, rollback_attempts);
            }
            return Err("Clipboard copy failed or ownership changed".into());
        }
        self.pending = Some(Pending {
            generation: self.generation,
            change_count: owned,
            original,
            dispatched: None,
            rollback_attempts,
        });
        Ok(self.generation)
    }

    fn owns(&self, board: &NSPasteboard, generation: u64) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|p| p.generation == generation && p.change_count == board.changeCount())
    }

    fn finish(&mut self, generation: u64, pasted: bool) -> bool {
        let Some(pending) = self.pending.as_mut().filter(|p| p.generation == generation) else {
            return false;
        };
        if !pasted {
            // Failed, protected-field and clipboard-only delivery must remain
            // available for manual paste, including after the process exits.
            pending.original = None;
            return false;
        }
        pending.dispatched = Some(Instant::now());
        pending.original.is_some()
    }

    /// A take held at the paste boundary pasted nothing: its original comes
    /// back at once, unless someone copied since.
    fn abandon(&mut self, board: &NSPasteboard, generation: u64) -> bool {
        let Some(pending) = self.pending.take_if(|p| p.generation == generation) else {
            return false;
        };
        pending.original.as_ref().is_some_and(|original| {
            restore_owned(
                board,
                original,
                pending.change_count,
                pending.rollback_attempts,
            )
        })
    }

    fn poll(&mut self, board: &NSPasteboard, generation: u64, now: Instant) -> &'static str {
        let Some(pending) = self.pending.as_ref().filter(|p| p.generation == generation) else {
            return "superseded";
        };
        if board.changeCount() != pending.change_count {
            self.pending = None;
            return "ownership_lost";
        }
        let Some(dispatched) = pending.dispatched else {
            return "left_in_clipboard";
        };
        if now.saturating_duration_since(dispatched) < RESTORE_DELAY {
            return "waiting";
        }
        let restored = pending
            .original
            .as_ref()
            .is_some_and(|original| restore(board, original, pending.change_count));
        self.pending = None;
        if restored {
            "restored"
        } else {
            "left_in_clipboard"
        }
    }
}

pub(crate) fn begin(text: &str, keep: bool) -> Result<u64, String> {
    objc2::rc::autoreleasepool(|_| {
        let board = NSPasteboard::generalPasteboard();
        let (before, original) = prepare_snapshot_unlocked(&board, keep)?;
        TRANSACTIONS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .commit_begin(&board, text, keep, before, original, None, || true)
    })
}

pub(crate) fn begin_retry(
    text: &str,
    current: &dyn Fn() -> Result<(), String>,
) -> Result<u64, String> {
    objc2::rc::autoreleasepool(|_| {
        let board = NSPasteboard::generalPasteboard();
        let (before, original) = prepare_snapshot_unlocked(&board, false)?;
        TRANSACTIONS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .commit_begin(&board, text, false, before, original, Some(current), || {
                true
            })
    })
}

pub(crate) fn owns(generation: u64) -> bool {
    objc2::rc::autoreleasepool(|_| {
        TRANSACTIONS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .owns(&NSPasteboard::generalPasteboard(), generation)
    })
}

pub(crate) fn try_copy_held(text: &str, seal: impl FnOnce() -> bool) -> bool {
    objc2::rc::autoreleasepool(|_| {
        let Ok(mut transactions) = TRANSACTIONS.try_lock() else {
            return false;
        };
        if transactions
            .pending
            .as_ref()
            .is_some_and(|p| p.dispatched.is_some() && p.original.is_some())
        {
            return false;
        }
        let board = NSPasteboard::generalPasteboard();
        let Ok(generation) = transactions.begin_if_current(&board, text, true, None, seal) else {
            return false;
        };
        transactions.finish(generation, false);
        true
    })
}

pub(crate) fn finish(generation: u64, pasted: bool) {
    if !TRANSACTIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .finish(generation, pasted)
    {
        return;
    }
    // Failure to spawn leaves eager transcript data, not an immediate restore.
    let restore = crate::commands::updater::UpdateBlocker::begin();
    let _ = thread::Builder::new()
        .name("clipboard-restore".into())
        .spawn(move || {
            let _restore = restore;
            thread::sleep(RESTORE_DELAY);
            objc2::rc::autoreleasepool(|_| {
                TRANSACTIONS.lock().unwrap_or_else(|e| e.into_inner()).poll(
                    &NSPasteboard::generalPasteboard(),
                    generation,
                    Instant::now(),
                );
            });
        });
}

pub(crate) fn abandon(generation: u64) {
    objc2::rc::autoreleasepool(|_| {
        TRANSACTIONS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .abandon(&NSPasteboard::generalPasteboard(), generation);
    });
}

/// Uses real native pasteboard data on a private board, not the user's clipboard.
/// A fixture read is not evidence that an arbitrary application inserted text.
pub(crate) fn verify_slow_reader() -> Result<serde_json::Value, &'static str> {
    objc2::rc::autoreleasepool(|_| {
        let board = NSPasteboard::pasteboardWithUniqueName();
        let result = verify_board(&board);
        // SAFETY: This private named pasteboard is owned exclusively by us.
        unsafe {
            let _: () = objc2::msg_send![&*board, releaseGlobally];
        }
        result
    })
}

fn verify_board(board: &NSPasteboard) -> Result<serde_json::Value, &'static str> {
    let original = vec![vec![
        ("public.rtf".into(), b"{\\rtf1 fixture}".to_vec().into()),
        ("public.png".into(), vec![137, 80, 78, 71].into()),
    ]];
    if !restore(board, &original, board.changeCount()) {
        return Err("fixture_setup_failed");
    }
    let before = snapshot(board).ok_or("fixture_snapshot_failed")?;
    let mut transactions = Transactions::default();
    let generation = transactions
        .begin(board, "controlled-fixture", false)
        .map_err(|_| "fixture_publish_failed")?;
    transactions.finish(generation, true);
    thread::sleep(Duration::from_millis(250));
    let received = read_fixture(board);
    thread::sleep(RESTORE_DELAY);
    let outcome = transactions.poll(board, generation, Instant::now());
    let restored = snapshot(board).is_some_and(|s| s == before);

    let stale = transactions
        .begin(board, "controlled-fixture", false)
        .map_err(|_| "fixture_publish_failed")?;
    transactions.finish(stale, true);
    let latest = transactions
        .begin(board, "controlled-fixture", false)
        .map_err(|_| "fixture_publish_failed")?;
    transactions.finish(latest, true);
    let superseded =
        transactions.poll(board, stale, Instant::now() + RESTORE_DELAY) == "superseded";
    let carried = transactions.poll(board, latest, Instant::now() + RESTORE_DELAY) == "restored"
        && snapshot(board).is_some_and(|s| s == before);

    let copied = transactions
        .begin(board, "controlled-fixture", false)
        .map_err(|_| "fixture_publish_failed")?;
    transactions.finish(copied, true);
    // A real same-text user copy increments the OS token; text equality must
    // never authorize restoration over that newer copy.
    let copy = vec![vec![(
        "public.utf8-plain-text".into(),
        b"controlled-fixture".to_vec().into(),
    )]];
    restore(board, &copy, board.changeCount());
    let protected_copy = transactions.poll(board, copied, Instant::now() + RESTORE_DELAY)
        == "ownership_lost"
        && read_fixture(board);
    Ok(serde_json::json!({
        "platform": "macos", "fixture": "slow-reader", "policy": "eager_timer_fallback",
        "reader_delay_ms": 250, "restore_delay_ms": 500, "receipt_supported": false,
        "reader_received_transcript": received, "outcome": outcome,
        "all_original_formats_restored": restored, "superseded_take_skipped": superseded,
        "rapid_takes_preserved_original": carried, "same_text_copy_protected": protected_copy,
        "passed": received && outcome == "restored" && restored && superseded && carried && protected_copy,
        "readers_slower_than_restore_delay_supported": false, "target_insertion_verified": false
    }))
}

fn read_fixture(board: &NSPasteboard) -> bool {
    board
        .stringForType(ns_string!("public.utf8-plain-text"))
        .is_some_and(|s| s.to_string() == "controlled-fixture")
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
