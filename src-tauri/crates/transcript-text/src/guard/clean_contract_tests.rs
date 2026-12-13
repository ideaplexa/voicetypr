use super::{
    super::{check_clean_dictation, project_clean_dictation},
    preserves_words,
};

fn project(input: &str, model: &str, language: &str) -> Option<crate::guard::CleanProjection> {
    super::project(input, model, language, &[])
}

#[test]
fn clean_projection_reverts_capitalizing_an_exact_protected_spelling() {
    let terms = vec!["kubectl".to_string()];
    let projection = crate::guard::project_clean_dictation_with_terms(
        "kubectl applies the config",
        "Kubectl applies the config.",
        &terms,
    )
    .unwrap();
    assert_eq!(projection.text, "kubectl applies the config.");
    assert_eq!(projection.reverted, 1);

    let unprotected = crate::guard::project_clean_dictation(
        "kubectl applies the config",
        "Kubectl applies the config.",
    )
    .unwrap();
    assert_eq!(unprotected.text, "Kubectl applies the config.");
}

#[test]
fn pack_case_protection_allows_sentence_capitals_for_ordinary_nouns() {
    let packs = vec!["legal-en".to_string(), "software-dev".to_string()];
    let terms =
        crate::packs::resolve_case_protected_vocabulary(Vec::<String>::new(), &packs, Some("en"));

    let ordinary = crate::guard::project_clean_dictation_with_terms(
        "discovery starts now",
        "Discovery starts now.",
        &terms,
    )
    .unwrap();
    assert_eq!(ordinary.text, "Discovery starts now.");

    let exact = crate::guard::project_clean_dictation_with_terms(
        "kubectl applies the config",
        "Kubectl applies the config.",
        &terms,
    )
    .unwrap();
    assert_eq!(exact.text, "kubectl applies the config.");
}

#[test]
fn g2_reverts_name_splitting_commas_keeps_a_safe_terminal_period() {
    let raw = "We met Nina Maria Weber at the station";
    let draft = "We met Nina, Maria, Weber at the station.";
    let p = project(raw, draft, "de").unwrap();
    assert_eq!(p.text, "We met Nina Maria Weber at the station.");
    assert_eq!((p.kept, p.reverted), (1, 2));
}

#[test]
fn g2_reverts_german_adjective_that_became_a_noun() {
    let raw = "Der Wagen ist orange und langsam.";
    assert_eq!(
        project(raw, "Der Wagen ist Orange und langsam.", "de")
            .unwrap()
            .text,
        raw
    );
}

#[test]
fn g2_reverts_german_case_that_changes_a_pronoun_referent() {
    let raw = "Dort haben sie ihre eigene Tasche vergessen.";
    assert_eq!(
        project(raw, "Dort haben Sie Ihre eigene Tasche vergessen.", "de")
            .unwrap()
            .text,
        raw
    );
}

#[test]
fn g2_reverts_comma_in_french_time_phrase() {
    let raw = "Au début du mois de mars nous étions à Lyon.";
    assert_eq!(
        project(raw, "Au début du mois, de mars nous étions à Lyon.", "fr")
            .unwrap()
            .text,
        raw
    );
}

#[test]
fn g2_reverts_comma_between_dutch_verb_and_object() {
    let raw = "Daarvoor bestellen we vier blauwe pennen.";
    assert_eq!(
        project(raw, "Daarvoor bestellen we, vier blauwe pennen.", "nl")
            .unwrap()
            .text,
        raw
    );
}

#[test]
fn g2_reverts_comma_inside_polish_compound() {
    let raw = "Widziałem świnkę morską w ogrodzie.";
    assert_eq!(
        project(raw, "Widziałem świnkę, morską w ogrodzie.", "pl")
            .unwrap()
            .text,
        raw
    );
}

#[test]
fn g2_does_not_infer_a_list_after_a_polish_comma() {
    let raw = "Mamy ciasto, świeże jabłka i czerwone winogrona.";
    assert_eq!(
        project(
            raw,
            "Mamy ciasto, świeże, jabłka i czerwone winogrona.",
            "pl"
        )
        .unwrap()
        .text,
        raw
    );
}

#[test]
fn g2_reverts_portuguese_comma_that_reinterprets_conjunction() {
    let raw = "Enquanto isso acontece vamos ficar aqui.";
    assert_eq!(
        project(raw, "Enquanto isso, acontece vamos ficar aqui.", "pt")
            .unwrap()
            .text,
        raw
    );
}

#[test]
fn g2_reverts_portuguese_comma_inside_noun_phrase() {
    let raw = "Buscamos a primeira edição impressa do livro.";
    assert_eq!(
        project(raw, "Buscamos a primeira edição, impressa do livro.", "pt")
            .unwrap()
            .text,
        raw
    );
}

#[test]
fn g2_keeps_mechanical_separator_and_reverts_unrelated_changes() {
    let raw = "Das ist ein guter Plan auch wenn wir später gehen";
    let reply = "Das ist ein guter Plan, auch wenn wir, später gehen.";
    let p = project(raw, reply, "de").unwrap();
    assert_eq!(
        p.text,
        "Das ist ein guter Plan, auch wenn wir später gehen."
    );
    assert_eq!((p.kept, p.reverted), (2, 1));
}

#[test]
fn g2_comma_removed_at_the_end_vetoes_every_added_comma() {
    let raw = "Das ist gut auch wenn wir gehen,";
    let p = project(raw, "Das ist gut, auch wenn wir gehen", "de").unwrap();
    assert_eq!(p.text, raw);
}

#[test]
fn g2_capitalizes_sentence_starts_but_never_a_formal_pronoun() {
    let p = project("we left. then it rained", "We left. Then it rained", "en").unwrap();
    assert_eq!(p.text, "We left. Then it rained");
    let raw = "Wir gingen. sie kam später";
    assert_eq!(
        project(raw, "Wir gingen. Sie kam später", "").unwrap().text,
        raw
    );
}

#[test]
fn g2_leading_gap_comma_removal_vetoed() {
    let raw = ", und das ist gut auch wenn wir gehen";
    let p = project(raw, "und das ist gut, auch wenn wir gehen", "de").unwrap();
    assert_eq!(p.text, raw);
}

#[test]
fn g2_first_word_formal_pronoun_not_capitalised() {
    let raw = "sie kommen morgen mit dem Zug";
    assert_eq!(
        project(raw, "Sie kommen morgen mit dem Zug", "de")
            .unwrap()
            .text,
        raw
    );
}

#[test]
fn g2_project_clean_dictation_reverts_every_no_edit() {
    let raw = "Der Bericht ist fertig, und wir senden ihn heute";
    let p =
        project_clean_dictation(raw, "Der Bericht ist Fertig und wir, senden ihn heute").unwrap();
    assert_eq!(p.text, raw);
    assert_eq!((p.kept, p.reverted), (0, 3));
}

#[test]
fn g2_rejects_unalignable_words_and_keeps_raw_existing_marks() {
    assert!(project("Send the first file.", "Send the last file.", "en").is_none());
    let p = project(
        "Is that the key? Then proceed.",
        "Is that the key? then proceed.",
        "en",
    )
    .unwrap();
    assert_eq!(p.text, "Is that the key? Then proceed.");
}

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
