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
            ("public.utf8-plain-text".into(), b"original".to_vec()),
            ("public.rtf".into(), b"{\\rtf1 original}".to_vec()),
            ("public.png".into(), vec![137, 80, 78, 71]),
        ],
        vec![(
            "public.file-url".into(),
            b"file:///controlled-fixture".to_vec(),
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
            copied.as_bytes().to_vec(),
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
                b"new user copy".to_vec(),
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
