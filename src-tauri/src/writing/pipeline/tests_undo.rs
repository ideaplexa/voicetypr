//! What the Undo shortcut is armed with after a take.
use super::deterministic::{
    restore_pre_edit_text, run_deterministic_stages_with_pre_edit, undo_payload,
};
use super::tests_shared::*;
use crate::insertion::swap_back::{UndoOrigin, UndoPayload};

/// A Polish-off take with voice commands on, through the real stages.
fn take(said: &str) -> (String, Option<UndoPayload>) {
    let settings = WritingSettings {
        editing_commands: true,
        ..Default::default()
    };
    let (library, pre_edit) =
        run_deterministic_stages_with_pre_edit(said, false, Some("en"), &settings, &mut Vec::new());
    let format = |text: &str| Some(format_with_fillers(text, false));
    let final_text = format(&library.text).unwrap();
    let undo = undo_payload(false, None, pre_edit.as_deref(), &final_text, |pre_edit| {
        restore_pre_edit_text(pre_edit, Some("en"), "en", false, &settings, format)
    });
    (final_text, undo)
}

#[test]
fn every_deleting_command_arms_the_formatted_pre_edit_text() {
    // The spoken command stays in the restored text, as in History, so a
    // misheard command loses nothing.
    for (said, command) in [
        (
            "send the draft to Alex scratch that send it to Sam",
            "scratch that",
        ),
        ("hello world delete last word", "delete last word"),
        (
            "first point is speed. second point is cost. delete last sentence",
            "delete last sentence",
        ),
    ] {
        let (final_text, undo) = take(said);
        let undo = undo.expect(said);
        assert_eq!(undo.origin, UndoOrigin::InlineEdit, "{said}");
        assert_eq!(undo.text, format_with_fillers(said, false), "{said}");
        assert!(undo.text.to_lowercase().contains(command), "{said}");
        assert_ne!(undo.text, final_text, "{said}");
    }
}

#[test]
fn commands_that_delete_nothing_arm_nothing() {
    for said in [
        "line one new line line two",
        "para one new paragraph para two",
        "he said literal scratch that",
    ] {
        let (final_text, undo) = take(said);
        assert_ne!(final_text, said, "the command should have run");
        assert_eq!(undo, None, "{said}");
    }
}

#[test]
fn a_fully_scratched_take_arms_nothing() {
    let (final_text, undo) = take("first point is speed. delete last sentence");
    assert_eq!(final_text, "");
    assert_eq!(undo, None);
}

#[test]
fn polish_wins_over_a_voice_edit_even_when_it_changed_nothing() {
    let restore = |_: &str| -> String { panic!("a polished take never restores a voice edit") };
    let polish = |before: &str| {
        undo_payload(
            true,
            Some(before.to_string()),
            Some("hello world delete last word"),
            "Hello.",
            restore,
        )
    };
    let undo = polish("hello").unwrap();
    assert_eq!(
        (undo.origin, undo.text.as_str()),
        (UndoOrigin::Polish, "hello")
    );
    assert_eq!(polish("Hello."), None);
}

#[test]
fn a_restore_equal_to_the_delivered_text_arms_nothing() {
    let undo = undo_payload(false, None, Some("before"), "same", |_| "same".into());
    assert_eq!(undo, None);
}

#[test]
fn only_a_polish_payload_offers_its_text_and_debug_hides_it() {
    for (origin, expected) in [
        (UndoOrigin::Polish, Some("private words")),
        (UndoOrigin::InlineEdit, None),
    ] {
        let undo = UndoPayload {
            text: "private words".into(),
            origin,
        };
        assert_eq!(undo.polish_text(), expected);
        assert!(!format!("{undo:?}").contains("private"));
    }
}
