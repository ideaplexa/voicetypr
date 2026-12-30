use super::*;
use std::cell::RefCell;
use std::rc::Rc;

#[test]
fn completed_paste_cue_requires_successful_paste_command() {
    assert!(paste_completed_cue_eligible(&PasteOutcome::Pasted));
    assert!(!paste_completed_cue_eligible(
        &PasteOutcome::LeftInClipboard
    ));
    assert!(!paste_completed_cue_eligible(&PasteOutcome::NoPermission));
}

struct MockClipboard {
    current: String,
    history: Vec<String>,
    events: Rc<RefCell<Vec<String>>>,
    sequence: Rc<std::cell::Cell<u32>>,
}

impl MockClipboard {
    fn new(current: &str, events: Rc<RefCell<Vec<String>>>) -> Self {
        Self {
            current: current.to_string(),
            history: Vec::new(),
            events,
            sequence: Rc::new(std::cell::Cell::new(1)),
        }
    }
}

impl ClipboardOps for MockClipboard {
    fn clear(&mut self) -> Result<(), String> {
        self.set_text("")
    }

    fn sequence(&self) -> Option<u32> {
        Some(self.sequence.get())
    }

    fn get_text(&mut self) -> Result<String, String> {
        self.events.borrow_mut().push("get".to_string());
        Ok(self.current.clone())
    }

    fn set_text(&mut self, text: &str) -> Result<(), String> {
        self.events.borrow_mut().push(format!("set:{text}"));
        self.sequence.set(self.sequence.get() + 1);
        self.current = text.to_string();
        self.history.push(self.current.clone());
        Ok(())
    }
}

fn sleep_recorder(
    events: Rc<RefCell<Vec<String>>>,
    sleeps: Rc<RefCell<Vec<Duration>>>,
) -> impl FnMut(Duration) {
    move |duration| {
        events
            .borrow_mut()
            .push(format!("sleep:{}", duration.as_millis()));
        sleeps.borrow_mut().push(duration);
    }
}

#[test]
fn cancel_or_new_generation_during_clipboard_wait_prevents_write() {
    let events = Rc::new(RefCell::new(Vec::new()));
    for cancelled in [true, false] {
        let mut clipboard = MockClipboard::new("previous", events.clone());
        let mut paste = || panic!("must not paste");
        let mut sleep = |_| {};
        // Inject the state observed after waiting for CLIPBOARD_GUARD.
        let active_generation = std::cell::Cell::new(if cancelled { 1 } else { 2 });
        let check = || {
            if cancelled || active_generation.get() != 1 {
                Err("discarded".into())
            } else {
                Ok(())
            }
        };
        assert!(run_clipboard_insertion(
            &mut clipboard,
            &mut paste,
            &mut sleep,
            "transcription",
            &check
        )
        .is_err());
        assert!(clipboard.history.is_empty());
    }
}
#[test]
fn copy_only_checks_after_injected_clipboard_wait() {
    let events = Rc::new(RefCell::new(Vec::new()));
    let mut clipboard = MockClipboard::new("previous", events);
    let cancelled = std::cell::Cell::new(false);
    let generation = std::cell::Cell::new(1);
    let check = || {
        if cancelled.get() || generation.get() != 1 {
            Err("discarded".into())
        } else {
            Ok(())
        }
    };
    // A clipboard lock/open delay overlaps Escape or a new take.
    cancelled.set(true);
    assert!(write_clipboard_if_current(&mut clipboard, "transcription", &check).is_err());
    cancelled.set(false);
    generation.set(2);
    assert!(write_clipboard_if_current(&mut clipboard, "transcription", &check).is_err());
    assert!(clipboard.history.is_empty());
}
#[test]
fn escape_during_settle_prevents_paste_dispatch() {
    let events = Rc::new(RefCell::new(Vec::new()));
    let mut clipboard = MockClipboard::new("previous", events);
    let cancelled = std::cell::Cell::new(false);
    let mut paste = || panic!("Escape during settle must prevent paste");
    let mut sleep = |_| cancelled.set(true);
    let current = || {
        if cancelled.get() {
            Err("discarded".into())
        } else {
            Ok(())
        }
    };
    assert!(run_clipboard_insertion(
        &mut clipboard,
        &mut paste,
        &mut sleep,
        "transcription",
        &current
    )
    .is_err());
    assert_eq!(clipboard.history, ["transcription", "previous"]);
    assert_eq!(clipboard.current, "previous");
}
#[test]
fn a_new_copy_even_of_the_same_text_during_settle_prevents_dispatch_and_restore() {
    let mut clipboard = MockClipboard::new("previous", Rc::default());
    let sequence = clipboard.sequence.clone();
    let result = run_committed_insertion(
        &mut clipboard,
        &mut || panic!("another writer owns the clipboard"),
        &mut |_| sequence.set(sequence.get() + 1),
        "transcription",
        &|| Ok(()),
        &|| Commit::Paste,
        ClipboardWrite {
            before: Some(1),
            original: Some("previous"),
            sequence: &std::cell::Cell::new(None),
            may_have_posted: &std::cell::Cell::new(false),
        },
    );
    assert!(result.is_err());
    assert_eq!(clipboard.history, ["transcription"]);
}

#[test]
fn cancellation_after_a_post_and_failed_menu_probe_never_restores_immediately() {
    let mut clipboard = MockClipboard::new("previous", Rc::default());
    let posted = std::cell::Cell::new(false);
    let mut probes = [true, false].into_iter();
    let result = run_committed_insertion(
        &mut clipboard,
        &mut || {
            Ok(crate::insertion::menu_tracking::dispatch_if_ready(
                || probes.next().unwrap(),
                || {
                    posted.set(true);
                    PasteOutcome::Pasted
                },
            )
            .unwrap_or(PasteOutcome::LeftInClipboard))
        },
        &mut |_| {},
        "transcription",
        &|| {
            if posted.get() {
                Err("discarded".into())
            } else {
                Ok(())
            }
        },
        &|| Commit::Paste,
        ClipboardWrite {
            before: Some(1),
            original: Some("previous"),
            sequence: &std::cell::Cell::new(None),
            may_have_posted: &posted,
        },
    );
    assert!(result.is_err());
    assert_eq!(clipboard.history, ["transcription"]);
}

#[test]
fn a_window_change_during_the_settle_holds_the_take_and_gives_the_clipboard_back() {
    let events = Rc::new(RefCell::new(Vec::new()));
    let mut clipboard = MockClipboard::new("previous", events);
    let moved = std::cell::Cell::new(false);
    let mut paste = || panic!("a held take must not paste");
    let mut sleep = |_| moved.set(true);
    let commit = || {
        if moved.get() {
            Commit::Hold(HeldReason::NotInFront)
        } else {
            Commit::Paste
        }
    };
    let delivered = run_committed_insertion(
        &mut clipboard,
        &mut paste,
        &mut sleep,
        "transcription",
        &|| Ok(()),
        &commit,
        ClipboardWrite {
            before: Some(1),
            original: Some("previous"),
            sequence: &std::cell::Cell::new(None),
            may_have_posted: &std::cell::Cell::new(false),
        },
    );
    assert_eq!(delivered, Ok(Err(HeldReason::NotInFront)));
    assert_eq!(clipboard.current, "previous");
}

#[test]
fn a_window_change_at_the_key_itself_holds_the_take_and_gives_the_clipboard_back() {
    let events = Rc::new(RefCell::new(Vec::new()));
    let mut clipboard = MockClipboard::new("previous", events);
    // The paste's own last check before the key found the window gone.
    let mut paste = || -> Result<PasteOutcome, HeldReason> { Err(HeldReason::WindowClosed) };
    let delivered = run_committed_insertion(
        &mut clipboard,
        &mut paste,
        &mut |_| {},
        "transcription",
        &|| Ok(()),
        &|| Commit::Paste,
        ClipboardWrite {
            before: Some(1),
            original: Some("previous"),
            sequence: &std::cell::Cell::new(None),
            may_have_posted: &std::cell::Cell::new(false),
        },
    );
    assert_eq!(delivered, Ok(Err(HeldReason::WindowClosed)));
    assert_eq!(clipboard.current, "previous");
}

#[test]
fn a_cancel_during_the_settle_wins_over_the_paste() {
    let events = Rc::new(RefCell::new(Vec::new()));
    let mut clipboard = MockClipboard::new("previous", events);
    let cancelled = std::cell::Cell::new(false);
    let committed = std::cell::Cell::new(false);
    let mut paste = || panic!("a cancelled take must not paste");
    let mut sleep = |_| cancelled.set(true);
    let commit = || {
        if cancelled.get() {
            Commit::Cancelled
        } else {
            committed.set(true);
            Commit::Paste
        }
    };
    assert!(run_committed_insertion(
        &mut clipboard,
        &mut paste,
        &mut sleep,
        "transcription",
        &|| Ok(()),
        &commit,
        ClipboardWrite {
            before: Some(1),
            original: Some("previous"),
            sequence: &std::cell::Cell::new(None),
            may_have_posted: &std::cell::Cell::new(false),
        },
    )
    .is_err());
    assert!(!committed.get(), "the paste committed before the settle");
    assert_eq!(clipboard.current, "previous");
}

// --- run_clipboard_insertion tests (set -> settle -> paste; no restore here) ---

#[test]
fn run_insertion_sets_settles_and_returns_pasted() {
    let events = Rc::new(RefCell::new(Vec::new()));
    let sleeps = Rc::new(RefCell::new(Vec::new()));
    let mut clipboard = MockClipboard::new("previous", events.clone());
    let mut paste = {
        let events = events.clone();
        move || {
            events.borrow_mut().push("paste".to_string());
            PasteOutcome::Pasted
        }
    };
    let mut sleep = sleep_recorder(events.clone(), sleeps.clone());

    let outcome = run_clipboard_insertion(
        &mut clipboard,
        &mut paste,
        &mut sleep,
        "transcription",
        &|| Ok(()),
    )
    .unwrap();

    assert_eq!(outcome, PasteOutcome::Pasted);
    assert_eq!(clipboard.current, "transcription");
    assert_eq!(clipboard.history, vec!["transcription"]);
    // Settles once, never blocks on the 500 ms restore (that is deferred).
    assert!(sleeps.borrow().contains(&CLIPBOARD_SETTLE_DELAY));
    assert!(!sleeps.borrow().contains(&CLIPBOARD_RESTORE_DELAY));
    // Ordering: set before settle before paste.
    let events = events.borrow();
    let set_idx = events
        .iter()
        .position(|e| e == "set:transcription")
        .unwrap();
    let paste_idx = events.iter().position(|e| e == "paste").unwrap();
    assert!(set_idx < paste_idx);
}

#[test]
fn run_insertion_returns_left_in_clipboard() {
    let events = Rc::new(RefCell::new(Vec::new()));
    let sleeps = Rc::new(RefCell::new(Vec::new()));
    let mut clipboard = MockClipboard::new("previous", events.clone());
    let mut paste = || PasteOutcome::LeftInClipboard;
    let mut sleep = sleep_recorder(events, sleeps);

    let outcome = run_clipboard_insertion(
        &mut clipboard,
        &mut paste,
        &mut sleep,
        "transcription",
        &|| Ok(()),
    )
    .unwrap();

    assert_eq!(outcome, PasteOutcome::LeftInClipboard);
    assert_eq!(clipboard.current, "transcription");
}

#[test]
fn menu_interception_keeps_text_and_reports_copied_without_completed_cue() {
    for probes in [[false, false], [true, false]] {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut clipboard = MockClipboard::new("original", events);
        let mut probes = probes.into_iter();
        let mut paste = || {
            crate::insertion::menu_tracking::dispatch_if_ready(
                || probes.next().unwrap(),
                || PasteOutcome::Pasted,
            )
            .unwrap_or(PasteOutcome::LeftInClipboard)
        };
        let outcome = run_clipboard_insertion(
            &mut clipboard,
            &mut paste,
            &mut |_| {},
            "transcription",
            &|| Ok(()),
        )
        .unwrap();
        assert_eq!(clipboard.current, "transcription");
        assert_eq!(paste_outcome_payload(&outcome, 1, false).outcome, "copied");
        assert!(!paste_completed_cue_eligible(&outcome));
    }
}

#[test]
fn run_insertion_returns_no_permission() {
    let events = Rc::new(RefCell::new(Vec::new()));
    let sleeps = Rc::new(RefCell::new(Vec::new()));
    let mut clipboard = MockClipboard::new("previous", events.clone());
    let mut paste = || PasteOutcome::NoPermission;
    let mut sleep = sleep_recorder(events, sleeps);

    // The Err mapping now lives in the caller; the core just reports outcome.
    let outcome = run_clipboard_insertion(
        &mut clipboard,
        &mut paste,
        &mut sleep,
        "transcription",
        &|| Ok(()),
    )
    .unwrap();

    assert_eq!(outcome, PasteOutcome::NoPermission);
    assert_eq!(clipboard.current, "transcription");
}

#[test]
fn rdev_pre_paste_delay_is_zero_on_macos_and_windows() {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    assert!(
        RDEV_PRE_PASTE_DELAY.is_zero(),
        "macOS (CGEvent) and Windows (SendInput) must not sleep for obsolete rdev pre-paste delay"
    );
}
