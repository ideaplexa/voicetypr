use super::test_support::*;
use super::*;

// --- capitals ---

#[test]
fn capitalizes_first_letter_of_text() {
    assert_eq!(fmt("hello world.", &en()), "Hello world.");
}

#[test]
fn capitalizes_after_sentence_ends() {
    assert_eq!(
        fmt("it works. is it? yes! ok then.", &en()),
        "It works. Is it? Yes! Ok then."
    );
}

#[test]
fn capitalizes_after_closing_quote() {
    assert_eq!(
        fmt("he said \"go.\" then left.", &en()),
        "He said \"go.\" Then left."
    );
}

#[test]
fn capitalizes_after_opening_quote() {
    assert_eq!(fmt("done. \"ok\" he said.", &en()), "Done. \"Ok\" he said.");
}

#[test]
fn leaves_already_capitalized_text_alone() {
    let s = "Hello there. How are you?";
    assert!(matches!(format_transcript(s, &[], &en()), Cow::Borrowed(_)));
}

#[test]
fn does_not_capitalize_urls_emails_or_domains() {
    assert_eq!(
        fmt("see. https://example.com for more.", &en()),
        "See. https://example.com for more."
    );
    assert_eq!(
        fmt("write. user@example.com today.", &en()),
        "Write. user@example.com today."
    );
    assert_eq!(
        fmt("ok. example.com is down.", &en()),
        "Ok. example.com is down."
    );
}

#[test]
fn does_not_end_sentence_inside_url_or_email() {
    assert_eq!(
        fmt("go to example.com. then relax", &en()),
        // A domain-like token never ends a sentence: the next word is left alone.
        "Go to example.com. then relax"
    );
    assert_eq!(
        fmt("visit https://example.com/a. then wait", &en()),
        "Visit https://example.com/a. then wait"
    );
}

#[test]
fn german_abbreviations_do_not_end_sentences() {
    for language in ["de", "de-AT", "de-CH", "de_DE"] {
        let opts = FormatOptions {
            language,
            ..FormatOptions::default()
        };
        for abbreviation in GERMAN_ABBREVIATIONS.iter().copied().chain([
            "z.B", "z. B", "d.h", "u.a", "u.u", "o.ä", "Dr", "Mag", "Abs", "z", "s", "f",
        ]) {
            let input = format!("Das gilt {abbreviation}. auch morgen.");
            // German casing is currently disabled in the pipeline. Exercise
            // the retained boundary logic directly for future language support.
            let mut tokens = tokenize(&input);
            capitalize_tokens(&mut tokens, true, false, "de", &[]);
            assert_eq!(
                tokens
                    .iter()
                    .map(|token| token.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
                input
            );
            assert!(!ends_sentence(&format!("{abbreviation}."), "de"));
            assert_eq!(fmt(&input, &opts), input, "{language}: {abbreviation}");
            assert_eq!(fmt(&fmt(&input, &opts), &opts), input);
        }
        assert_eq!(
            fmt("Das gilt ggf.\nauch morgen.", &opts),
            "Das gilt ggf.\nauch morgen."
        );
        assert_eq!(
            fmt("Es regnet. dann gehen wir.", &opts),
            "Es regnet. dann gehen wir."
        );
        assert_eq!(
            fmt("Das ist eine Art. dann gehen wir.", &opts),
            "Das ist eine Art. dann gehen wir."
        );
    }
}

#[test]
fn german_ordinals_dates_and_decimals_are_preserved() {
    let opts = FormatOptions {
        language: "de",
        ..FormatOptions::default()
    };
    for input in [
        "Wir kommen am 3. Oktober.",
        "Am 1. Jänner geht es los.",
        "Punkt 3. die nächste Aufgabe.",
        "Am 1.11.2026 geht es los.",
        "Das kostet 3,5 Euro.",
    ] {
        assert_eq!(fmt(input, &opts), input);
    }
}

#[test]
fn german_abbreviations_do_not_change_other_languages() {
    for language in ["en", "fr", ""] {
        let opts = FormatOptions {
            language,
            ..FormatOptions::default()
        };
        assert!(ends_sentence("ggf.", "en"));
        assert_eq!(
            fmt("Use ggf. then continue.", &opts),
            if language == "en" {
                "Use ggf. Then continue."
            } else {
                "Use ggf. then continue."
            }
        );
    }
    assert_eq!(
        fmt("ask dr. smith. then go.", &en()),
        "Ask dr. smith. Then go."
    );
}

#[test]
fn german_abbreviations_do_not_create_paragraph_breaks() {
    let text = format!("{} ggf. {}", words(44, ""), words(20, "."));
    let hints = [PauseHint {
        words_before: 45,
        gap_ms: 2_000,
    }];
    let opts = FormatOptions {
        language: "de",
        paragraphs: true,
        ..FormatOptions::default()
    };
    assert!(!format_transcript(&text, &hints, &opts).contains('\n'));
}

#[test]
fn keeps_mixed_case_brand_names() {
    assert_eq!(fmt("iPhone is great.", &en()), "iPhone is great.");
    assert_eq!(fmt("ok. eBay sells it.", &en()), "Ok. eBay sells it.");
}

#[test]
fn keeps_protected_terms_lowercase() {
    let terms = vec!["kubectl".to_string()];
    let opts = FormatOptions {
        language: "en",
        protected_terms: &terms,
        ..FormatOptions::default()
    };
    assert_eq!(fmt("kubectl apply works.", &opts), "kubectl apply works.");
    assert_eq!(
        fmt("run it. kubectl works.", &opts),
        "Run it. kubectl works."
    );
}

#[test]
fn abbreviations_and_initials_do_not_end_sentences() {
    assert_eq!(
        fmt("ask dr. smith about it.", &en()),
        "Ask dr. smith about it."
    );
    assert_eq!(fmt("use e.g. the tool.", &en()), "Use e.g. the tool.");
    assert_eq!(fmt("meet j. smith today.", &en()), "Meet j. smith today.");
    assert_eq!(
        fmt("it costs 3. then more.", &en()),
        "It costs 3. then more."
    );
}

#[test]
fn ellipsis_does_not_end_sentence() {
    assert_eq!(fmt("well... maybe not.", &en()), "Well... maybe not.");
}

#[test]
fn code_like_lines_are_left_verbatim() {
    for sample in [
        "let x = 1",
        "use crate::foo",
        "a -> b",
        "fn main() {}",
        "run `ls`",
    ] {
        assert_eq!(fmt(sample, &en()), sample, "sample: {sample}");
    }
}

#[test]
fn capitalizes_each_prose_line_of_multi_line_text() {
    assert_eq!(
        fmt("first part.\n\nsecond part.", &en()),
        "First part.\n\nSecond part."
    );
}

#[test]
fn line_after_unfinished_sentence_is_not_capitalized() {
    assert_eq!(
        fmt("first part\nsecond part", &en()),
        "First part\nsecond part"
    );
}

#[test]
fn code_line_is_verbatim_and_neighbours_are_formatted() {
    assert_eq!(
        fmt("see this.\nlet x  =  1\nand  that.", &en()),
        "See this.\nlet x  =  1\nand that."
    );
}

#[test]
fn normalizes_spacing_per_line() {
    assert_eq!(
        fmt("hello  world .\n\nsecond  line ,  ok", &en()),
        "Hello world.\n\nSecond line, ok"
    );
}

#[test]
fn native_casing_engines_keep_their_own_casing() {
    let opts = FormatOptions {
        language: "en",
        engine_casing_native: true,
        ..FormatOptions::default()
    };
    assert_eq!(fmt("hello. i think so.", &opts), "hello. i think so.");
    // Spacing is still normalized.
    assert_eq!(fmt("hello  world .", &opts), "hello world.");
}

#[test]
fn turkish_casing_is_left_alone() {
    let opts = FormatOptions {
        language: "tr",
        ..FormatOptions::default()
    };
    assert_eq!(fmt("iyi günler. ilk söz.", &opts), "iyi günler. ilk söz.");
}

#[test]
fn leaves_other_latin_languages_casing_alone() {
    let opts = FormatOptions {
        language: "es",
        ..FormatOptions::default()
    };
    assert_eq!(fmt("hola. ¿qué tal?", &opts), "hola. ¿qué tal?");
}

#[test]
fn sentence_capitals_require_an_english_transcript_language() {
    for (language, input) in [
        ("de", "„Wirklich?“ fragte er. dann ging er."),
        ("de-AT", "das gilt ggf. auch morgen."),
        ("fr", "Mme. de Gaulle. « Vraiment? » demanda-t-il."),
        ("es", "Ud. puede venir. hola."),
        ("pl", "np. takie zdanie. potem idziemy."),
        ("nl", "'s morgens. ijzer is sterk."),
        ("", "hello. then we go."),
        ("tr", "iyi günler. ilk söz."),
        ("az", "ilk söz. sonra."),
    ] {
        let opts = FormatOptions {
            language,
            ..FormatOptions::default()
        };
        assert_eq!(fmt(input, &opts), input, "{language}");
    }
    for language in ["en", "en-US", "en_GB", " EN "] {
        let opts = FormatOptions {
            language,
            ..FormatOptions::default()
        };
        assert_eq!(
            fmt("hello. then i go.", &opts),
            "Hello. Then I go.",
            "{language}"
        );
    }
}

#[test]
fn non_english_spacing_and_pause_paragraphs_still_run_without_recasing() {
    for language in ["de", "fr", "es", "pl", "nl", ""] {
        let opts = FormatOptions {
            language,
            paragraphs: true,
            ..FormatOptions::default()
        };
        assert_eq!(fmt("hello  world .", &opts), "hello world.");
        let first = words(45, ".");
        let second = words(20, ".");
        let text = format!("{first} {second}");
        let hints = [PauseHint {
            words_before: 45,
            gap_ms: 2_000,
        }];
        assert_eq!(
            format_transcript(&text, &hints, &opts),
            format!("{first}\n\n{second}")
        );
    }
}

// --- standalone i ---

#[test]
fn beta5_pronoun_casing_preserves_flags_and_token_attachments() {
    for sample in [
        "Use grep -i and /i and \\i.",
        "Keep _i and/i and\\i and.i and_i.",
        ".i is a filename.",
        "Keep i/ i\\ i_ i- and i.txt.",
        "-i is a flag.",
        "Done. /i is a path.",
        "i/ is a path.",
    ] {
        assert_eq!(fmt(sample, &en()), sample, "sample: {sample}");
    }
    assert_eq!(
        fmt("so i, \"i\" and i'm sure i’ll go.", &en()),
        "So I, \"I\" and I'm sure I’ll go."
    );
}

#[test]
fn standalone_i_is_capitalized_in_english() {
    assert_eq!(
        fmt("so i think i'm right and i've seen i'll go i'd say.", &en()),
        "So I think I'm right and I've seen I'll go I'd say."
    );
    // "I." reads as an initial, so no sentence starts after it.
    assert_eq!(fmt("then i. yes", &en()), "Then I. yes");
}

#[test]
fn standalone_i_handles_typographic_apostrophe_and_punctuation() {
    assert_eq!(fmt("well, i’m here, i.", &en()), "Well, I’m here, I.");
}

#[test]
fn i_is_not_touched_outside_english_or_inside_words() {
    let es = FormatOptions {
        language: "es",
        ..FormatOptions::default()
    };
    assert_eq!(fmt("dijo i luego.", &es), "dijo i luego.");
    assert_eq!(fmt("this is it.", &en()), "This is it.");
    assert_eq!(fmt("see (i) below", &en()), "See (i) below");
}

#[test]
fn english_region_codes_count_as_english() {
    let opts = FormatOptions {
        language: "en-US",
        ..FormatOptions::default()
    };
    assert_eq!(fmt("so i know.", &opts), "So I know.");
    let opts = FormatOptions {
        language: "en_GB",
        ..FormatOptions::default()
    };
    assert_eq!(fmt("so i know.", &opts), "So I know.");
}
