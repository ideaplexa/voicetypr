//! Existing Windows/Linux restoration policy (macOS uses receipt transactions).
use super::*;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

#[cfg(target_os = "windows")]
pub(super) fn sequence() -> u32 {
    unsafe { windows::Win32::System::DataExchange::GetClipboardSequenceNumber() }
}

/// In-flight clipboard restoration state, guarded by [`CLIPBOARD_GUARD`].
///
/// `transcript` is what we last placed on the clipboard; `original` is the
/// user's clipboard content to restore once the transcript is no longer needed.
impl std::fmt::Debug for PendingClipboardRestore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PendingClipboardRestore { redacted }")
    }
}
#[derive(Clone, PartialEq, Eq)]
pub(super) struct PendingClipboardRestore {
    /// Monotonic id of the insertion that scheduled this restore; the restore
    /// only acts on its own generation, so a newer insertion cancels it.
    pub(super) generation: u64,
    pub(super) sequence: Option<u32>,
    pub(super) transcript: String,
    pub(super) original: String,
}

/// Serializes the insertion (capture -> set -> paste -> record) sequence against
/// the deferred restore, and carries the pending restore between them. A single
/// global lock is correct here because `INSERTION` already prevents
/// concurrent insertions; only the background restore contends.
pub(super) static CLIPBOARD_GUARD: Mutex<Option<PendingClipboardRestore>> = Mutex::new(None);

/// Monotonic insertion id. Each insertion takes the next value so its deferred
/// restore can detect when a newer insertion has superseded it.
pub(super) static CLIPBOARD_GENERATION: AtomicU64 = AtomicU64::new(0);

/// The latest scheduled restore, so a process about to exit can let it run.
static RESTORE_THREAD: Mutex<Option<thread::JoinHandle<()>>> = Mutex::new(None);

/// Decide which ORIGINAL clipboard text an insertion must eventually restore.
///
/// If the clipboard currently holds a transcript from a prior, not-yet-restored
/// dictation, carry that dictation's original forward (so back-to-back
/// dictations restore the user's real clipboard, never an intermediate
/// transcript). Returns `None` when there is nothing safe to restore (a
/// non-text or unreadable clipboard without a matching OS token).
pub(super) fn resolve_original_to_restore(
    pending: &Option<PendingClipboardRestore>,
    current_clipboard: Option<&str>,
) -> Option<String> {
    match (pending, current_clipboard) {
        (Some(p), Some(current)) if p.transcript == current => Some(p.original.clone()),
        (Some(p), None) if p.sequence.is_some_and(|id| id != 0) => Some(p.original.clone()),
        (_, current) => current.map(str::to_owned),
    }
}

/// What a deferred restore timer should do with the pending state.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum DeferredRestore {
    /// Clipboard still holds our transcript: restore this original, then clear.
    Restore(String),
    /// Our entry, but the clipboard changed (or is non-text): clear it, no restore.
    ClearPending,
    /// Not our entry (a newer insertion owns it) or nothing pending: leave it.
    Skip,
}

/// Decide what the deferred restore timer for `generation` should do.
pub(super) fn deferred_restore_action(
    pending: &Option<PendingClipboardRestore>,
    current_clipboard: Option<&str>,
    generation: u64,
) -> DeferredRestore {
    let Some(pending) = pending.as_ref() else {
        return DeferredRestore::Skip;
    };
    // A newer insertion owns the pending entry; this stale timer must not touch it.
    if pending.generation != generation {
        return DeferredRestore::Skip;
    }
    match current_clipboard {
        Some(current) if current == pending.transcript => {
            DeferredRestore::Restore(pending.original.clone())
        }
        _ => DeferredRestore::ClearPending,
    }
}

fn restore_pending(
    pending: &mut Option<PendingClipboardRestore>,
    generation: u64,
    mut clipboard: Option<impl ClipboardOps>,
) {
    let Some(entry) = pending.as_ref().filter(|p| p.generation == generation) else {
        return;
    };
    if let Some(clipboard) = clipboard.as_mut() {
        for _ in 0..2 {
            let current = clipboard.get_text().ok();
            let action = deferred_restore_action(pending, current.as_deref(), generation);
            if clipboard.sequence() != entry.sequence {
                *pending = None;
                return;
            }
            match action {
                DeferredRestore::Restore(original) => {
                    if clipboard
                        .replace_if_unchanged(entry.sequence, Some(&original))
                        .is_err()
                    {
                        continue;
                    }
                }
                DeferredRestore::ClearPending if current.is_none() => continue,
                DeferredRestore::ClearPending => {}
                DeferredRestore::Skip => return,
            }
            *pending = None;
            return;
        }
    }
    if entry.sequence.is_none() {
        *pending = None;
    }
}

pub(super) fn spawn_deferred_clipboard_restore(generation: u64) {
    let restore = crate::commands::updater::UpdateBlocker::begin_clipboard();
    let spawned = thread::Builder::new()
        .name("clipboard-restore".into())
        .spawn(move || {
            let _restore = restore;
            thread::sleep(CLIPBOARD_RESTORE_DELAY);

            let mut pending = CLIPBOARD_GUARD
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());

            restore_pending(&mut pending, generation, Clipboard::new().ok());
        });
    match spawned {
        Ok(handle) => {
            *RESTORE_THREAD
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()) = Some(handle);
        }
        Err(e) => log::debug!("Failed to spawn clipboard-restore thread: {}", e),
    }
}

#[cfg(target_os = "windows")]
fn retry_sequence() -> Option<u32> {
    let value = sequence();
    (value != 0).then_some(value)
}

#[cfg(not(target_os = "windows"))]
fn retry_sequence() -> Option<u32> {
    None
}

fn empty_clipboard() -> bool {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::{
            Foundation::{GetLastError, SetLastError, ERROR_SUCCESS},
            System::DataExchange::CountClipboardFormats,
        };
        unsafe {
            SetLastError(ERROR_SUCCESS);
            CountClipboardFormats() == 0 && GetLastError() == ERROR_SUCCESS
        }
    }
    #[cfg(not(target_os = "windows"))]
    false
}

fn replace(
    clipboard: &mut Clipboard,
    expected: Option<u32>,
    text: &str,
    current: &dyn Fn() -> Result<(), String>,
) -> Result<(), String> {
    let writer = clipboard.set();
    current()?;
    if expected.is_some() && retry_sequence() != expected {
        return Err("Clipboard changed before write".into());
    }
    writer
        .text(text)
        .map_err(|_| "Clipboard write failed".into())
}

pub(super) fn insert_retry(
    text: &str,
    keep: bool,
    current: &dyn Fn() -> Result<(), String>,
    receipt: &RetryPaste,
    dispatch: impl FnOnce(
        &dyn Fn() -> bool,
        &dyn Fn() -> bool,
    ) -> Result<Result<PasteOutcome, HeldReason>, String>,
) -> Result<Result<PasteOutcome, HeldReason>, String> {
    let mut pending = CLIPBOARD_GUARD.lock().unwrap_or_else(|e| e.into_inner());
    let mut clipboard = Clipboard::new().map_err(|_| "Clipboard unavailable")?;
    let before = retry_sequence().ok_or("Clipboard ownership unavailable")?;
    let previous = match clipboard.get_text() {
        Ok(text) => Some(text),
        Err(_) if empty_clipboard() => None,
        Err(_) => return Err("Clipboard snapshot unavailable".into()),
    };
    if pending
        .as_ref()
        .and_then(|p| p.sequence)
        .is_some_and(|seq| seq != before)
    {
        *pending = None;
    }
    let original = resolve_original_to_restore(&pending, previous.as_deref());
    replace(&mut clipboard, Some(before), text, current)?;
    *pending = None;
    let owned = retry_sequence()
        .filter(|seq| *seq != before)
        .ok_or("Clipboard ownership unavailable")?;
    let clipboard = std::cell::RefCell::new(clipboard);
    let owns = || {
        retry_sequence() == Some(owned)
            && clipboard
                .borrow_mut()
                .get_text()
                .is_ok_and(|value| value == text)
            && retry_sequence() == Some(owned)
    };
    let result = dispatch(&owns, &|| retry_sequence() == Some(owned));
    if receipt.may_have_posted() && original.is_none() && !keep {
        // An empty clipboard has no text to put in the deferred restore slot.
        // Keep ownership serialized through the same grace period, then clear only our write.
        thread::sleep(CLIPBOARD_RESTORE_DELAY);
        if owns() {
            let mut board = clipboard.borrow_mut();
            let clear = board.clear_with();
            if retry_sequence() == Some(owned) {
                let _ = clear.default();
            }
        }
    } else if receipt.may_have_posted() {
        if let Some(original) = original.filter(|_| !keep) {
            let generation = CLIPBOARD_GENERATION
                .fetch_add(1, Ordering::SeqCst)
                .wrapping_add(1);
            *pending = Some(PendingClipboardRestore {
                generation,
                transcript: text.into(),
                original,
                sequence: Some(owned),
            });
            drop(pending);
            spawn_deferred_clipboard_restore(generation);
        }
    } else if !matches!(result, Ok(Ok(_))) {
        for _ in 0..2 {
            if retry_sequence() != Some(owned) {
                break;
            }
            if !owns() {
                continue;
            }
            let mut clipboard = clipboard.borrow_mut();
            if let Some(original) = &original {
                if replace(&mut clipboard, Some(owned), original, &|| Ok(())).is_ok() {
                    break;
                }
            } else {
                let clear = clipboard.clear_with();
                if retry_sequence() != Some(owned) || clear.default().is_ok() {
                    break;
                }
            }
        }
    }
    result
}

/// Block until the latest scheduled restore has run. Exiting before it would
/// cancel it and leave the transcript on the clipboard. Only a superseded
/// restore, which does nothing, can still be running afterwards.
pub(super) fn wait_for_restore() {
    let handle = RESTORE_THREAD
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .take();
    if let Some(handle) = handle {
        let _ = handle.join();
    }
}

pub(super) fn insert(
    mut clipboard: Clipboard,
    mut paste: impl FnMut() -> Result<PasteOutcome, HeldReason>,
    text: String,
    keep_transcription_in_clipboard: bool,
    current: impl Fn() -> Result<(), String>,
    commit: &dyn Fn() -> Commit,
    (owner, may_have_posted): (&std::cell::Cell<Option<u32>>, &std::cell::Cell<bool>),
) -> Result<Result<PasteOutcome, HeldReason>, String> {
    let mut sleep = thread::sleep;

    // Serialize capture -> set -> paste -> record against the deferred restore so
    // a stale restore can never clobber this (or a newer) insertion's clipboard.
    let mut guard = CLIPBOARD_GUARD
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());

    // This insertion's generation; the deferred restore only acts on its own
    // generation, so a newer insertion (which bumps this) cancels older timers.
    let generation = CLIPBOARD_GENERATION
        .fetch_add(1, Ordering::SeqCst)
        .wrapping_add(1);

    // Decide which ORIGINAL we must eventually restore, carrying it forward when
    // the clipboard still holds a transcript from a prior, not-yet-restored
    // dictation (so rapid dictations restore the user's real clipboard).
    let before = clipboard.sequence();
    if guard.as_ref().is_some_and(|p| p.sequence != before) {
        *guard = None;
    }
    let previous = clipboard.get_text().or_else(|_| clipboard.get_text()).ok();
    let original_to_restore = resolve_original_to_restore(&guard, previous.as_deref());

    if before == Some(0) || clipboard.sequence() != before {
        return Err("Clipboard changed before delivery; try again".into());
    }
    let result = run_committed_insertion(
        &mut clipboard,
        &mut paste,
        &mut sleep,
        &text,
        &current,
        commit,
        ClipboardWrite {
            before,
            original: original_to_restore.as_deref(),
            sequence: owner,
            may_have_posted,
        },
    );
    if result.is_err() && owner.get().is_none() {
        return result;
    }
    if matches!(
        result,
        Ok(Ok(
            PasteOutcome::LeftInClipboard | PasteOutcome::NoPermission
        ))
    ) && clipboard.sequence() != owner.get()
    {
        *guard = None;
        return Err("Clipboard changed before paste".into());
    }
    let pasted = matches!(result, Ok(Ok(PasteOutcome::Pasted)))
        || (!matches!(result, Ok(Ok(_))) && may_have_posted.get());
    let rollback_failed = !may_have_posted.get()
        && !matches!(result, Ok(Ok(_)))
        && owner.get().is_some_and(|id| id != 0)
        && clipboard.sequence() == owner.get();
    *guard = original_to_restore
        .filter(|_| (pasted && !keep_transcription_in_clipboard) || rollback_failed)
        .map(|original| PendingClipboardRestore {
            generation,
            sequence: owner.get(),
            transcript: text,
            original,
        });
    let schedule_restore = pasted && guard.is_some();
    drop(guard);
    if schedule_restore {
        spawn_deferred_clipboard_restore(generation);
    }
    result
}

#[cfg(test)]
// --- resolve_original_to_restore (which ORIGINAL to eventually restore) ---
#[cfg(not(target_os = "macos"))]
mod legacy_restore_tests {
    use super::*;

    #[test]
    fn failed_restore_carries_the_original_only_while_the_write_is_still_owned() {
        struct LockedClipboard {
            sequence: u32,
            copied: bool,
        }
        impl ClipboardOps for LockedClipboard {
            fn sequence(&self) -> Option<u32> {
                Some(self.sequence)
            }
            fn get_text(&mut self) -> Result<String, String> {
                Ok("same".into())
            }
            fn set_text(&mut self, _: &str) -> Result<(), String> {
                assert_eq!(self.sequence, 1, "retried over a newer copy");
                if self.copied {
                    self.sequence += 1;
                }
                Err("locked".into())
            }
            fn clear(&mut self) -> Result<(), String> {
                panic!("never clear the clipboard on a failed restore")
            }
        }
        for copied in [true, false] {
            let mut pending = Some(PendingClipboardRestore {
                generation: 3,
                sequence: Some(1),
                transcript: "same".into(),
                original: "original".into(),
            });
            restore_pending(
                &mut pending,
                3,
                Some(LockedClipboard {
                    sequence: 1,
                    copied,
                }),
            );
            assert_eq!(
                resolve_original_to_restore(&pending, Some("same")).as_deref(),
                Some(if copied { "same" } else { "original" })
            );
        }
    }

    /// The return-probe exits right after this wait: it must not return while
    /// the paste's restore is still due, or the exit cancels the restore.
    #[test]
    fn waiting_for_the_restore_returns_only_once_it_resolved_its_paste() {
        let generation = CLIPBOARD_GENERATION
            .fetch_add(1, Ordering::SeqCst)
            .wrapping_add(1);
        *CLIPBOARD_GUARD
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(PendingClipboardRestore {
            sequence: None,
            generation,
            transcript: "VT-TEST-transcript".into(),
            original: "VT-TEST-original".into(),
        });
        spawn_deferred_clipboard_restore(generation);
        wait_for_restore();
        let pending = CLIPBOARD_GUARD
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone();
        assert!(pending.is_none_or(|p| p.generation != generation));
    }

    #[test]
    fn resolve_uses_current_clipboard_when_nothing_pending() {
        assert_eq!(
            resolve_original_to_restore(&None, Some("user content")),
            Some("user content".to_string())
        );
    }

    #[test]
    fn resolve_carries_original_when_clipboard_holds_prior_transcript() {
        let pending = Some(PendingClipboardRestore {
            sequence: None,
            generation: 1,
            transcript: "prior transcript".into(),
            original: "real original".into(),
        });
        // Clipboard still holds our prior transcript → carry the real original.
        assert_eq!(
            resolve_original_to_restore(&pending, Some("prior transcript")),
            Some("real original".to_string())
        );
    }

    #[test]
    fn resolve_uses_user_copy_when_clipboard_changed() {
        let pending = Some(PendingClipboardRestore {
            sequence: None,
            generation: 1,
            transcript: "prior transcript".into(),
            original: "real original".into(),
        });
        // User copied something since our paste → that becomes the original.
        assert_eq!(
            resolve_original_to_restore(&pending, Some("user copy")),
            Some("user copy".to_string())
        );
    }

    #[test]
    fn a_transient_read_failure_preserves_an_original_with_a_matching_os_token() {
        let pending = Some(PendingClipboardRestore {
            generation: 1,
            sequence: Some(7),
            transcript: "prior".into(),
            original: "original".into(),
        });
        assert_eq!(
            resolve_original_to_restore(&pending, None).as_deref(),
            Some("original")
        );
    }

    #[test]
    fn resolve_skips_for_non_text_clipboard() {
        let pending = Some(PendingClipboardRestore {
            sequence: None,
            generation: 1,
            transcript: "prior".into(),
            original: "orig".into(),
        });
        assert_eq!(resolve_original_to_restore(&pending, None), None);
    }

    // --- deferred_restore_action (what the background restore does) ---

    #[test]
    fn deferred_restores_when_transcript_still_present() {
        let pending = Some(PendingClipboardRestore {
            sequence: None,
            generation: 7,
            transcript: "transcript".into(),
            original: "original".into(),
        });
        assert_eq!(
            deferred_restore_action(&pending, Some("transcript"), 7),
            DeferredRestore::Restore("original".to_string())
        );
    }

    #[test]
    fn deferred_clears_own_entry_when_user_copied_something_else() {
        let pending = Some(PendingClipboardRestore {
            sequence: None,
            generation: 7,
            transcript: "transcript".into(),
            original: "original".into(),
        });
        // Our entry, but the clipboard changed -> clear it (no restore, no stale entry).
        assert_eq!(
            deferred_restore_action(&pending, Some("user copy"), 7),
            DeferredRestore::ClearPending
        );
    }

    #[test]
    fn deferred_skips_when_nothing_pending() {
        assert_eq!(
            deferred_restore_action(&None, Some("transcript"), 7),
            DeferredRestore::Skip
        );
    }

    #[test]
    fn deferred_clears_own_entry_for_non_text_clipboard() {
        let pending = Some(PendingClipboardRestore {
            sequence: None,
            generation: 7,
            transcript: "transcript".into(),
            original: "original".into(),
        });
        assert_eq!(
            deferred_restore_action(&pending, None, 7),
            DeferredRestore::ClearPending
        );
    }

    /// Blocker 1 guard: a stale timer must not act once a newer insertion took
    /// over, even if the clipboard still holds (an identical) transcript.
    #[test]
    fn deferred_skips_when_generation_superseded() {
        let pending = Some(PendingClipboardRestore {
            sequence: None,
            generation: 8, // newer insertion now owns the pending state
            transcript: "transcript".into(),
            original: "original".into(),
        });
        // This timer was scheduled for generation 7 — it must skip and not touch it.
        assert_eq!(
            deferred_restore_action(&pending, Some("transcript"), 7),
            DeferredRestore::Skip
        );
    }

    // --- rapid-dictation carry-forward regression guards (review blocker 2) ---

    #[test]
    fn rapid_dictation_preserves_user_original_not_intermediate_transcript() {
        // Dictation A: clipboard holds the user's ORIGINAL.
        let original_a = resolve_original_to_restore(&None, Some("ORIGINAL")).unwrap();
        let pending_a = PendingClipboardRestore {
            sequence: None,
            generation: 1,
            transcript: "A_text".into(),
            original: original_a,
        };
        // Dictation B starts before A's restore fires; clipboard now holds A_text.
        let original_b = resolve_original_to_restore(&Some(pending_a), Some("A_text")).unwrap();
        let pending_b = PendingClipboardRestore {
            sequence: None,
            generation: 2,
            transcript: "B_text".into(),
            original: original_b,
        };
        // B's deferred restore must restore ORIGINAL, never the intermediate A_text.
        assert_eq!(
            deferred_restore_action(&Some(pending_b), Some("B_text"), 2),
            DeferredRestore::Restore("ORIGINAL".to_string())
        );
    }

    #[test]
    fn rapid_identical_text_dictation_preserves_user_original() {
        // Same transcript twice — the case the epoch-only guard got wrong.
        let original_a = resolve_original_to_restore(&None, Some("ORIGINAL")).unwrap();
        let pending_a = PendingClipboardRestore {
            sequence: None,
            generation: 1,
            transcript: "SAME".into(),
            original: original_a,
        };
        // Clipboard holds "SAME" (from A) when B captures.
        let original_b = resolve_original_to_restore(&Some(pending_a), Some("SAME")).unwrap();
        assert_eq!(original_b, "ORIGINAL");
        let pending_b = PendingClipboardRestore {
            sequence: None,
            generation: 2,
            transcript: "SAME".into(),
            original: original_b,
        };
        assert_eq!(
            deferred_restore_action(&Some(pending_b), Some("SAME"), 2),
            DeferredRestore::Restore("ORIGINAL".to_string())
        );
    }
}
