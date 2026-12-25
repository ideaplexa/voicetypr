use super::*;
use crate::ai::polish_eval::{load_golden, run_fixture, EvalArgs};
use std::{fs, path::Path};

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
    assert_eq!(report.policies[1].per_language["es"].tp, 1);
}

#[test]
fn blank_language_reports_as_unknown() {
    for language in [None, Some(""), Some("   ")] {
        assert_eq!(language_key(language), "unknown");
    }
}

#[test]
fn candidate_runs_polish_on_take_backs_and_unclean_text() {
    let skips =
        |input, language| candidate(input, EnhancementPreset::CleanDictation, Some(language));
    for input in [
        "I have no concerns.",
        "It actually passed.",
        "Haha haha that works.",
    ] {
        assert!(skips(input, "en"), "{input}");
    }
    for input in [
        "Thursday, actually make that Friday.",
        "Ask Priya, no, ask Zorvi.",
        "Ready. then send it.",
        "Send it send it.",
        "Uh, ready.",
        "Ready",
    ] {
        assert!(!skips(input, "en"), "{input}");
    }
    assert!(!skips("Ähm, fertig.", "de"));
    assert!(!skips("Gotowe.", "pl"));
    assert!(!candidate("Ready.", EnhancementPreset::Code, Some("en")));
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
