use super::*;

#[test]
fn only_successful_dictation_copy_emits_content_free_copied_outcome() {
    assert!(dictation_copy_payload(None, 38, false).is_none());
    assert!(dictation_copy_payload(Some(false), 38, false).is_none());
    let payload = dictation_copy_payload(Some(true), 38, false).unwrap();
    assert_eq!(
        serde_json::to_value(payload).unwrap(),
        serde_json::json!({ "outcome": "copied", "words": 38, "polished": false })
    );
}

#[test]
fn paste_outcomes_map_to_content_free_payloads() {
    for (outcome, expected) in [
        (PasteOutcome::Pasted, "pasted"),
        (PasteOutcome::LeftInClipboard, "copied"),
        (PasteOutcome::NoPermission, "no_permission"),
    ] {
        let payload = paste_outcome_payload(&outcome, 38, false);
        let value = serde_json::to_value(payload).unwrap();
        assert_eq!(value["outcome"], expected);
        assert_eq!(value["words"], 38);
        let keys: Vec<_> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, vec!["outcome", "polished", "words"]);
        assert!(value.get("text").is_none());
    }
}

#[test]
fn polished_provenance_survives_every_delivery_outcome() {
    for outcome in [
        PasteOutcome::Pasted,
        PasteOutcome::LeftInClipboard,
        PasteOutcome::NoPermission,
    ] {
        for polished in [true, false] {
            let value = serde_json::to_value(paste_outcome_payload(&outcome, 1, polished)).unwrap();
            assert_eq!(value["polished"], polished);
            assert_eq!(value.as_object().unwrap().len(), 3);
        }
    }
}

#[test]
fn sentence_end_gets_trailing_space() {
    assert_eq!(
        ensure_trailing_sentence_space("Hello world."),
        "Hello world. "
    );
}

#[test]
fn exclamation_gets_trailing_space() {
    assert_eq!(
        ensure_trailing_sentence_space("That's great!"),
        "That's great! "
    );
}

#[test]
fn question_mark_gets_trailing_space() {
    assert_eq!(
        ensure_trailing_sentence_space("How are you?"),
        "How are you? "
    );
}

#[test]
fn existing_trailing_spaces_normalize_to_one() {
    assert_eq!(
        ensure_trailing_sentence_space("Hello world.   "),
        "Hello world. "
    );
}

#[test]
fn no_sentence_end_no_space() {
    assert_eq!(ensure_trailing_sentence_space("Hello world"), "Hello world");
}

#[test]
fn comma_no_space() {
    assert_eq!(
        ensure_trailing_sentence_space("Hello world,"),
        "Hello world,"
    );
}

#[test]
fn url_no_space() {
    assert_eq!(
        ensure_trailing_sentence_space("Visit https://example.com."),
        "Visit https://example.com."
    );
}

#[test]
fn email_no_space() {
    assert_eq!(
        ensure_trailing_sentence_space("user@example.com."),
        "user@example.com."
    );
}

#[test]
fn code_like_no_space() {
    assert_eq!(ensure_trailing_sentence_space("x = y."), "x = y.");
}

#[test]
fn multiline_no_space() {
    assert_eq!(
        ensure_trailing_sentence_space("Hello.\nWorld."),
        "Hello.\nWorld."
    );
}

#[test]
fn paragraphed_prose_gets_trailing_space() {
    assert_eq!(
        ensure_trailing_sentence_space("Hello.\n\nWorld."),
        "Hello.\n\nWorld. "
    );
    assert_eq!(
        ensure_trailing_sentence_space("One. Two.\n\nThree.\n\nFour?  "),
        "One. Two.\n\nThree.\n\nFour? "
    );
}

#[test]
fn paragraphed_text_with_no_sentence_end_is_unchanged() {
    assert_eq!(
        ensure_trailing_sentence_space("Hello.\n\nWorld"),
        "Hello.\n\nWorld"
    );
}

#[test]
fn paragraphed_text_guards_apply_to_last_line_only() {
    // Code-like or URL-like text on an earlier line does not block the space.
    assert_eq!(
        ensure_trailing_sentence_space("x = y.\n\nDone."),
        "x = y.\n\nDone. "
    );
    // A URL or code-like last line still blocks it.
    assert_eq!(
        ensure_trailing_sentence_space("Hello.\n\nSee https://example.com."),
        "Hello.\n\nSee https://example.com."
    );
    assert_eq!(
        ensure_trailing_sentence_space("Hello.\n\nresult = ok."),
        "Hello.\n\nresult = ok."
    );
    assert_eq!(
        ensure_trailing_sentence_space("Hello.\n\nmail user@example.com."),
        "Hello.\n\nmail user@example.com."
    );
}

#[test]
fn paragraph_break_before_trailing_newline_is_preserved() {
    assert_eq!(
        ensure_trailing_sentence_space("Hello.\n\nWorld.\n"),
        "Hello.\n\nWorld.\n"
    );
}

#[test]
fn trailing_newline_is_preserved() {
    assert_eq!(ensure_trailing_sentence_space("Hello.\n"), "Hello.\n");
}

#[test]
fn closing_quote_gets_trailing_space() {
    assert_eq!(
        ensure_trailing_sentence_space("He said \"yes.\""),
        "He said \"yes.\" "
    );
}

#[test]
fn curly_closing_quote_gets_trailing_space() {
    assert_eq!(
        ensure_trailing_sentence_space("He said “yes.”"),
        "He said “yes.” "
    );
}

#[test]
fn closing_paren_gets_trailing_space() {
    assert_eq!(
        ensure_trailing_sentence_space("That works (really!)"),
        "That works (really!) "
    );
}

#[test]
fn empty_string_unchanged() {
    assert_eq!(ensure_trailing_sentence_space(""), "");
}

#[test]
fn only_whitespace_unchanged() {
    assert_eq!(ensure_trailing_sentence_space("   "), "   ");
}

#[test]
fn tld_like_ending_no_space() {
    // .com ending should not get a space (ambiguous with domain)
    assert_eq!(
        ensure_trailing_sentence_space("example.com."),
        "example.com."
    );
}

#[test]
fn normal_prose_with_period() {
    // Normal dictation: sentence with a period
    assert_eq!(
        ensure_trailing_sentence_space("The quick brown fox jumps over the lazy dog."),
        "The quick brown fox jumps over the lazy dog. "
    );
}

#[test]
fn repeated_sentence_insertions_keep_boundaries() {
    let combined = format!(
        "{}{}{}",
        ensure_trailing_sentence_space("This is the testing bro one two three."),
        ensure_trailing_sentence_space("This is a testing blow one to three."),
        ensure_trailing_sentence_space("This is a testing row on to three."),
    );

    assert_eq!(
        combined,
        "This is the testing bro one two three. This is a testing blow one to three. This is a testing row on to three. "
    );
}

#[test]
fn code_assignment_sentence_like_no_space() {
    assert_eq!(
        ensure_trailing_sentence_space("result = ok."),
        "result = ok."
    );
}
