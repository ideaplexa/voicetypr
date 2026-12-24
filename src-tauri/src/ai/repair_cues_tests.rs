use super::*;
use crate::ai::prompts::EnhancementPreset;
use crate::ai::skip::should_skip;
use transcript_text::disfluency::DisfluencyPolicy;
use transcript_text::InlineEditPhraseKind;

fn skips(input: &str) -> bool {
    should_skip(
        input,
        EnhancementPreset::CleanDictation,
        Some("en"),
        DisfluencyPolicy::RemoveHesitations,
    )
}

#[test]
fn every_inline_edit_phrase_runs_polish() {
    for kind in InlineEditPhraseKind::all() {
        for phrase in kind.phrases() {
            let input = format!("Ship it today {phrase} tomorrow.");
            assert!(!skips(&input), "{input}");
        }
    }
}

#[test]
fn spaced_hyphen_after_wait_is_a_take_back() {
    for input in ["Monday wait - Tuesday.", "Wait - Tuesday."] {
        assert!(has_repair_wait(&input.to_lowercase()), "{input}");
        assert!(!skips(input), "{input}");
    }
    for input in ["Add them to the wait-list.", "I will wait here."] {
        assert!(!has_repair_wait(&input.to_lowercase()), "{input}");
        assert!(skips(input), "{input}");
    }
}

#[test]
fn cancel_that_is_a_take_back_only_at_the_end_of_a_clause() {
    for input in [
        "Send it Monday, cancel that, Friday.",
        "Send it Monday. Cancel that.",
        "Send it Monday, cancel that - Friday.",
        "Send it Monday, cancel that — Friday.",
    ] {
        assert!(!skips(input), "{input}");
    }
    for input in ["Please cancel that meeting.", "Use the blue one instead."] {
        assert!(skips(input), "{input}");
    }
    assert!(has_clause_ending_cancel_that("cancel that"));
    assert!(!has_clause_ending_cancel_that("cancel that-day pass."));
    assert!(!has_clause_ending_cancel_that("cancel thatch."));
}

#[test]
fn escaped_command_words_still_run_polish_after_deterministic_stages() {
    let settings = crate::writing::WritingSettings {
        editing_commands: true,
        ..Default::default()
    };
    let library = crate::writing::run_deterministic_stages(
        "Please say literal scratch that.",
        false,
        Some("en"),
        &settings,
        &mut Vec::new(),
    );
    assert_eq!(library.text, "Please say scratch that.");
    assert!(!skips(&library.text));
}
