use super::{super::check_clean_dictation, preserves_words};

#[test]
fn clean_guard_rejects_dropped_list_item() {
    assert!(!preserves_words(
        "Bring tape, a pen, and clips.",
        "Bring tape and clips.",
        "en"
    ));
}

#[test]
fn clean_guard_rejects_removed_alternative() {
    assert!(!preserves_words(
        "Use your copy or ours.",
        "Use your copy.",
        "en"
    ));
    assert!(!preserves_words(
        "Your or our report is due.",
        "Your report is due.",
        "en"
    ));
}

#[test]
fn clean_guard_keeps_grammatical_repetition() {
    assert!(!preserves_words(
        "I know that that works.",
        "I know that works.",
        "en"
    ));
    assert!(!preserves_words("She had had time.", "She had time.", "en"));
    assert!(!preserves_words(
        "Please please reconsider.",
        "Please reconsider.",
        "en"
    ));
    assert!(preserves_words(
        "Please—please check it.",
        "Please check it.",
        "en"
    ));
}

#[test]
fn clean_guard_allows_filler_removal() {
    assert!(preserves_words(
        "I, um, can send it now.",
        "I can send it now.",
        "en"
    ));
    assert!(preserves_words(
        "Je peux euh venir demain.",
        "Je peux venir demain.",
        "fr"
    ));
    assert!(!preserves_words(
        "There is no way.",
        "There is a way.",
        "en"
    ));
    assert!(!preserves_words(
        "We can send it now.",
        "We can, um, send it now.",
        "en"
    ));
}

#[test]
fn clean_guard_allows_punctuation_and_case_only() {
    assert!(preserves_words(
        "we have milk and bread",
        "We have:\n- milk\n- and bread.",
        "en"
    ));
    assert!(preserves_words("milk bread", "1. Milk\n2. Bread", "en"));
    assert!(!preserves_words("local only", "local advice only", "en"));
    assert!(!preserves_words(
        "two apples and oranges",
        "oranges and two apples",
        "en"
    ));
    assert!(!preserves_words("set MODE=fast", "set MODE fast", "en"));
    assert!(!preserves_words(
        "change a@example.invalid",
        "change a@example.test",
        "en"
    ));
}

#[test]
fn clean_guard_allows_value_preserving_number_format() {
    for (input, output) in [
        ("We have 1000 boxes.", "We have 1,000 boxes."),
        ("We have three boxes.", "We have 3 boxes."),
        ("We have 6 kg.", "We have 6\u{a0}kg."),
        ("By May 3, 2026.", "By May 3 2026."),
    ] {
        assert!(preserves_words(input, output, "en"));
    }
    for (input, output) in [
        ("We have 1000 boxes.", "We have 1,001 boxes."),
        ("Use 4.5 meters.", "Use 45 meters."),
        ("Use -3 C.", "Use 3 C."),
        ("Use 5 mg.", "Use 5 g."),
        ("Use 05/06/2026.", "Use 06/05/2026."),
    ] {
        assert!(!preserves_words(input, output, "en"));
    }
}

#[test]
#[ignore = "requires the licensed private real-speech replay directory"]
fn clean_guard_replays_seen_real_speech() {
    let path =
        std::env::var_os("VOICETYPR_CLEAN_CONTRACT_REPLAY").expect("private replay configured");
    let path = std::path::Path::new(&path);
    #[derive(serde::Deserialize)]
    struct Pair {
        input: String,
        forced_reply: String,
    }
    let count = |file, n| {
        let rows = std::fs::read_to_string(path.join(file)).expect("private real-speech replay");
        assert_eq!(rows.lines().count(), n);
        rows.lines()
            .filter(|row| {
                let pair: Pair = serde_json::from_str(row).expect("valid pair");
                check_clean_dictation(&pair.input, &pair.forced_reply).is_err()
            })
            .count()
    };
    assert_eq!(count("critical.jsonl", 71), 71);
    assert!(count("safe.jsonl", 108) <= 16);
}

#[test]
fn clean_guard_keeps_meaning_bearing_punctuation_and_symbols() {
    for (i, (input, output)) in [
        ("No payment is required.", "No. Payment is required."),
        (
            "Thanks. No payment is required.",
            "Thanks, no. Payment is required.",
        ),
        ("No payment is required.", "No, payment is required."),
        ("No payment is required.", "No: payment is required."),
        ("No payment is required.", "No — payment is required."),
        ("No payment is required.", "No—payment is required."),
        ("No payment is required.", "No - payment is required."),
        ("NO payment is required.", "NO—payment is required."),
        (
            "No payment is required and no refund is required.",
            "1) No. Payment is required and\n2) No. Refund is required.",
        ),
        (
            "If the tests fail don't deploy and tell me",
            "If the tests fail. Don't deploy and tell me.",
        ),
        ("You approved the refund?", "You approved the refund."),
        (
            "Did you open https://x.example/p?",
            "Did you open https://x.example/p.",
        ),
        ("if a != b", "if a = b"),
        ("if !flag retry", "if flag retry"),
        (
            "Set the freezer to 18 degrees",
            "Set the freezer to −18 degrees",
        ),
        ("Give 5 ml", "Give .5 ml"),
        ("The area is 5 m", "The area is 5 m²"),
        ("Add 3 cups", "Add 3½ cups"),
        ("Pay 50", "Pay ¥50"),
        (
            "Wait until he said I was wrong",
            "Wait until he said, \"I was wrong.\"",
        ),
        ("he said I was wrong", "he said, ‘I was wrong.’"),
        ("Call getUserName", "Call GetUserName"),
        ("Set DEBUG=true", "Set debug=true"),
        ("Uh-uh. Ship it Monday.", "Ship it Monday."),
    ]
    .into_iter()
    .enumerate()
    {
        assert!(
            check_clean_dictation(input, output).is_err(),
            "punctuation/value case {i}"
        );
    }
}
