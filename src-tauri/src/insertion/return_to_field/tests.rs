//! Returning an older take to its field, each rule as a user would see it fail.
use super::*;
use crate::ai::prompts::EnhancementPreset;
use crate::insertion::send::SendRequest;
use crate::writing::{AppFormattingRule, ContextHint};

const IN_FRONT: Verdict = Verdict::Paste;
const NOT_IN_FRONT: Verdict = Verdict::Hold(HeldReason::NotInFront);
const CLOSED: Verdict = Verdict::Hold(HeldReason::WindowClosed);

#[test]
fn an_older_take_whose_field_is_still_focused_pastes_as_today() {
    assert_eq!(route(IN_FRONT, FieldNow::Focused), Route::Paste);
    // Its field cannot be read: the window check decides, exactly as before.
    assert_eq!(route(IN_FRONT, FieldNow::Unknown), Route::Paste);
    assert_eq!(
        route(NOT_IN_FRONT, FieldNow::Unknown),
        Route::Hold(HeldReason::NotInFront)
    );
}

#[test]
fn an_older_take_whose_field_lost_focus_goes_back_to_it() {
    assert_eq!(route(NOT_IN_FRONT, FieldNow::Elsewhere), Route::Return);
    // Same window, another field clicked: still its own field.
    assert_eq!(route(IN_FRONT, FieldNow::Elsewhere), Route::Return);
}

#[test]
fn a_closed_window_or_a_field_that_is_gone_holds_the_text_on_the_existing_card() {
    for field in [
        FieldNow::Unknown,
        FieldNow::Focused,
        FieldNow::Elsewhere,
        FieldNow::Gone,
        FieldNow::Secure,
    ] {
        assert_eq!(
            route(CLOSED, field),
            Route::Hold(HeldReason::WindowClosed),
            "{field:?}"
        );
    }
    for window in [IN_FRONT, NOT_IN_FRONT] {
        assert_eq!(
            route(window, FieldNow::Gone),
            Route::Hold(HeldReason::NotInFront)
        );
    }
}

/// Captain's ruling: a password field is never written to and never returned
/// to, even while it is focused; the take is held.
#[test]
fn a_password_field_is_never_written_to_or_returned_to() {
    let secure = field_now(true, || panic!("a password field is not read again"));
    assert_eq!(secure, FieldNow::Secure);
    for window in [IN_FRONT, NOT_IN_FRONT] {
        assert_eq!(
            route(window, secure),
            Route::Hold(HeldReason::NotInFront),
            "{window:?}"
        );
    }
    assert_eq!(
        field_now(false, || FieldNow::Elsewhere),
        FieldNow::Elsewhere
    );
}

/// Captain's merge gate: an older take whose field is on another Space or in
/// a full-screen app is written straight into it if possible, else held. A
/// Space is never switched, at the delivery or at the paste key.
#[test]
fn a_field_off_the_space_in_front_is_written_or_held_never_returned_to() {
    for window in [IN_FRONT, NOT_IN_FRONT] {
        let off_space = route(window, FieldNow::OffSpace);
        assert_eq!(off_space, Route::WriteOrHold, "{window:?}");
        assert_ne!(off_space, Route::Return);
        assert_eq!(
            at_key_verdict(off_space),
            Verdict::Hold(HeldReason::NotInFront)
        );
    }
    assert_eq!(
        route(CLOSED, FieldNow::OffSpace),
        Route::Hold(HeldReason::WindowClosed)
    );
    // On the Space in front, focus may still go back to it.
    assert_eq!(route(NOT_IN_FRONT, FieldNow::Elsewhere), Route::Return);
    assert_eq!(
        at_key_verdict(Route::Return),
        Verdict::Hold(HeldReason::NotInFront)
    );
}

#[test]
fn a_window_is_on_this_space_only_if_its_owner_and_bounds_are_listed() {
    let bounds = [100.0, 50.0, 800.0, 600.0];
    let listed = [
        (41, [0.0, 0.0, 1440.0, 900.0]),
        (7, [100.0, 50.5, 800.0, 600.0]),
    ];
    assert!(window_on_screen(listed, 7, bounds));
    // Another app's window with the same bounds is not it.
    assert!(!window_on_screen(listed, 8, bounds));
    // Off this Space, minimised or full screen elsewhere: not in the list.
    assert!(!window_on_screen(
        [(41, [0.0, 0.0, 1440.0, 900.0])],
        7,
        bounds
    ));
    assert!(!window_on_screen(Vec::new(), 7, bounds));
}

/// The one support log line and `return-probe` write the same codes.
#[test]
fn every_route_has_its_code() {
    assert_eq!(route_code(&Landing::Written { ms: 1 }), "written");
    assert_eq!(route_code(&Landing::AsBefore(None)), "in place");
    assert_eq!(
        route_code(&Landing::AsBefore(Some(HeldReason::NotInFront))),
        "held not_in_front"
    );
    assert_eq!(
        route_code(&Landing::AsBefore(Some(HeldReason::WindowClosed))),
        "held window_closed"
    );
    assert_eq!(route_code(&Landing::Discarded), "discarded");
    assert_eq!(via_code(Via::SetFocus), "returned via setfocus");
    assert_eq!(via_code(Via::Alt), "returned via alt");
    assert_eq!(via_code(Via::Ax), "returned via ax");
}

#[test]
fn a_write_counts_only_when_the_field_moved_by_exactly_the_text() {
    let caret = |start| Some((start, 0));
    let before = Snapshot {
        length: Some(10),
        selection: caret(4),
    };
    // "Hi 😀" is 5 UTF-16 units.
    let inserted = "Hi 😀".encode_utf16().count() as isize;
    assert_eq!(inserted, 5);
    let after = Snapshot {
        length: Some(15),
        selection: caret(9),
    };
    assert!(confirmed(before, after, inserted));
    // Either the length or the caret alone is enough.
    let length_only = Snapshot {
        length: Some(15),
        selection: None,
    };
    assert!(confirmed(before, length_only, inserted));
    let caret_only = Snapshot {
        length: None,
        selection: caret(9),
    };
    assert!(confirmed(before, caret_only, inserted));
    // The app ignored it.
    assert!(!confirmed(before, before, inserted));
    // A selection is replaced: 3 selected units out, 5 in.
    let selected = Snapshot {
        length: Some(10),
        selection: Some((4, 3)),
    };
    let replaced = Snapshot {
        length: Some(12),
        selection: caret(9),
    };
    assert!(confirmed(selected, replaced, inserted));
    assert!(!confirmed(
        selected,
        Snapshot {
            length: Some(15),
            selection: None
        },
        inserted
    ));
    // Nothing readable, or nothing written, is never a confirmation.
    assert!(!confirmed(
        Snapshot::default(),
        Snapshot::default(),
        inserted
    ));
    assert!(!confirmed(before, before, 0));
}

#[test]
fn focus_moves_only_after_a_second_with_the_mic_off_and_no_typing() {
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    let mut quiet = Quiet::new(start, 7);
    assert!(!quiet.observe(at(500), 7, false));
    // A key at 0.8 s starts the second again.
    assert!(!quiet.observe(at(800), 8, false));
    assert!(!quiet.observe(at(1_500), 8, false));
    // The mic on starts it again too.
    assert!(!quiet.observe(at(1_700), 8, true));
    assert!(!quiet.observe(at(2_600), 8, false));
    assert!(quiet.observe(at(2_700), 8, false));
}

#[test]
fn focus_goes_back_unless_the_user_typed_or_moved_on() {
    // Returned, pasted, nothing typed, still on the field: back to the user.
    assert!(gives_back(3, 3, true, true));
    // A key since the return: the user is working where they are.
    assert!(!gives_back(3, 4, true, true));
    // They clicked away from the returned field.
    assert!(!gives_back(3, 3, true, false));
    // A return that never reached the field still undoes its raise.
    assert!(gives_back(3, 3, false, false));
    assert!(!gives_back(3, 4, false, false));
}

/// Captain's ruling: an older take written straight into its field does not
/// press Enter, and its Enter cannot fire on a later paste either.
#[test]
fn a_take_written_into_its_field_never_presses_enter() {
    let _lifecycle = lifecycle();
    let started_in_claude = || {
        let generation = crate::recording::queue::test_take().generation();
        let app = ContextHint {
            app_name: Some("Claude".into()),
            ..ContextHint::default()
        };
        let enter = AppFormattingRule {
            delivery_mode: crate::writing::AppDeliveryMode::Text,
            app_name: "Claude".into(),
            preset: EnhancementPreset::Message,
            style_mode: None,
            enabled: true,
            press_enter: true,
        };
        crate::recording::queue::set_hint(generation, app);
        crate::insertion::send::pin_take(generation, vec![enter]);
        generation
    };
    // Pasted, this take presses Enter.
    let pasted = started_in_claude();
    assert_eq!(
        crate::insertion::send::for_take(pasted),
        SendRequest::Enter {
            app_name: "Claude".into(),
            matched_domain: None
        }
    );
    // Written straight into its field, it never does.
    let written = started_in_claude();
    crate::insertion::send::mark_send_take(written);
    after_write(written);
    assert_eq!(
        crate::insertion::send::for_take(written),
        SendRequest::Never
    );
}

/// MOI-1486 with #323: a take whose start app was never pinned (the lookup
/// was busy, or a return outlasted the wait) has no app while a return is in
/// progress, never the older take's app in front.
#[test]
fn a_take_without_a_start_app_never_takes_the_app_in_front_during_a_return() {
    let _lifecycle = lifecycle();
    let unpinned = crate::recording::queue::test_take();
    let older_takes_app = || {
        Some(ContextHint {
            app_name: Some("Notes".into()),
            ..ContextHint::default()
        })
    };
    let returning = return_in_progress();
    assert_eq!(crate::writing::take_app(unpinned, older_takes_app), None);
    drop(returning);
    assert_eq!(
        crate::writing::take_app(unpinned, older_takes_app),
        older_takes_app()
    );
}

/// Tests that hold a return open share the lock the tests reading the app in
/// front take, so neither sees the other's return.
fn lifecycle() -> std::sync::MutexGuard<'static, ()> {
    crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// One test, so no other test's return is in progress while it runs.
#[test]
fn a_new_take_captures_only_after_a_return_gives_focus_back() {
    let _lifecycle = lifecycle();
    let gate = return_in_progress();
    let (waiting, entered) = std::sync::mpsc::channel();
    let capture = std::thread::spawn(|| {
        let mut waiting = Some(waiting);
        read_after_return_wait(
            Duration::from_secs(30),
            || (),
            || {
                if let Some(waiting) = waiting.take() {
                    let _ = waiting.send(());
                }
            },
        )
    });
    entered.recv_timeout(Duration::from_secs(10)).unwrap();
    drop(gate);
    assert_eq!(capture.join().unwrap(), Some(()));

    // A return that outlasts the wait leaves nothing captured, never its field.
    let gate = return_in_progress();
    let (field, window) = capture_within::<()>(Duration::ZERO, || panic!("read during a return"));
    assert!(field.is_none() && window.is_none());
    drop(gate);
}

#[test]
fn cancelling_a_return_waiter_does_not_release_the_workers_cursor() {
    let _lifecycle = lifecycle();
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
        .block_on(async {
            let gate = return_in_progress();
            let (started, entered) = tokio::sync::oneshot::channel();
            let (release, released) = std::sync::mpsc::channel();
            let worker = tokio::task::spawn_blocking(move || {
                started.send(()).unwrap();
                released.recv_timeout(Duration::from_secs(10)).unwrap();
                drop(gate);
            });
            entered.await.unwrap();
            worker.abort();
            drop(worker);
            assert!(cursor_for_paste(false).await.is_none());
            let next = cursor_for_paste(true);
            tokio::pin!(next);
            tokio::select! {
                biased;
                _ = &mut next => panic!("newest take ran during a return"),
                _ = std::future::ready(()) => {}
            }
            release.send(()).unwrap();
            let cursor = next.await.unwrap();
            assert!(cursor_for_paste(false).await.is_none());
            drop(cursor);
            assert!(cursor_for_paste(false).await.is_some());
        });
}

#[test]
fn an_unconfirmed_give_back_needs_evidence_that_focus_left() {
    let mut window = None;
    let first = || Some(Focus::new(1, "1"));
    let second = || Some(Focus::new(1, "2"));
    assert!(!left_borrowed_field(None, &mut window, None));
    assert!(!left_borrowed_field(None, &mut window, first()));
    assert!(!left_borrowed_field(None, &mut window, first()));
    assert!(!left_borrowed_field(
        Some(ElementFocus::SameField),
        &mut window,
        second()
    ));
    assert!(left_borrowed_field(None, &mut window, second()));
    // An element read without a validated front window fails closed.
    assert!(!left_borrowed_field(
        Some(ElementFocus::OtherFieldInSameWindow),
        &mut window,
        None
    ));
    assert!(!left_borrowed_field(
        Some(ElementFocus::DifferentWindow),
        &mut window,
        None
    ));
    // A different-window element read (e.g. transient C -> B -> C) cannot clear
    // UNCONFIRMED when the validated front window is still the borrowed window.
    assert!(!left_borrowed_field(
        Some(ElementFocus::DifferentWindow),
        &mut window,
        first()
    ));
    // Only a different element owned by the same window (or a different front
    // window) proves departure.
    assert!(left_borrowed_field(
        Some(ElementFocus::DifferentWindow),
        &mut window,
        second()
    ));
    assert!(left_borrowed_field(
        Some(ElementFocus::OtherFieldInSameWindow),
        &mut window,
        first()
    ));
}

#[test]
fn validation_at_b_cannot_clear_an_ambiguous_request_at_c_even_if_c_returns() {
    let c = || Some(Focus::new(1, "C"));
    let b = || Some(Focus::new(1, "B"));
    let mut borrowed = c();
    // Requested at C; validation runs at B; the caller sees C again.
    assert!(validated_observation(false, c(), b, || (None, b())).is_none());
    // Even matching bookends cannot justify a different window in the middle.
    assert!(validated_observation(false, c(), c, || (None, b())).is_none());
    // Unbound or mismatched middle window fails closed on both immediate and waiting paths.
    assert!(validated_observation(false, c(), c, || (
        Some(ElementFocus::OtherFieldInSameWindow),
        None
    ))
    .is_none());
    assert!(validated_observation(false, c(), c, || (
        Some(ElementFocus::OtherFieldInSameWindow),
        b()
    ))
    .is_none());
    assert!(validated_observation(true, None, c, || (
        Some(ElementFocus::OtherFieldInSameWindow),
        None
    ))
    .is_none());
    assert!(validated_observation(true, None, c, || (
        Some(ElementFocus::OtherFieldInSameWindow),
        b()
    ))
    .is_none());
    // Waiting path also fails closed if the window shifts after observe or is unreadable.
    let mut seq = [c(), b()].into_iter();
    assert!(validated_observation(
        true,
        None,
        || seq.next().flatten(),
        || (Some(ElementFocus::OtherFieldInSameWindow), c())
    )
    .is_none());
    assert!(validated_observation(
        true,
        None,
        || None,
        || (Some(ElementFocus::DifferentWindow), b())
    )
    .is_none());
    // Even if a transient C -> B -> C switch happens entirely inside the C
    // bookends, the element read during B belongs to B (DifferentWindow), so
    // it cannot clear UNCONFIRMED when front is back at C.
    for wait in [false, true] {
        let req = (!wait).then(c).flatten();
        let (focused, front) =
            validated_observation(wait, req, c, || (Some(ElementFocus::DifferentWindow), c()))
                .unwrap();
        assert!(!left_borrowed_field(focused, &mut borrowed, front));
    }
    // Same-window departure (another field owned by C) with stable C bookends succeeds.
    let (focused, front) = validated_observation(false, c(), c, || {
        (Some(ElementFocus::OtherFieldInSameWindow), c())
    })
    .unwrap();
    assert!(left_borrowed_field(focused, &mut borrowed, front));
    // Waiting path at different window B succeeds.
    let (focused, front) =
        validated_observation(true, None, b, || (Some(ElementFocus::DifferentWindow), b()))
            .unwrap();
    assert!(left_borrowed_field(focused, &mut borrowed, front));
    // Unreadable element at C still keeps borrowed C unconfirmed.
    let (focused, front) = validated_observation(false, c(), c, || (None, c())).unwrap();
    assert!(!left_borrowed_field(focused, &mut borrowed, front));
    // A fresh explicit request at B can confirm departure.
    let (focused, front) = validated_observation(false, b(), b, || (None, b())).unwrap();
    assert!(left_borrowed_field(focused, &mut borrowed, front));
}

#[test]
fn a_partial_raise_cannot_seed_a_later_takes_destination() {
    let _lifecycle = lifecycle();
    let window = || Some(Focus::new(1, "1"));
    let mut gate = Gate::close(CURSOR.try_lock().unwrap());
    *gate.cursor = Some(Borrowed {
        field: None,
        window: window(),
    });
    drop(gate);
    assert!(!capture_allowed(|field| {
        assert!(field.is_none());
        (None, window())
    }));
    assert!(!capture_allowed(|_| (None, None)));
    assert!(!capture_allowed(|_| (
        Some(ElementFocus::OtherFieldInSameWindow),
        None
    )));
    assert!(!capture_allowed(|_| (
        Some(ElementFocus::DifferentWindow),
        window()
    )));
    assert!(capture_allowed(|_| (None, Some(Focus::new(1, "2")))));
    let _paste = CURSOR.try_lock().unwrap();
    assert!(capture_allowed(|_| panic!(
        "ordinary paste is not a return"
    )));
}

/// P1 on the Windows laptop (9 Dec): focus went back while the posted paste
/// was still queued, and the paste landed in the window the user was in.
#[test]
fn after_a_posted_paste_focus_stays_on_the_field_before_it_goes_back() {
    let given_back_after = |posted, expected_wait| {
        let waited = std::cell::Cell::new(None);
        let mut returned = false;
        after_paste(
            posted,
            |duration| waited.set(Some(duration)),
            || {
                assert_eq!(waited.get(), expected_wait);
                returned = true;
            },
        );
        assert!(returned);
    };
    given_back_after(true, Some(PASTE_LANDS));
    given_back_after(false, None);
}
