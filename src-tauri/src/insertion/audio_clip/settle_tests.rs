use super::*;

type Settled = (Result<Result<PasteOutcome, HeldReason>, String>, bool);

const UNPASTED: [PasteOutcome; 2] = [PasteOutcome::LeftInClipboard, PasteOutcome::NoPermission];

fn discarded(restore_now: bool) -> Settled {
    (Err("Dictation discarded".to_string()), restore_now)
}

#[test]
fn an_unposted_hold_restores_now_and_wins_over_cancel_and_ownership() {
    for outcome in UNPASTED {
        let settled =
            settle_audio_clip(outcome, Some(HeldReason::NotInFront), true, false, || false);
        assert_eq!(settled, (Ok(Err(HeldReason::NotInFront)), true));
    }
}

#[test]
fn a_cancel_restores_now_only_while_no_key_went() {
    for outcome in UNPASTED {
        for owned in [true, false] {
            let unposted = settle_audio_clip(outcome, None, true, false, || owned);
            assert_eq!(unposted, discarded(true));
            let posted = settle_audio_clip(outcome, None, true, true, || owned);
            assert_eq!(posted, discarded(false));
        }
    }
}

#[test]
fn a_lost_clipboard_is_an_error_that_restores_nothing() {
    for outcome in UNPASTED {
        assert_eq!(
            settle_audio_clip(outcome, None, false, false, || false),
            (Err("Clipboard changed before paste".to_string()), false)
        );
        assert_eq!(
            settle_audio_clip(outcome, None, false, true, || false),
            (Err("Clipboard changed after paste".to_string()), false)
        );
    }
}

#[test]
fn a_hold_after_the_key_is_not_reported_as_held() {
    let settled = settle_audio_clip(
        PasteOutcome::LeftInClipboard,
        Some(HeldReason::NotInFront),
        false,
        true,
        || true,
    );
    assert_eq!(settled, (Ok(Ok(PasteOutcome::LeftInClipboard)), false));
}

#[test]
fn a_confirmed_paste_stays_pasted() {
    let settled = settle_audio_clip(
        PasteOutcome::Pasted,
        Some(HeldReason::NotInFront),
        true,
        true,
        || false,
    );
    assert_eq!(settled, (Ok(Ok(PasteOutcome::Pasted)), false));
}

#[test]
fn a_clip_still_on_the_clipboard_is_left_for_a_manual_paste() {
    for outcome in UNPASTED {
        for may_have_posted in [false, true] {
            let settled = settle_audio_clip(outcome, None, false, may_have_posted, || true);
            assert_eq!(settled, (Ok(Ok(outcome)), false));
        }
    }
}

#[test]
fn a_cancel_after_the_key_is_a_failed_paste_not_a_discard() {
    assert_eq!(map_clip_error(true, true), PasteError::Failed);
    assert_eq!(map_clip_error(false, true), PasteError::Discarded);
    assert_eq!(map_clip_error(false, false), PasteError::Failed);
    assert_eq!(map_clip_error(true, false), PasteError::Failed);
}
