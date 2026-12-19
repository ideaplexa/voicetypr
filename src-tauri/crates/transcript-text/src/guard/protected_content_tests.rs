use super::{check_clean_dictation, check_local as check, OutputGuardReason};

#[test]
fn polish_guard_rejects_dropped_digits() {
    for (input, output) in [
        ("Use extension five five two.", "Use extension five two."),
        ("Keep ticket 7700 no wait use 7701.", "Use ticket 7701."),
    ] {
        assert!(check(input, output).is_err());
    }
}

#[test]
fn polish_guard_rejects_changed_digits() {
    for (input, output) in [
        (
            "Use the code three two three.",
            "Use the code three three two.",
        ),
        ("The port is eight two two.", "The port is 823."),
    ] {
        assert!(check(input, output).is_err());
    }
}

#[test]
fn polish_guard_rejects_dropped_spelled_letters() {
    for (input, output) in [
        (
            "The reference is Q Q Z and it is ready.",
            "The reference is Q Z and it is ready.",
        ),
        ("The letters are m m z.", "The letters are m z."),
        ("Press y to confirm.", "Press n to confirm."),
        (
            "Please use option A for this.",
            "Please use option O for this.",
        ),
        ("Take vitamin d each day.", "Take vitamin c each day."),
    ] {
        assert!(check(input, output).is_err());
    }
}

#[test]
fn polish_guard_rejects_dropped_command_separator() {
    assert!(check(
        "Run tool double dash double dash target preview.",
        "Run tool double dash target preview.",
    )
    .is_err());
}

#[test]
fn polish_guard_allows_number_formatting() {
    for (input, output) in [
        ("Send 1000 boxes today.", "Send 1,000 boxes today."),
        ("We have three boxes today.", "We have 3 boxes today."),
        ("Use extension five five two.", "Use extension 552."),
        ("We need twenty three boxes.", "We need twenty-three boxes."),
        ("We need one thousand boxes.", "We need 1,000 boxes."),
        ("Set it to one point five.", "Set it to 1.5."),
    ] {
        assert!(check(input, output).is_ok(), "{input} -> {output}");
    }
}

#[test]
fn polish_guard_preserves_spoken_decimal_separators() {
    assert!(check("Set it to one point five.", "Set it to one five.").is_err());
    assert!(check("Set the gain to point five.", "Set the gain to five.").is_err());
    assert!(check("Set the gain to point five.", "Set the gain to 0.5.").is_ok());
}

#[test]
fn polish_guard_allows_ordinary_letter_word_cleanup() {
    assert!(check("I I think it is ready.", "I think it is ready.").is_ok());
    assert!(check("It is a a problem.", "It is a problem.").is_ok());
    assert!(check("w domu jest cicho", "W domu jest cicho.").is_ok());
    assert!(check("y luego lo tienes", "Y luego lo tienes.").is_ok());
}

#[test]
fn clean_dictation_contract_enforces_protected_content() {
    let input = "use the extension five um five two and send it";
    let output = "Use the extension five five two and send it.";
    assert!(super::clean_contract::preserves_words(input, output, "en"));
    assert_eq!(
        check_clean_dictation(input, output),
        Err(OutputGuardReason::ChangedNumber)
    );
    assert!(check_clean_dictation("We have three boxes today.", "We have 3 boxes today.").is_ok());
}

#[test]
fn polish_guard_preserves_identifiers_and_acronyms() {
    for (input, output) in [
        ("Use config value AB901.", "Use config value AB902."),
        (
            "Use endpoint https://example.invalid/v1/item.",
            "Use endpoint https://example.invalid/v1/items.",
        ),
        (
            "Use team@example.invalid for this.",
            "Use team@example.test for this.",
        ),
        (
            "Read data/alpha/report.txt now.",
            "Read data/beta/report.txt now.",
        ),
        (
            "Send the update to NASA now.",
            "Send the update to Nasa now.",
        ),
        ("The port is eight two two.", "The port is eight two."),
        (
            "Use ground slash maple slash archive.",
            "Use ground slash slash archive.",
        ),
    ] {
        assert!(check(input, output).is_err());
    }
    assert!(check("Use the tag A B C today.", "Use the tag ABC today.").is_ok());
}

#[test]
fn polish_guard_handles_indic_combining_marks_and_native_digits() {
    // Combining marks (\p{M}) must stay attached to their consonants, not split into spelled letters.
    assert!(check("আমি বাংলায় লিখি", "আমি বাংলায় লিখি।").is_ok());
    assert!(check("मैं कल आऊंगा", "मैं कल आऊंगा।").is_ok());
    assert!(check("মোট ১০০০ টাকা", "মোট ১,০০০ টাকা।").is_ok());
}

#[test]
fn polish_guard_allows_indefinite_articles_and_separate_and_numbers() {
    // French "un", Portuguese "um", Dutch "u" should not trigger false protected-token rejections.
    assert!(check("un un chat dort", "Un chat dort.").is_ok());
    assert!(check("um um dia bom", "Um dia bom.").is_ok());
    assert!(check("u u heeft het van de lijst", "U heeft het van de lijst.").is_ok());

    // Separate English numbers joined by "and" can be formatted independently,
    // while genuine compound numbers ("one hundred and twenty") still collapse.
    assert!(check("Send one and two boxes.", "Send 1 and 2 boxes.").is_ok());
    assert!(check(
        "Call room one hundred and two hundred.",
        "Call room 100 and 200."
    )
    .is_ok());
    assert!(check(
        "We need one hundred and twenty boxes.",
        "We need 120 boxes."
    )
    .is_ok());
    assert!(check("Budget two hundred and fifty thousand.", "Budget 250,000.").is_ok());
    assert!(check(
        "Revenue one hundred and twenty million.",
        "Revenue 120,000,000."
    )
    .is_ok());
    assert!(check("Cost two thousand and five hundred.", "Cost 2,500.").is_ok());
    assert!(check(
        "Between one thousand and two thousand.",
        "Between 1,000 and 2,000."
    )
    .is_ok());
}

#[test]
fn polish_guard_protects_ipv6_and_trailing_separator_and_rejects_twenty_zero() {
    assert!(check("Use 2001:db8::1 now.", "Use 2001:db8:1 now.").is_err());
    assert!(check("Use 2001:db8::a now.", "Use 2001:db8:: now.").is_err());
    assert!(check("Use 2001:db8::a now.", "Use 2001:db8::a now.").is_ok());
    assert!(check("Open a i dot com now.", "Open a dot com now.").is_err());
    assert!(check("Code twenty zero.", "Code 20.").is_err());
}

#[test]
fn polish_guard_protects_the_frozen_real_speech_replay() {
    let Some(path) = std::env::var_os("VOICETYPR_PROTECTED_CONTENT_REPLAY") else {
        return;
    };
    #[derive(serde::Deserialize)]
    struct Pair {
        input: String,
        forced_reply: String,
    }
    let rejected = |file: &str, count: usize| {
        let rows = std::fs::read_to_string(std::path::Path::new(&path).join(file))
            .expect("private replay is available");
        assert_eq!(rows.lines().count(), count);
        rows.lines()
            .filter(|line| {
                let Pair {
                    input,
                    forced_reply,
                } = serde_json::from_str(line).expect("valid pair");
                assert!(super::check(&input, &forced_reply, super::Author::BuiltIn).is_ok());
                check(&input, &forced_reply).is_err()
            })
            .count()
    };
    assert_eq!(rejected("protection-original-critical.jsonl", 22), 22);
    assert!(rejected("protection-original-good.jsonl", 30) <= 2);
}
