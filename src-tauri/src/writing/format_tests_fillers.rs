use super::test_support::*;
use super::*;

// --- fillers ---

#[test]
fn review_preserves_short_uppercase_cutoffs_and_dictionary_terms() {
    for sample in [
        "The patient has B- blood.",
        "The patient has AB- blood.",
        "The patient has O- only.",
        "She earned an A- average.",
        "Keep I- intact.",
    ] {
        assert_eq!(fmt(sample, &fillers()), sample);
    }
    assert_eq!(fmt("th- the plan", &fillers()), "The plan");
    assert_eq!(fmt("I- I think", &fillers()), "I think");
    assert_eq!(fmt("I- I'm sure", &fillers()), "I'm sure");
    for term in ["th", "th-"] {
        let terms = [term.to_string()];
        let opts = FormatOptions {
            protected_terms: &terms,
            ..fillers()
        };
        assert_eq!(fmt("th- the plan", &opts), "th- the plan");
    }
}

#[test]
fn uppercase_restarts_preserve_grades_and_are_idempotent() {
    for (input, expected) in [
        ("B- But I said no.", "But I said no."),
        ("A- And then.", "And then."),
        ("O- OK sure.", "OK sure."),
        ("AB- About that.", "About that."),
        ("The patient has B- blood.", "The patient has B- blood."),
        ("She earned an A- average.", "She earned an A- average."),
        ("O- of course.", "O- of course."),
        ("I- i think so.", "I think so."),
        ("I- I think so.", "I think so."),
        ("I- i'm sure.", "I'm sure."),
        ("I- I'm sure.", "I'm sure."),
        ("I- i’ve seen it.", "I’ve seen it."),
        ("I- i'll go.", "I'll go."),
        ("I- i'd go.", "I'd go."),
        ("Compare A- A+ grades.", "Compare A- A+ grades."),
    ] {
        let output = fmt(input, &fillers());
        assert_eq!(output, expected, "sample: {input}");
        assert_eq!(fmt(&output, &fillers()), output, "idempotence: {input}");
    }
    for term in ["B", "B-", "I", "I-"] {
        let terms = [term.to_string()];
        let opts = FormatOptions {
            protected_terms: &terms,
            ..fillers()
        };
        let input = if term.starts_with('B') {
            "B- But I said no."
        } else {
            "I- I'm sure."
        };
        assert_eq!(fmt(input, &opts), input, "protected: {term}");
    }
}

#[test]
fn review_preserves_paired_quoted_and_bracketed_fillers() {
    for sample in [
        "Write \"um\" on the board.",
        "Write 'uh', then go.",
        "Write “um” on the board.",
        "Write ‘um’ on the board.",
        "Write (um) on the board.",
        "Write [um] on the board.",
        "Write «um» on the board.",
    ] {
        assert_eq!(fmt(sample, &fillers()), sample);
    }
    assert_eq!(fmt("\"um, go now.\"", &fillers()), "\"Go now.\"");
}

#[test]
fn review_standalone_i_respects_dictionary_spelling() {
    let terms = ["i".to_string()];
    let opts = FormatOptions {
        protected_terms: &terms,
        ..en()
    };
    assert_eq!(fmt("increment i by one", &opts), "Increment i by one");
    assert_eq!(fmt("i is a variable", &opts), "i is a variable");
}

#[test]
fn beta5_fillers_preserve_acronyms_names_and_attached_tokens() {
    for sample in [
        "They took him to the ER.",
        "ER staff called Er today.",
        "Er, the engineer, called.",
        "Keep UM and UH as written.",
        "Use /er -er _er er/ er_ er- and er.txt.",
    ] {
        assert_eq!(fmt(sample, &fillers()), sample, "sample: {sample}");
    }
    assert_eq!(fmt("we er, went home.", &fillers()), "we went home.");
    assert_eq!(fmt("er, we went home.", &fillers()), "We went home.");
}

#[test]
fn beta5_pipeline_formatter_preserves_real_words() {
    let stage = FormatStageSettings {
        paragraphs: false,
        remove_fillers: true,
        ..FormatStageSettings::default()
    };
    for (input, expected) in [
        ("They took him to the ER.", "They took him to the ER."),
        ("What it is is a problem.", "What it is is a problem."),
        ("Use grep -i and /i.", "Use grep -i and /i."),
        ("um, i saw the the ER.", "I saw the ER."),
    ] {
        let result = transcription(input);
        let output = format_for_transcription(input, &result, Some("en"), stage, &[])
            .unwrap_or_else(|| input.to_string());
        assert_eq!(output, expected, "sample: {input}");
    }
}

#[test]
fn removes_each_filler_word() {
    for filler in ["um", "umm", "uh", "uhh", "erm", "er"] {
        let input = format!("we {filler} went home.");
        assert_eq!(fmt(&input, &fillers()), "we went home.", "filler: {filler}");
    }
}

#[test]
fn intentional_hmm_and_mm_reactions_are_preserved() {
    assert_eq!(fmt("Hmm, good point.", &fillers()), "Hmm, good point.");
    assert_eq!(fmt("Mm, I love that.", &fillers()), "Mm, I love that.");
    assert_eq!(fmt("we hmm went home.", &fillers()), "we hmm went home.");
}

#[test]
fn filler_removal_preserves_all_caps_and_matches_whole_words() {
    assert_eq!(fmt("we UM went. Uh, ok.", &fillers()), "we UM went. Ok.");
    assert_eq!(
        fmt("the umbrella and the error.", &fillers()),
        "the umbrella and the error."
    );
}

#[test]
fn filler_removal_cleans_adjacent_punctuation() {
    assert_eq!(fmt("Um, I think so.", &fillers()), "I think so.");
    assert_eq!(fmt("so, uh, we left.", &fillers()), "so, we left.");
    assert_eq!(fmt("so uh, we left.", &fillers()), "so we left.");
    assert_eq!(fmt("we went, uh.", &fillers()), "we went.");
}

#[test]
fn filler_removal_recapitalizes_a_sentence_start() {
    assert_eq!(fmt("Um, the plan works.", &fillers()), "The plan works.");
    assert_eq!(
        fmt("It works. Uh, then we ship.", &fillers()),
        "It works. Then we ship."
    );
    assert_eq!(fmt("Um, uh, so it goes.", &fillers()), "So it goes.");
}

#[test]
fn filler_capitalised_at_take_start_is_removed() {
    assert_eq!(
        fmt("Um so I think it works.", &fillers()),
        "So I think it works."
    );
    assert_eq!(
        fmt("It works. Uh we ship.", &fillers()),
        "It works. We ship."
    );
}

#[test]
fn word_after_removed_leading_filler_is_capitalised() {
    assert_eq!(fmt("Uh the plan works.", &fillers()), "The plan works.");
    assert_eq!(fmt("Hmm we could try.", &fillers()), "Hmm we could try.");
}

#[test]
fn remove_fillers_off_changes_nothing() {
    let opts = FormatOptions {
        remove_fillers: false,
        ..fillers()
    };
    for sample in [
        "Um so I think it works.",
        "It works. Uh we ship.",
        "we um went.",
    ] {
        assert_eq!(fmt(sample, &opts), sample);
    }
}

#[test]
fn leading_filler_lookalike_word_is_kept() {
    for (language, sample) in [
        ("en", "Umbrella sales rose."),
        ("en", "Uhura called."),
        ("en", "Erma called."),
        ("en", "Er said no."),
        ("en", "Mmm good."),
        ("de", "Uhr und Zeit stimmen."),
        ("de", "Er kommt morgen."),
        ("nl", "Uh is geen woord."),
    ] {
        let opts = FormatOptions {
            language,
            ..fillers()
        };
        assert_eq!(fmt(sample, &opts), sample, "{language}: {sample}");
    }
}

#[test]
fn filler_that_is_a_whole_sentence_disappears() {
    assert_eq!(
        fmt("It works. Um. Then we ship.", &fillers()),
        "It works. Then we ship."
    );
}

#[test]
fn filler_removal_never_touches_real_words() {
    for sample in [
        "I like it.",
        "That that is odd.",
        "She had had enough.",
        "It was very, very good.",
        "uh-huh, okay.",
        "mm-hmm.",
    ] {
        assert_eq!(fmt(sample, &fillers()), sample, "sample: {sample}");
    }
}

#[test]
fn mm_after_a_spelled_number_is_a_unit() {
    assert_eq!(fmt("five mm screws.", &fillers()), "five mm screws.");
    assert_eq!(
        fmt("cut it to five mm, then sand.", &fillers()),
        "cut it to five mm, then sand."
    );
    assert_eq!(fmt("one, um, thing.", &fillers()), "one, thing.");
}

#[test]
fn mm_after_a_number_is_a_unit() {
    assert_eq!(fmt("a 10 mm bolt.", &fillers()), "a 10 mm bolt.");
    assert_eq!(
        fmt("a 10mm bolt, mm 5 more.", &fillers()),
        "a 10mm bolt, mm 5 more."
    );
}

#[test]
fn filler_removal_is_english_only() {
    let opts = FormatOptions {
        language: "de",
        remove_fillers: true,
        engine_casing_native: true,
        ..FormatOptions::default()
    };
    assert_eq!(fmt("ich uh gehe er heim.", &opts), "ich uh gehe er heim.");
}

#[test]
fn filler_removal_is_off_by_default() {
    assert_eq!(fmt("we um went.", &en()), "We um went.");
}

#[test]
fn a_take_of_only_fillers_is_kept() {
    assert_eq!(fmt("Um.", &fillers()), "Um.");
    assert_eq!(fmt("uh, um", &fillers()), "uh, um");
}

#[test]
fn filler_removal_drops_hesitations_and_never_reactions() {
    let said = "um haha er hmm that was uh mm oh wow";
    assert_eq!(fmt(said, &fillers()), "Haha hmm that was mm oh wow");
    let keep = FormatOptions {
        remove_fillers: false,
        ..fillers()
    };
    assert_eq!(fmt(said, &keep), said);
}
