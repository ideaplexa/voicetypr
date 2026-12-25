use super::*;
use std::cell::Cell;

#[test]
fn only_a_native_backend_failure_reaches_the_fallback() {
    let ok = || Ok(());
    let refuse = || Err("refused".to_string());
    let fallbacks = Cell::new(0);
    let posts = Cell::new(0);
    let paste = |current: &dyn Fn() -> Result<(), String>,
                 at_key: &dyn Fn() -> Result<(), String>| {
        paste_with_fallback(
            current,
            at_key,
            |current, at_key| {
                current()?;
                at_key()?;
                Err("event source unavailable".to_string())
            },
            |at_key| {
                fallbacks.set(fallbacks.get() + 1);
                at_key()
            },
            &|| posts.set(posts.get() + 1),
        )
    };

    assert_eq!(paste(&refuse, &ok), PasteOutcome::LeftInClipboard);
    assert_eq!(paste(&ok, &refuse), PasteOutcome::LeftInClipboard);
    assert_eq!((fallbacks.get(), posts.get()), (0, 0));

    assert_eq!(paste(&ok, &ok), PasteOutcome::Pasted);
    assert_eq!((fallbacks.get(), posts.get()), (1, 1));
}

#[test]
fn a_take_held_at_the_key_posts_nothing_when_the_window_comes_back() {
    // Held on the first ask only: the window is back by the second.
    let asks = Cell::new(0);
    let at_key = || {
        asks.set(asks.get() + 1);
        if asks.get() == 1 {
            Err("Held at the paste".to_string())
        } else {
            Ok(())
        }
    };
    let keys = Cell::new(0);

    let outcome = paste_with_fallback(
        &|| Ok(()),
        &at_key,
        |_, at_key| {
            at_key()?;
            keys.set(keys.get() + 1);
            Ok(PasteOutcome::Pasted)
        },
        |_| panic!("a held take must not reach the fallback"),
        &|| panic!("a held take posts nothing"),
    );

    assert_eq!(outcome, PasteOutcome::LeftInClipboard);
    assert_eq!((asks.get(), keys.get()), (1, 0));
}

#[test]
fn a_clipboard_lost_before_the_key_is_an_error_not_copied() {
    for outcome in [PasteOutcome::LeftInClipboard, PasteOutcome::NoPermission] {
        let (result, restore_now) = settle_take(Ok(Ok(outcome)), false, || false);
        assert_eq!(result, Err("Clipboard changed before paste".to_string()));
        assert!(restore_now);

        let (result, restore_now) = settle_take(Ok(Ok(outcome)), false, || true);
        assert_eq!(result, Ok(Ok(outcome)));
        assert!(!restore_now);
    }
}

#[test]
fn a_clipboard_lost_after_the_key_is_uncertain_and_never_restored_at_once() {
    let (result, restore_now) = settle_take(Ok(Ok(PasteOutcome::LeftInClipboard)), true, || false);
    assert_eq!(result, Err("Clipboard changed after paste".to_string()));
    assert!(!restore_now);

    let (result, restore_now) = settle_take(Ok(Ok(PasteOutcome::Pasted)), true, || false);
    assert_eq!(result, Ok(Ok(PasteOutcome::Pasted)));
    assert!(!restore_now);
    let cancelled = Err("Dictation discarded".to_string());
    assert!(!settle_take(cancelled.clone(), true, || false).1);
    assert!(settle_take(cancelled, false, || false).1);
    assert!(settle_take(Ok(Err(HeldReason::NotInFront)), false, || true).1);
}
