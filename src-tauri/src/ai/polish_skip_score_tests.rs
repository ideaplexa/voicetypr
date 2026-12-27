use super::*;
use crate::ai::polish_eval::{load_golden, run_fixture, EvalArgs};
use std::{fs, path::Path};
use transcript_text::disfluency::DisfluencyPolicy;

fn case(
    id: &str,
    input: &str,
    style: &str,
    language: Option<&str>,
    safe: Option<bool>,
) -> GoldenCase {
    serde_json::from_value(serde_json::json!({
        "id": id, "input": input, "style": style, "language": language,
        "tags": [], "expect": {}, "safe_to_skip": safe
    }))
    .unwrap()
}

#[test]
fn matrix_counts_and_zero_denominators() {
    let empty = Matrix::default();
    assert_eq!(empty.skip_precision, None);
    assert_eq!(empty.skip_recall, None);
    assert_eq!(empty.false_skip_rate, None);

    let mut only_runs = Matrix::default();
    only_runs.add(false, false);
    assert_eq!(only_runs.skip_precision, None);
    assert_eq!(only_runs.skip_recall, None);
    assert_eq!(only_runs.false_skip_rate, Some(0.0));

    let mut matrix = Matrix::default();
    for (safe, skipped) in [(true, true), (true, true), (true, true), (false, true)] {
        matrix.add(safe, skipped);
    }
    matrix.add(false, false);
    matrix.add(true, false);
    assert_eq!(
        (
            matrix.tp,
            matrix.fp,
            matrix.tn,
            matrix.fn_count,
            matrix.labeled_count
        ),
        (3, 1, 1, 1, 6)
    );
    assert_eq!(matrix.skip_precision, Some(0.75));
    assert_eq!(matrix.skip_recall, Some(0.75));
    assert_eq!(matrix.false_skip_rate, Some(0.5));
}

#[test]
fn languages_disabled_and_unlabelled_cases_are_separated() {
    let report = evaluate(&[
        case("a", "Ready.", "clean", Some("en-US"), Some(true)),
        case("b", "Ready.", "clean", None, Some(true)),
        case("c", "Listo.", "clean", Some("es"), Some(true)),
        case("d", "Ready.", "off", Some("en"), Some(true)),
        case("e", "Ready.", "clean", Some("en"), None),
        case("f", "Ready.", "clean", Some("PRIVATE WORDS"), Some(false)),
    ]);
    assert_eq!(report.unlabeled_count, 1);
    assert_eq!(report.polish_disabled_count, 1);
    for score in &report.policies {
        assert_eq!(score.overall.labeled_count, 4);
        assert_eq!(
            score.per_language.keys().collect::<Vec<_>>(),
            ["en", "es", "other", "unknown"]
        );
        // Unknown language is never assumed to be English.
        assert_eq!(score.per_language["unknown"].fn_count, 1);
        assert_eq!(score.per_language["en"].tp, 1);
    }
    assert_eq!(report.policies[0].per_language["es"].fn_count, 1);
    // The candidate is English only until other languages have labels.
    assert_eq!(report.policies[1].per_language["es"].fn_count, 1);
}

#[test]
fn blank_language_reports_as_unknown() {
    for language in [None, Some(""), Some("   ")] {
        assert_eq!(language_key(language), "unknown");
    }
}

fn candidate_skips(input: &str) -> bool {
    candidate(input, EnhancementPreset::CleanDictation, Some("en"))
}

fn long_take(tail: &str) -> String {
    let filler: Vec<_> = (0..40).map(|i| format!("word{i}")).collect();
    format!("Ready {} done. {tail}", filler.join(" "))
}

#[test]
fn candidate_allows_long_takes_and_benign_words_inside_a_clause() {
    for input in [
        "I have no concerns.",
        "It actually passed.",
        "I like the layout.",
        "I would rather ship it.",
        "We are sorry about the delay.",
        "Haha haha that works.",
        "Please wait for the build.",
    ] {
        assert!(candidate_skips(input), "{input}");
        assert!(candidate_skips(&long_take(input)), "{input}");
    }
}

#[test]
fn candidate_runs_polish_on_take_backs_commands_and_edits() {
    for input in [
        "Book the room for Monday. Wait, Tuesday.",
        "Book it for Monday wait, Tuesday.",
        "Oh wait that is the old file.",
        "Send it Monday, never mind, Friday.",
        "Send it Monday. Nevermind.",
        "Send it Monday. Correction, Friday.",
        "Send it Monday, change that to Friday.",
        "Send it Monday, make that Friday.",
        "Send the draft, forget that, send the final.",
        "Ship it today. Delete that.",
        "Ship it today. Undo that.",
        "Ship it today. Cancel that.",
        "Ship it today, scratch that, tomorrow.",
        "Ship it today delete last word tomorrow.",
        "Ship it today remove the last sentence now.",
        "Thanks for the update line break more soon.",
        "Thanks for the update new line more soon.",
        "Thanks for the update new paragraph more soon.",
        "I mean send it.",
        "It is sort of done.",
        "Send it Monday or rather Friday.",
        "Send it Monday no wait Friday.",
        "Send it Monday actually make it Friday.",
        "I meant the other one.",
        "No, send it Friday.",
        "Actually send it Friday.",
        "Sorry send it Friday.",
        "Ask Priya, no, ask Zorvi.",
        "Ask Priya no, ask Zorvi.",
        "Make it blue, like, teal.",
        "Send it Friday, actually.",
        "Send it Friday. Rather Monday.",
        "Ready. then send it.",
        "Send it send it.",
        "Uh ready.",
        "Ready",
    ] {
        assert!(!candidate_skips(input), "{input}");
        assert!(!candidate_skips(&long_take(input)), "{input}");
    }
    assert!(!candidate("Ready.", EnhancementPreset::Code, Some("en")));
    for language in [None, Some("de"), Some("es"), Some("pl")] {
        assert!(!candidate(
            "Ready.",
            EnhancementPreset::CleanDictation,
            language
        ));
    }
}

#[test]
fn candidate_stays_fast_on_long_takes() {
    // Meant repeats are the worst case: every n-gram length matches everywhere.
    let repeated = format!("Haha{}.", " haha".repeat(499));
    let varied = format!(
        "Ready {}.",
        (0..499)
            .map(|i| format!("word{i}"))
            .collect::<Vec<_>>()
            .join(" ")
    );
    for input in [repeated, varied] {
        let started = std::time::Instant::now();
        assert!(candidate_skips(&input));
        let elapsed = started.elapsed();
        println!("500 words: {elapsed:?}");
        // Loose enough for a loaded debug runner; re-slicing took far longer.
        assert!(elapsed.as_millis() < 250, "{elapsed:?}");
    }
}

/// Delete this when production deliberately moves away from the baseline.
#[test]
fn frozen_baseline_matches_production_today() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut inputs: Vec<String> = load_golden(&repo.join("perf-corpus/polish/golden.jsonl"))
        .unwrap()
        .into_iter()
        .map(|case| case.input)
        .collect();
    for phrase in [
        "you know",
        "i mean",
        "sort of",
        "kind of",
        "oh wait",
        "never mind",
        "nevermind",
        "correction",
        "change that",
        "make that",
        "forget that",
        "delete that",
        "undo that",
        "line break",
        "scratch that",
        "new line",
        "cancel that",
        "wait",
        "no",
        "like",
        "sorry",
        "rather",
        "actually",
        "um",
        "haha haha",
    ] {
        inputs.push(format!("Send {phrase} today."));
        inputs.push(format!("Send it, {phrase}."));
    }
    inputs.push(long_take("Ready."));
    inputs.push(" hello  there\n".into());
    for input in &inputs {
        for preset in [EnhancementPreset::CleanDictation, EnhancementPreset::Code] {
            for language in [None, Some("en-US"), Some("de")] {
                for policy in [DisfluencyPolicy::Keep, DisfluencyPolicy::RemoveHesitations] {
                    for cap in [None, Some(skip_legacy::MAX_WORDS)] {
                        assert_eq!(
                            skip_legacy::blockers(input, preset, language, policy, cap),
                            skip::skip_blockers_with_word_limit(
                                input, preset, language, policy, cap
                            ),
                            "{input}"
                        );
                    }
                }
                assert_eq!(
                    skip_legacy::should_skip(input, preset, language),
                    skip::should_skip(input, preset, language, POLICY),
                    "{input}"
                );
            }
        }
    }
}

#[test]
fn offline_run_writes_reports_without_transcript_text() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let out = tempfile::tempdir().unwrap();
    let args = EvalArgs {
        app: None,
        golden: repo.join("perf-corpus/polish/golden.jsonl"),
        fixture: None,
        provider: vec![],
        model: vec![],
        record: None,
        judge: None,
        skip_shadow: true,
        default_language: None,
        after_format: false,
        out: out.path().to_path_buf(),
        concurrency: 4,
    };
    run_fixture(&args).unwrap();
    assert!(!out.path().join("scorecard.json").exists());
    let json = fs::read_to_string(out.path().join("skip-shadow.json")).unwrap();
    let md = fs::read_to_string(out.path().join("skip-shadow.md")).unwrap();
    for case in load_golden(&args.golden).unwrap() {
        assert!(!json.contains(&case.input), "{}", case.id);
        assert!(!md.contains(&case.input), "{}", case.id);
    }
    let report: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(report["policies"][0]["overall"]["labeled_count"], 34);
    println!("{md}");

    let live_option = EvalArgs {
        judge: Some("openai:model".into()),
        ..args
    };
    assert!(run_fixture(&live_option).is_err());
}
