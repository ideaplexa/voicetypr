use super::*;
use crate::transcription::stream::{Admit, StreamSessionGate};

fn policy(spoken_punctuation: bool) -> PreviewDisplayPolicy {
    PreviewDisplayPolicy {
        editing_commands: true,
        spoken_punctuation,
        language: Some("en".into()),
        verbatim_spacing: false,
    }
}

fn partial(committed: &str, tentative: &str) -> TranscriptionStreamEvent {
    TranscriptionStreamEvent::Partial {
        session_id: 7,
        revision: 1,
        committed: committed.into(),
        tentative: tentative.into(),
    }
}

fn shown_with(committed: &str, tentative: &str, policy: &PreviewDisplayPolicy) -> (String, String) {
    let display = PillStreamEventPayload::new(partial(committed, tentative), policy)
        .display
        .expect("editing commands project every partial");
    (display.committed, display.tentative)
}

fn shown(committed: &str, tentative: &str) -> String {
    let (committed, tentative) = shown_with(committed, tentative, &policy(false));
    committed + &tentative
}

#[test]
fn a_command_split_across_committed_and_tentative_applies() {
    assert_eq!(
        shown("send the draft to Alex ", "scratch that send it to Sam"),
        "send it to Sam"
    );
}

#[test]
fn a_revised_tentative_command_restores_the_words() {
    assert_eq!(shown("hello ", "scratch that"), "");
    assert_eq!(shown("hello ", "scratching"), "hello scratching");
}

#[test]
fn deleting_everything_is_an_explicit_empty_display() {
    assert_eq!(
        PillStreamEventPayload::new(partial("hello", "scratch that"), &policy(false)).display,
        Some(PillPreviewDisplay {
            committed: String::new(),
            tentative: String::new(),
        })
    );
}

#[test]
fn escapes_and_chained_edits_match_the_final_text() {
    assert_eq!(
        shown("say literal scratch that please", ""),
        "say scratch that please"
    );
    assert_eq!(
        shown("alpha. beta. gamma scratch that scratch that", ""),
        "alpha."
    );
}

#[test]
fn preview_and_final_text_share_the_editing_stages() {
    let settings = crate::writing::WritingSettings {
        editing_commands: true,
        spoken_punctuation: true,
        ..Default::default()
    };
    // A period word converts only at a phrase end, so mid-phrase it is prose
    // and "scratch that" takes it too.
    for (said, written) in [
        ("hello, period, send it scratch that", "hello."),
        ("hello period send it scratch that", ""),
    ] {
        let final_text = crate::writing::run_deterministic_stages(
            said,
            false,
            Some("en"),
            &settings,
            &mut Vec::new(),
        )
        .text;
        let (committed, tentative) = shown_with(said, "", &policy(true));
        assert_eq!(committed + &tentative, final_text);
        assert_eq!(final_text, written);
    }
}

#[test]
fn line_breaks_are_drawn_as_marks_on_one_line() {
    for spoken in [true, false] {
        let (committed, tentative) = shown_with("line one new line line two", "", &policy(spoken));
        assert_eq!(committed + &tentative, "line one ↵ line two");
        let (committed, tentative) =
            shown_with("line one new paragraph line two", "", &policy(spoken));
        assert_eq!(committed + &tentative, "line one ¶ line two");
    }
    assert_eq!(
        shown_with("line one", "new line line two", &policy(false)),
        ("line one".into(), " ↵ line two".into())
    );
}

#[test]
fn a_tentative_only_engine_projects_its_tail() {
    assert_eq!(
        shown_with("", "foo bar delete last word", &policy(false)),
        (String::new(), "foo".into())
    );
}

#[test]
fn spacing_follows_the_engine() {
    assert_eq!(shown("hello", "world"), "hello world");
    assert_eq!(shown("hello", ", world"), "hello, world");
    let verbatim = PreviewDisplayPolicy {
        verbatim_spacing: true,
        ..policy(false)
    };
    assert_eq!(
        shown_with("transcr", "iption", &verbatim),
        ("transcr".into(), "iption".into())
    );
}

#[test]
fn editing_off_leaves_the_event_alone() {
    let off = PreviewDisplayPolicy {
        spoken_punctuation: true,
        ..Default::default()
    };
    let payload = PillStreamEventPayload::new(partial("hello scratch that", ""), &off);
    assert_eq!(payload.display, None);
    assert_eq!(payload.event, partial("hello scratch that", ""));
    assert_eq!(
        serde_json::to_value(payload).unwrap(),
        serde_json::json!({
            "type": "partial", "session_id": 7, "revision": 1,
            "committed": "hello scratch that", "tentative": ""
        })
    );
}

#[test]
fn the_display_rides_beside_the_raw_fields() {
    let payload = PillStreamEventPayload::new(partial("hello scratch that", ""), &policy(false));
    assert_eq!(
        serde_json::to_value(payload).unwrap(),
        serde_json::json!({
            "type": "partial", "session_id": 7, "revision": 1,
            "committed": "hello scratch that", "tentative": "",
            "display": { "committed": "", "tentative": "" }
        })
    );
}

#[test]
fn a_shrunken_display_does_not_loosen_the_stream_gate() {
    let mut gate = StreamSessionGate::new(7);
    let event = partial("hello scratch that", "");
    assert_eq!(gate.admit(&event), Admit::Accept);
    let payload = PillStreamEventPayload::new(event.clone(), &policy(false));
    assert_eq!(payload.event, event);
    assert_eq!(gate.admit(&payload.event), Admit::StaleRevision);
}
