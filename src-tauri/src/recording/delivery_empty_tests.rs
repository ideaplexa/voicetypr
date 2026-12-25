//! A take that voice edits emptied must not reach the clipboard or the cursor.
use super::*;
use crate::commands::audio::begin_recording_generation;

fn after_voice_edits(said: &str) -> (String, Option<String>) {
    let settings = crate::writing::WritingSettings {
        editing_commands: true,
        spoken_punctuation: true,
        ..Default::default()
    };
    let (library, pre_edit_text) = crate::writing::run_deterministic_stages_with_pre_edit(
        said,
        false,
        Some("en"),
        &settings,
        &mut Vec::new(),
    );
    (library.text, pre_edit_text)
}

fn lifecycle_lock() -> std::sync::MutexGuard<'static, ()> {
    crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

#[test]
fn a_fully_scratched_take_inserts_nothing_and_still_reaches_history() {
    let _lock = lifecycle_lock();
    let state = AppState::new();
    let generation = begin_recording_generation();
    let (text, pre_edit) = after_voice_edits("send the draft to Alex scratch that");
    assert_eq!(text, "");
    assert!(pre_edit.is_some(), "History needs the words to give back");

    // `Some` returns before auto-paste is read, so neither paste nor copy runs.
    let delivery = nothing_to_insert(&state, generation, &text).expect("nothing to insert");
    assert_eq!(delivery, Delivery::NothingToInsert);
    assert!(delivery.history_eligible(&state, generation));
    assert!(!delivery.may_have_posted());
    assert_eq!(
        delivery.analytics_outcome(),
        crate::product_analytics::DeliveryOutcome::NotAttempted
    );
    assert_eq!(failure_after_history(delivery, true), None);
}

#[test]
fn words_and_spoken_line_breaks_are_still_inserted() {
    let _lock = lifecycle_lock();
    let state = AppState::new();
    let generation = begin_recording_generation();
    for said in ["send the draft to Alex", "new line", "new paragraph"] {
        let (text, _) = after_voice_edits(said);
        assert_eq!(nothing_to_insert(&state, generation, &text), None, "{said}");
    }
}

#[test]
fn only_text_or_a_line_break_is_insertable() {
    for text in ["", "   ", "\t"] {
        assert!(!has_insertable_text(text), "{text:?}");
    }
    for text in ["a", "\n", "\n\n"] {
        assert!(has_insertable_text(text), "{text:?}");
    }
}

#[test]
fn a_cancelled_empty_take_is_discarded() {
    let _lock = lifecycle_lock();
    let state = AppState::new();
    let generation = begin_recording_generation();
    state.request_cancellation();
    assert_eq!(
        nothing_to_insert(&state, generation, ""),
        Some(Delivery::Discarded)
    );
}
