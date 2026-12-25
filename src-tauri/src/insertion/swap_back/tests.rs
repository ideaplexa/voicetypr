use super::capture::command_copy_fallback;
use super::*;

fn record(text: &str) -> SwapRecord<()> {
    SwapRecord {
        generation: 7,
        posted_at: Instant::now(),
        key_downs: 3,
        watcher_epoch: 1,
        focus: Focus::new(1, "field-window"),
        field: (),
        before: Snapshot {
            caret: 2,
            length: 6,
            context_hash: Some(0x1111),
        },
        pasted_utf16_len: text.encode_utf16().count(),
        inserted_text: text.into(),
        replacement_text: "private original".into(),
        is_terminal: false,
        mode: SwapMode::SwapToReplacement(UndoOrigin::Polish),
    }
}
fn valid() -> Guards {
    Guards {
        busy: false,
        secure: false,
        watching: true,
        keys: 3,
        focused: Some(true),
        now: Instant::now(),
    }
}
#[test]
fn only_a_current_unmodified_receipt_authorizes_a_swap() {
    use SwapSkipped::*;
    let r = record("edited");
    let g = valid();
    assert_eq!(decide(Some(&r), g), Ok(()));
    assert_eq!(decide::<()>(None, g), Err(NothingToUndo));
    for (guards, reason) in [
        (Guards { busy: true, ..g }, Busy),
        (Guards { secure: true, ..g }, SecureInput),
        (
            Guards {
                watching: false,
                ..g
            },
            NotWatching,
        ),
        (Guards { keys: 4, ..g }, TypedSince),
        (Guards { focused: None, ..g }, CantVerify),
        (
            Guards {
                focused: Some(false),
                ..g
            },
            FocusChanged,
        ),
        (
            Guards {
                now: r.posted_at + WINDOW + POLL,
                ..g
            },
            Expired,
        ),
    ] {
        assert_eq!(decide(Some(&r), guards), Err(reason))
    }
}
#[test]
fn terminal_never_arms_or_dispatches() {
    let mut r = record("command");
    r.is_terminal = true;
    let mut keys = 0;
    assert_eq!(
        decide(Some(&r), valid()).map(|_| keys += 1),
        Err(SwapSkipped::Terminal)
    );
    assert_eq!(keys, 0);
    let after = r.before.plus(r.pasted_utf16_len);
    assert!(confirm_receipt(r, after).is_none());
}
#[test]
fn exact_caret_and_document_delta_in_utf16_are_required() {
    for (text, units) in [
        ("abc", 3),
        ("😃", 2),
        ("日本", 2),
        ("a\nb", 3),
        ("a\r\nb", 4),
    ] {
        let after = Snapshot {
            caret: 2 + units,
            length: 6 + units,
            context_hash: None,
        };
        assert!(confirm_receipt(record(text), Some(after)).is_some());
        for wrong in [
            None,
            Some(Snapshot {
                caret: after.caret - 1,
                ..after
            }),
            Some(Snapshot {
                length: after.length + 1,
                ..after
            }),
        ] {
            assert!(confirm_receipt(record(text), wrong).is_none());
        }
    }
    assert!(confirm_receipt(record(""), Some(record("").before)).is_none());
}
#[test]
fn undo_requires_both_original_measurements() {
    let before = Snapshot {
        caret: 2,
        length: 6,
        context_hash: Some(0xabcd),
    };
    let after = before.plus(4).unwrap();
    for (actual, expected) in [
        (Some(before), UndoCheck::Restored),
        (
            Some(Snapshot {
                caret: 2,
                length: 6,
                context_hash: Some(0xdead),
            }),
            UndoCheck::RemovedMore,
        ),
        (Some(after), UndoCheck::Untouched),
        (
            Some(Snapshot {
                caret: 1,
                length: 5,
                context_hash: Some(0xabcd),
            }),
            UndoCheck::RemovedMore,
        ),
        (
            Some(Snapshot {
                caret: 3,
                length: 6,
                context_hash: Some(0xabcd),
            }),
            UndoCheck::Unmeasurable,
        ),
        (None, UndoCheck::Unmeasurable),
    ] {
        assert_eq!(
            check_undo(
                before,
                after,
                actual,
                SwapMode::SwapToReplacement(UndoOrigin::Polish)
            ),
            expected
        )
    }
}
#[test]
fn replace_snapshot_math_accounts_for_the_removed_selection() {
    let before = Snapshot {
        caret: 4,
        length: 10,
        context_hash: Some(0xabcd),
    };
    for ((replaced, pasted), caret, length) in [
        ((3, 6), 10, 13),
        ((6, 2), 6, 6),
        ((4, 4), 8, 10),
        ((0, 5), 9, 15),
    ] {
        assert_eq!(
            before.after_replace(replaced, pasted),
            Some(Snapshot {
                caret,
                length,
                context_hash: None,
            })
        );
    }
    assert_eq!(before.after_replace(7, 1), None);
    assert_eq!(before.after_replace(11, 1), None);
    assert_eq!(
        Snapshot {
            caret: usize::MAX,
            ..before
        }
        .after_replace(0, 1),
        None
    );
    assert_eq!(
        Snapshot {
            caret: 0,
            length: usize::MAX,
            ..before
        }
        .after_replace(0, 1),
        None
    );
}
#[test]
fn command_receipt_requires_the_replacement_delta_not_plain_insertion_math() {
    let mut r = record("abcdef");
    r.before = Snapshot {
        caret: 2,
        length: 10,
        context_hash: Some(0xabcd),
    };
    r.mode = SwapMode::UndoOnly {
        replaced_utf16_len: 4,
    };
    let after = r.before.after_replace(4, 6).unwrap();
    assert!(confirm_receipt(r, Some(after)).is_some());

    let mut wrong = record("abcdef");
    wrong.before = Snapshot {
        caret: 2,
        length: 10,
        context_hash: Some(0xabcd),
    };
    wrong.mode = SwapMode::UndoOnly {
        replaced_utf16_len: 4,
    };
    let wrong_before = wrong.before;
    assert!(confirm_receipt(wrong, wrong_before.plus(6)).is_none());
}
#[test]
fn command_undo_accepts_the_restored_selection_at_either_endpoint() {
    let before = Snapshot {
        caret: 2,
        length: 10,
        context_hash: Some(0xabcd),
    };
    let mode = SwapMode::UndoOnly {
        replaced_utf16_len: 4,
    };
    let after = before.after_replace(4, 6).unwrap();
    let selection_end = Snapshot { caret: 6, ..before };
    for (actual, expected) in [
        (Some(before), UndoCheck::Restored),
        (Some(selection_end), UndoCheck::Restored),
        (
            Some(Snapshot {
                context_hash: Some(0xdead),
                ..before
            }),
            UndoCheck::RemovedMore,
        ),
        (Some(after), UndoCheck::Untouched),
        (
            Some(Snapshot {
                caret: 2,
                length: 9,
                context_hash: Some(0xabcd),
            }),
            UndoCheck::RemovedMore,
        ),
        (
            Some(Snapshot {
                caret: 7,
                length: 10,
                context_hash: Some(0xabcd),
            }),
            UndoCheck::Unmeasurable,
        ),
        (None, UndoCheck::Unmeasurable),
    ] {
        assert_eq!(check_undo(before, after, actual, mode), expected)
    }
}
#[test]
fn generate_undo_requires_the_collapsed_before_position() {
    let before = Snapshot {
        caret: 2,
        length: 6,
        context_hash: Some(0xabcd),
    };
    let mode = SwapMode::UndoOnly {
        replaced_utf16_len: 0,
    };
    let after = before.after_replace(0, 4).unwrap();
    assert_eq!(
        check_undo(before, after, Some(before), mode),
        UndoCheck::Restored
    );
    assert_eq!(
        check_undo(before, after, Some(after), mode),
        UndoCheck::Untouched
    );
    assert_eq!(
        check_undo(before, after, Some(Snapshot { caret: 3, ..before }), mode,),
        UndoCheck::Unmeasurable
    );
}
#[test]
fn equal_length_command_undo_uses_the_hash_to_break_the_position_tie() {
    let before = Snapshot {
        caret: 2,
        length: 10,
        context_hash: Some(0xabcd),
    };
    let mode = SwapMode::UndoOnly {
        replaced_utf16_len: 4,
    };
    let after = before.after_replace(4, 4).unwrap();
    assert_eq!(after.caret, 6);
    assert_eq!(after.length, before.length);
    for (hash, expected) in [
        (Some(0xabcd), UndoCheck::Restored),
        (Some(0xdead), UndoCheck::Untouched),
        (None, UndoCheck::Unmeasurable),
    ] {
        assert_eq!(
            check_undo(
                before,
                after,
                Some(Snapshot {
                    context_hash: hash,
                    ..after
                }),
                mode,
            ),
            expected
        );
    }
}
#[test]
fn command_undo_removed_more_uses_the_smaller_before_or_after_length() {
    let before = Snapshot {
        caret: 2,
        length: 10,
        context_hash: Some(0xabcd),
    };
    let mode = SwapMode::UndoOnly {
        replaced_utf16_len: 6,
    };
    let after = before.after_replace(6, 2).unwrap();
    assert_eq!(after.length, 6);
    assert_eq!(
        check_undo(
            before,
            after,
            Some(Snapshot {
                caret: 2,
                length: 5,
                context_hash: Some(0xabcd),
            }),
            mode,
        ),
        UndoCheck::RemovedMore
    );
}
#[test]
fn command_copy_fallback_exists_only_for_a_changed_nonempty_selection() {
    use SwapSkipped::*;
    let copy = command_copy_fallback(9, "rewritten", Some("original"), Expired).unwrap();
    assert_eq!(copy.generation, 9);
    assert_eq!(copy.text, "original");
    assert_eq!(copy.reason, Expired);
    for original in [None, Some("")] {
        assert!(command_copy_fallback(9, "generated", original, Expired).is_none());
    }
    assert!(command_copy_fallback(9, "same", Some("same"), Expired).is_none());
    for reason in [
        Expired,
        TypedSince,
        FocusChanged,
        Terminal,
        CantVerify,
        SecureInput,
        NotWatching,
    ] {
        assert!(reason.offers_copy());
    }
    for reason in [NothingToUndo, Busy, UncertainWrite] {
        assert!(!reason.offers_copy());
    }
}
#[test]
fn debug_omits_both_payloads_and_window() {
    let r = record("private polish");
    let debug = format!("{r:?}");
    for private in [&r.inserted_text, &r.replacement_text, &r.focus.window_id] {
        assert!(!debug.contains(private))
    }
}

#[test]
fn the_consumed_receipt_names_what_was_undone() {
    use crate::outcome::Changed;
    for (mode, changed) in [
        (
            SwapMode::SwapToReplacement(UndoOrigin::Polish),
            Changed::SwappedToUnpolished,
        ),
        (
            SwapMode::UndoOnly {
                replaced_utf16_len: 3,
            },
            Changed::SwappedToUnpolished,
        ),
        (
            SwapMode::SwapToReplacement(UndoOrigin::InlineEdit),
            Changed::VoiceEditUndone,
        ),
    ] {
        assert_eq!(mode.changed(), changed, "{mode:?}");
    }
}

#[test]
fn delivery_rewrites_keep_the_undo_origin() {
    // The three rewrites delivery applies: agent note, leading and trailing space.
    for origin in [UndoOrigin::Polish, UndoOrigin::InlineEdit] {
        let undo = UndoPayload {
            text: "words.".into(),
            origin,
        }
        .map_text(|text| format!("Note: {text}"))
        .map_text(|text| format!(" {text}"))
        .map_text(|text| crate::commands::text::ensure_trailing_sentence_space(&text));
        assert_eq!(undo.text, " Note: words. ");
        assert_eq!(undo.origin, origin);
    }
}
