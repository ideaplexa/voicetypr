use super::*;
use objc2::rc::Retained;

struct PrivateBoard(Retained<NSPasteboard>);

impl PrivateBoard {
    // pasteboardWithUniqueName derives its name from a clock and returns the same
    // name to concurrent callers, so parallel tests could share one board.
    fn new() -> Self {
        let name = format!("com.voicetypr.tests.{}", uuid::Uuid::new_v4());
        Self(NSPasteboard::pasteboardWithName(&NSString::from_str(&name)))
    }
}

impl Drop for PrivateBoard {
    fn drop(&mut self) {
        // SAFETY: Tests exclusively own these private named pasteboards.
        unsafe {
            let _: () = objc2::msg_send![&*self.0, releaseGlobally];
        }
    }
}

/// What the board holds right now: its change count and every item's types and sizes.
fn describe(board: &NSPasteboard) -> String {
    let items = board.pasteboardItems().map(|items| {
        items
            .iter()
            .map(|item| {
                item.types()
                    .iter()
                    .map(|kind| {
                        let size = item.dataForType(&kind).map(|data| data.len());
                        format!("{kind}={size:?}")
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
    });
    format!(
        "name={} changeCount={} items={items:?}",
        board.name(),
        board.changeCount()
    )
}

fn write(board: &NSPasteboard, value: &Snapshot) {
    let before = describe(board);
    assert!(
        restore(board, value, board.changeCount()),
        "writing the fixture failed; before: {before}; after: {}",
        describe(board)
    );
}

fn snapshot_of(board: &NSPasteboard) -> Snapshot {
    snapshot(board).unwrap_or_else(|| panic!("snapshot unreadable: {}", describe(board)))
}

fn begin(transactions: &mut Transactions, board: &NSPasteboard, text: &str, keep: bool) -> u64 {
    let before = describe(board);
    transactions
        .begin(board, text, keep)
        .unwrap_or_else(|error| {
            panic!(
                "begin failed: {error}; before: {before}; after: {}",
                describe(board)
            )
        })
}

fn assert_holds_fixture(board: &NSPasteboard) {
    assert!(
        read_fixture(board),
        "expected the transcript on the board: {}",
        describe(board)
    );
}

fn original() -> Snapshot {
    // Multiple items and representations, including RTF, image and file data.
    vec![
        vec![
            ("public.utf8-plain-text".into(), b"original".to_vec().into()),
            ("public.rtf".into(), b"{\\rtf1 original}".to_vec().into()),
            ("public.png".into(), vec![137, 80, 78, 71].into()),
        ],
        vec![(
            "public.file-url".into(),
            b"file:///controlled-fixture".to_vec().into(),
        )],
    ]
}

#[test]
fn newer_user_copy_including_identical_text_is_never_restored_over() {
    for copied in ["controlled-fixture", "new user copy"] {
        let board = PrivateBoard::new();
        write(&board.0, &original());
        let mut transactions = Transactions::default();
        let generation = begin(&mut transactions, &board.0, "controlled-fixture", false);
        transactions.finish(generation, true);
        let copy = vec![vec![(
            "public.utf8-plain-text".into(),
            copied.as_bytes().to_vec().into(),
        )]];
        write(&board.0, &copy);
        let expected = snapshot_of(&board.0);
        let outcome = transactions.poll(&board.0, generation, Instant::now() + RESTORE_DELAY);
        assert_eq!(
            outcome,
            "ownership_lost",
            "copy {copied:?}: {}",
            describe(&board.0)
        );
        assert_eq!(
            snapshot(&board.0),
            Some(expected),
            "copy {copied:?}: {}",
            describe(&board.0)
        );
    }
}

#[test]
fn superseded_identical_take_carries_every_original_format_forward() {
    let board = PrivateBoard::new();
    write(&board.0, &original());
    let expected = snapshot_of(&board.0);
    let mut transactions = Transactions::default();
    let first = begin(&mut transactions, &board.0, "controlled-fixture", false);
    transactions.finish(first, true);
    let second = begin(&mut transactions, &board.0, "controlled-fixture", false);
    transactions.finish(second, true);
    assert_eq!(
        transactions.poll(&board.0, first, Instant::now() + RESTORE_DELAY),
        "superseded",
        "{}",
        describe(&board.0)
    );
    assert_holds_fixture(&board.0);
    assert_eq!(
        transactions.poll(&board.0, second, Instant::now() + RESTORE_DELAY),
        "restored",
        "{}",
        describe(&board.0)
    );
    assert_eq!(snapshot(&board.0), Some(expected), "{}", describe(&board.0));
}

#[test]
fn user_copy_between_rapid_takes_becomes_the_new_original() {
    let board = PrivateBoard::new();
    write(&board.0, &original());
    let mut transactions = Transactions::default();
    let first = begin(&mut transactions, &board.0, "controlled-fixture", false);
    transactions.finish(first, true);
    // Same text as the first take, but a distinct OS ownership token.
    let copied = snapshot_of(&board.0);
    write(&board.0, &copied);
    let second = begin(&mut transactions, &board.0, "new take", false);
    transactions.finish(second, true);
    assert_eq!(
        transactions.poll(&board.0, second, Instant::now() + RESTORE_DELAY),
        "restored",
        "{}",
        describe(&board.0)
    );
    assert_eq!(snapshot(&board.0), Some(copied), "{}", describe(&board.0));
}

#[test]
fn keep_and_unsuccessful_paste_leave_eager_data_for_manual_paste() {
    for (keep, pasted) in [(true, true), (false, false)] {
        let board = PrivateBoard::new();
        write(&board.0, &original());
        let mut transactions = Transactions::default();
        let generation = begin(&mut transactions, &board.0, "controlled-fixture", keep);
        assert!(
            !transactions.finish(generation, pasted),
            "keep={keep} pasted={pasted}: finish asked for a restore; {}",
            describe(&board.0)
        );
        let outcome = transactions.poll(&board.0, generation, Instant::now() + RESTORE_DELAY);
        drop(transactions);
        assert!(
            read_fixture(&board.0),
            "keep={keep} pasted={pasted} poll={outcome}: expected the transcript on the board: {}",
            describe(&board.0)
        );
    }
}

#[test]
fn transcript_remains_available_through_the_restore_grace_period() {
    let board = PrivateBoard::new();
    write(&board.0, &original());
    let mut transactions = Transactions::default();
    let generation = begin(&mut transactions, &board.0, "controlled-fixture", false);
    transactions.finish(generation, true);
    let dispatched = transactions
        .pending
        .as_ref()
        .and_then(|pending| pending.dispatched)
        .unwrap_or_else(|| {
            panic!(
                "finish(pasted) recorded no dispatch time: {}",
                describe(&board.0)
            )
        });
    assert_eq!(
        transactions.poll(
            &board.0,
            generation,
            dispatched + Duration::from_millis(499)
        ),
        "waiting",
        "{}",
        describe(&board.0)
    );
    assert_holds_fixture(&board.0);
}

#[test]
fn a_take_held_at_the_paste_gives_the_original_back_at_once() {
    let board = PrivateBoard::new();
    write(&board.0, &original());
    let expected = snapshot_of(&board.0);
    let mut transactions = Transactions::default();
    let generation = begin(&mut transactions, &board.0, "controlled-fixture", false);
    assert!(
        transactions.abandon(&board.0, generation),
        "{}",
        describe(&board.0)
    );
    assert_eq!(snapshot(&board.0), Some(expected), "{}", describe(&board.0));
    assert!(transactions.pending.is_none());
}

#[test]
fn another_writer_ends_ownership_and_its_copy_survives_finish_and_abandon() {
    for abandon in [false, true] {
        let board = PrivateBoard::new();
        write(&board.0, &original());
        let mut transactions = Transactions::default();
        let generation = begin(&mut transactions, &board.0, "controlled-fixture", false);
        assert!(transactions.owns(&board.0, generation));
        write(
            &board.0,
            &vec![vec![(
                "public.utf8-plain-text".into(),
                b"new user copy".to_vec().into(),
            )]],
        );
        let copy = snapshot_of(&board.0);
        assert!(!transactions.owns(&board.0, generation));
        if abandon {
            assert!(!transactions.abandon(&board.0, generation));
        } else {
            assert!(!transactions.finish(generation, false));
        }
        assert_eq!(
            snapshot(&board.0),
            Some(copy),
            "abandon={abandon}: {}",
            describe(&board.0)
        );
    }
}

#[test]
fn snapshot_aborts_cleanly_when_byte_cap_or_time_budget_exceeded() {
    let board = PrivateBoard::new();
    let payload = vec![vec![(
        "public.utf8-plain-text".into(),
        vec![b'x'; 1024].into(),
    )]];
    write(&board.0, &payload);

    // Byte cap exceeded -> cleanly returns None instead of allocating unboundedly.
    assert!(snapshot_with_limits(&board.0, 512, Duration::from_secs(1)).is_none());
    // Within byte cap -> succeeds.
    assert!(snapshot_with_limits(&board.0, 2048, Duration::from_secs(1)).is_some());
    // Zero time budget -> cleanly aborts.
    assert!(snapshot_with_limits(&board.0, 2048, Duration::ZERO).is_none());
}

#[test]
fn transient_write_attaches_nspasteboard_markers_only_when_not_keeping() {
    let has_type = |board: &NSPasteboard, expected: &str| {
        board.pasteboardItems().is_some_and(|items| {
            items
                .iter()
                .any(|item| item.types().iter().any(|kind| kind.to_string() == expected))
        })
    };

    let board = PrivateBoard::new();
    write(&board.0, &original());
    let mut transactions = Transactions::default();
    let _gen = begin(&mut transactions, &board.0, "controlled-fixture", false);
    assert!(has_type(&board.0, "org.nspasteboard.TransientType"));
    assert!(has_type(&board.0, "org.nspasteboard.AutoGeneratedType"));

    let board_keep = PrivateBoard::new();
    write(&board_keep.0, &original());
    let mut transactions_keep = Transactions::default();
    let _gen_keep = begin(
        &mut transactions_keep,
        &board_keep.0,
        "controlled-fixture",
        true,
    );
    assert!(!has_type(&board_keep.0, "org.nspasteboard.TransientType"));
    assert!(!has_type(
        &board_keep.0,
        "org.nspasteboard.AutoGeneratedType"
    ));
}

#[test]
fn zeroize_bytes_wipes_sensitive_payload() {
    let mut secret = b"super-secret-password-manager-entry".to_vec();
    zeroize_bytes(&mut secret);
    assert!(secret.iter().all(|&b| b == 0));
}

#[test]
fn commit_begin_rejects_clipboard_change_between_unlocked_snapshot_and_commit() {
    let board = PrivateBoard::new();
    write(&board.0, &original());
    let before = board.0.changeCount();
    let captured = snapshot(&board.0).map(Arc::new);

    // Another app writes to the clipboard before commit_begin acquires the lock.
    let newer = vec![vec![(
        "public.utf8-plain-text".into(),
        b"fresh user copy".to_vec().into(),
    )]];
    write(&board.0, &newer);
    let expected_newer = snapshot_of(&board.0);

    let mut transactions = Transactions::default();
    let err = transactions
        .commit_begin(
            &board.0,
            "controlled-fixture",
            false,
            before,
            captured,
            None,
            || true,
        )
        .unwrap_err();
    assert!(err.contains("Clipboard changed"), "{err}");
    assert_eq!(snapshot(&board.0), Some(expected_newer));
}

#[test]
fn budget_exhaustion_or_timeout_preserves_original_clipboard_without_overwriting() {
    let board = PrivateBoard::new();
    let original_payload = vec![vec![(
        "public.utf8-plain-text".into(),
        vec![b'p'; 1024].into(),
    )]];
    write(&board.0, &original_payload);
    let expected = snapshot_of(&board.0);
    let before = board.0.changeCount();

    // Exceeding the byte cap produces no restorable snapshot -> commit_begin
    // fails closed without clobbering the user's clipboard.
    let too_large = snapshot_with_limits(&board.0, 512, Duration::from_secs(1)).map(Arc::new);
    assert!(too_large.is_none());
    let mut transactions = Transactions::default();
    let err = transactions
        .commit_begin(
            &board.0,
            "withheld-transcript",
            false,
            before,
            too_large,
            None,
            || true,
        )
        .unwrap_err();
    assert!(err.contains("preserving existing clipboard"), "{err}");
    assert_eq!(board.0.changeCount(), before);
    assert_eq!(snapshot(&board.0), Some(expected.clone()));

    // A blocking provider exceeding the 50 ms deadline returns TimedOut within
    // the deadline rather than blocking arbitrarily, and the clipboard stays intact.
    let started = Instant::now();
    let timed_out = snapshot_with_runner(Duration::from_millis(40), |cancelled, _| {
        thread::sleep(Duration::from_millis(400));
        if cancelled.load(Ordering::Acquire) {
            return Err(SnapshotAbort::TimedOut);
        }
        Ok(())
    });
    assert_eq!(timed_out, Err(SnapshotAbort::TimedOut));
    assert!(
        started.elapsed() < Duration::from_millis(250),
        "bounded snapshot worker took too long: {:?}",
        started.elapsed()
    );
    assert_eq!(snapshot(&board.0), Some(expected));
}
