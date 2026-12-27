use super::test_support::*;
use super::*;

// --- stutters ---

#[test]
fn beta5_4d_repeats_preserve_meaningful_words_and_case_changes() {
    for sample in [
        "She received an A a week ago.",
        "Explain the difference between and and or.",
        "Keep the The label.",
        "Keep a A label.",
        "THE the meeting",
        "a a",
        "the The meeting",
    ] {
        assert_eq!(fmt(sample, &fillers()), sample, "sample: {sample}");
    }
    for (sample, expected) in [
        ("the the", "The"),
        ("The the meeting", "The meeting"),
        ("I I think", "I think"),
        ("I i think", "I think"),
        ("ok. The the meeting", "ok. The meeting"),
    ] {
        assert_eq!(fmt(sample, &fillers()), expected, "sample: {sample}");
    }
}

#[test]
fn beta5_4d_indented_fence_closers_stay_code() {
    for delimiter in ["~~~", "```"] {
        for indent in ["    ", "     ", "\t", " \t"] {
            let input = format!(
                "{delimiter}text\n{indent}{delimiter}\num  is a variable .\n{delimiter}\nafter  code ."
            );
            let expected = input.replace("after  code .", "after code.");
            assert_eq!(fmt(&input, &fillers()), expected, "indent: {indent:?}");
        }
    }
}

#[test]
fn beta5_4d_indented_fence_openers_do_not_start_code() {
    for delimiter in ["~~~", "```"] {
        for indent in ["    ", "     ", "\t", " \t"] {
            let input = format!("{indent}{delimiter}text\nhello  world .");
            assert!(
                fmt(&input, &fillers()).ends_with("\nhello world."),
                "delimiter: {delimiter}, indent: {indent:?}"
            );
        }
    }
}

#[test]
fn beta5_4d_fences_allow_up_to_three_spaces() {
    for delimiter in ["~~~", "```"] {
        for opening_indent in 0..=3 {
            for closing_indent in 0..=3 {
                let input = format!(
                    "{}{delimiter}text\num  is a variable .\n{}{delimiter}\nafter  code .",
                    " ".repeat(opening_indent),
                    " ".repeat(closing_indent)
                );
                let expected = input.replace("after  code .", "after code.");
                assert_eq!(fmt(&input, &fillers()), expected);
            }
        }
    }
}

#[test]
fn beta5_4c_grammatical_doubles_are_not_stutters() {
    for sample in [
        "I told you you were right.",
        "Whatever you call it it works.",
        "I do what I have to to finish on time.",
        "That's unheard of of course.",
        "Did you get it? It works.",
        "Did we? We did.",
        "Should I? I should.",
        "She earned an A. A new record.",
        "Was that an? An article is missing.",
        "Use and. And then continue.",
        "Use the. The definite article fits.",
    ] {
        assert_eq!(fmt(sample, &fillers()), sample, "sample: {sample}");
    }
}

#[test]
fn beta5_4c_fences_match_delimiter_and_minimum_length() {
    for delimiter in ['`', '~'] {
        let opening = delimiter.to_string().repeat(4);
        let wrong = if delimiter == '`' { "~~~~" } else { "````" };
        let short = delimiter.to_string().repeat(3);
        let closing = delimiter.to_string().repeat(5);
        let input = format!(
            "before  code .\n{opening}sh\n  echo um  .\n{wrong}\n{short}\necho uh\n{closing}\nafter  code ."
        );
        let expected = format!(
            "before code.\n{opening}sh\n  echo um  .\n{wrong}\n{short}\necho uh\n{closing}\nafter code."
        );
        assert_eq!(fmt(&input, &fillers()), expected, "delimiter: {delimiter}");
    }
    let tilde = "~~~sh\necho um\n~~~";
    assert_eq!(fmt(tilde, &fillers()), tilde);
}

#[test]
fn beta5_4c_leading_inline_code_is_not_a_fence_opener() {
    for input in ["```echo```\nhello  world .", "```sh `echo`\nhello  world ."] {
        let expected = input.replace("hello  world .", "hello world.");
        assert_eq!(fmt(input, &fillers()), expected);
    }
    let tilde = "~~~sh `echo`\n  echo um  .\n~~~\nhello  world .";
    assert_eq!(
        fmt(tilde, &fillers()),
        "~~~sh `echo`\n  echo um  .\n~~~\nhello world."
    );
}

#[test]
fn beta5_stutter_cleanup_preserves_double_copulas() {
    for sample in [
        "What it is is a problem.",
        "The thing is is that we need help.",
        "What the issue is is unclear.",
        "My point is is that it works.",
        "What it is is the the problem.",
    ] {
        let expected = sample.replace("the the", "the");
        assert_eq!(fmt(sample, &fillers()), expected, "sample: {sample}");
    }
    assert_eq!(
        fmt("so the the plan works.", &fillers()),
        "so the plan works."
    );
}

#[test]
fn removes_cut_off_fragments() {
    assert_eq!(
        fmt("so th- the plan works.", &fillers()),
        "so the plan works."
    );
    assert_eq!(fmt("so I- I think so.", &fillers()), "so I think so.");
    assert_eq!(fmt("I- I think so.", &fillers()), "I think so.");
    assert_eq!(fmt("we should wh- what", &fillers()), "we should what");
    assert_eq!(fmt("I- I'm here.", &fillers()), "I'm here.");
}

#[test]
fn cut_off_fragment_at_sentence_start_recapitalizes() {
    assert_eq!(fmt("Th- the plan works.", &fillers()), "The plan works.");
    assert_eq!(fmt("ok. th- the end.", &fillers()), "ok. The end.");
}

#[test]
fn hyphen_that_is_not_a_cut_off_stays() {
    assert_eq!(
        fmt("a well- known fact.", &fillers()),
        "a well- known fact."
    );
    assert_eq!(
        fmt("pre- and post-release.", &fillers()),
        "pre- and post-release."
    );
    assert_eq!(fmt("a well-known fact.", &fillers()), "a well-known fact.");
}

#[test]
fn removes_immediate_repeats_of_function_words() {
    assert_eq!(
        fmt("so the the plan works.", &fillers()),
        "so the plan works."
    );
    assert_eq!(fmt("the the plan works.", &fillers()), "The plan works.");
    assert_eq!(
        fmt("go to to the store and and buy.", &fillers()),
        "go to to the store and and buy."
    );
    assert_eq!(
        fmt("so we we are, you you know.", &fillers()),
        "so we are, you you know."
    );
    assert_eq!(
        fmt("so a a plan and and an an idea.", &fillers()),
        "so a a plan and and an idea."
    );
    assert_eq!(fmt("so the the the end.", &fillers()), "so the end.");
    assert_eq!(fmt("I I think so.", &fillers()), "I think so.");
}

#[test]
fn repeat_at_sentence_start_keeps_a_capital() {
    assert_eq!(fmt("The the plan works.", &fillers()), "The plan works.");
    assert_eq!(fmt("ok. The the end.", &fillers()), "ok. The end.");
}

#[test]
fn repeats_outside_the_list_or_with_punctuation_stay() {
    for sample in [
        "that that is odd.",
        "she had had enough.",
        "very very good.",
        "no no no.",
        "you, you know.",
        "the. The end.",
    ] {
        assert_eq!(fmt(sample, &fillers()), sample, "sample: {sample}");
    }
}

#[test]
fn filler_between_repeats_collapses_them() {
    assert_eq!(fmt("so the uh the plan.", &fillers()), "so the plan.");
    assert_eq!(fmt("the uh the plan.", &fillers()), "The plan.");
}

#[test]
fn exact_adjacent_repeat_is_removed() {
    assert_eq!(
        fmt("we should just just check the logs.", &fillers()),
        "we should just check the logs."
    );
    assert_eq!(fmt("it's it's fine.", &fillers()), "It's fine.");
    assert_eq!(fmt("if if it fails.", &fillers()), "If it fails.");
    assert_eq!(fmt("then I'm I'm late.", &fillers()), "then I'm late.");
}

#[test]
fn case_different_repeat_at_sentence_start_is_removed() {
    assert_eq!(fmt("We we went home.", &fillers()), "We went home.");
    assert_eq!(
        fmt("ok. But but it works.", &fillers()),
        "ok. But it works."
    );
    assert_eq!(fmt("It's it's fine.", &fillers()), "It's fine.");
}

#[test]
fn repeat_with_comma_between_is_kept() {
    for sample in [
        "If you can, can you help?",
        "Even if they don't, don't worry.",
        "Before you leave, leave the keys.",
        "Well, well, well.",
        "we need, need more time.",
    ] {
        assert_eq!(fmt(sample, &fillers()), sample, "sample: {sample}");
    }
}

#[test]
fn repeat_with_filler_between_is_removed() {
    assert_eq!(
        fmt("so we uh we need more time.", &fillers()),
        "so we need more time."
    );
}

#[test]
fn doublet_allowlist_is_never_collapsed() {
    for sample in [
        "she had had enough.",
        "that that is odd.",
        "very very good.",
        "What it is is unclear.",
        "come in in June.",
        "I told you you were right.",
        "Whatever you call it it works.",
        "I have to to finish.",
        "unheard of of course.",
        "between and and or.",
        "no no no.",
        "dial two two seven.",
        "bye bye.",
        "we flew to Bora Bora today.",
        "Bora Bora is lovely.",
        "What it was was a mistake.",
        "I gave her her coat.",
        "a fifty fifty split.",
        "call foo foo() first.",
    ] {
        assert_eq!(fmt(sample, &fillers()), sample, "sample: {sample}");
    }
    let terms = ["Go".to_string()];
    let opts = FormatOptions {
        protected_terms: &terms,
        ..fillers()
    };
    assert_eq!(fmt("Go go fast.", &opts), "Go go fast.");
}

#[test]
fn non_english_take_is_untouched() {
    for (language, sample) in [
        ("de", "wir wir gehen nach Hause."),
        ("fr", "nous nous sommes levés."),
        ("nl", "die die ik zag."),
    ] {
        let opts = FormatOptions {
            language,
            ..fillers()
        };
        assert_eq!(fmt(sample, &opts), sample, "{language}");
    }
}

#[test]
fn repeated_number_words_are_kept() {
    for sample in [
        "call five five five one two.",
        "double oh oh seven.",
        "back in nineteen nineteen.",
        "a fifty fifty split.",
    ] {
        assert_eq!(fmt(sample, &fillers()), sample, "sample: {sample}");
    }
}

#[test]
fn repeated_digits_are_kept() {
    for sample in ["dial 5 5 5 1 2.", "room 4 4 is free."] {
        assert_eq!(fmt(sample, &fillers()), sample, "sample: {sample}");
    }
}

#[test]
fn repeated_single_letters_are_kept() {
    for sample in [
        "buy a a a batteries.",
        "size x x l please.",
        "dial b b c.",
        "the A A meeting.",
        "we need a a plan.",
    ] {
        assert_eq!(fmt(sample, &fillers()), sample, "sample: {sample}");
    }
    assert_eq!(fmt("I I think so.", &fillers()), "I think so.");
}

#[test]
fn common_emphasis_doubles_are_kept() {
    for sample in [
        "very very good.",
        "no no no.",
        "bye bye.",
        "it was so so.",
        "a long long time ago.",
        "yes yes I know.",
        "really really good.",
        "she had had enough.",
        "that that is odd.",
    ] {
        assert_eq!(fmt(sample, &fillers()), sample, "sample: {sample}");
    }
}

#[test]
fn doubles_outside_the_stutter_list_are_kept() {
    for sample in [
        "see you next next week.",
        "we should check check the logs.",
        "run it with dash dash verbose.",
        "Bora bora is lovely.",
        "press enter enter.",
        "too too many, much much more, far far away, way way off.",
        "yeah yeah, okay okay, right right, sure sure.",
        "it's not not true.",
        "what it does does matter.",
        "one in a million million.",
    ] {
        assert_eq!(fmt(sample, &fillers()), sample, "sample: {sample}");
    }
}

#[test]
fn repeat_across_sentence_end_is_kept() {
    for sample in [
        "It works. It works.",
        "we agree. agree?",
        "Ship it! Ship it.",
    ] {
        assert_eq!(fmt(sample, &fillers()), sample, "sample: {sample}");
    }
}
