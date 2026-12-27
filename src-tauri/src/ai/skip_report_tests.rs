use super::*;
use crate::ai::polish_eval::{load_golden, run_fixture, EvalArgs};
use crate::ai::skip::{should_skip, skip_blockers_with_word_limit, DEFAULT_MAX_WORDS};
use serde_json::{json, Value};
use transcript_text::disfluency::DisfluencyPolicy;

fn golden_path() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("perf-corpus/polish/golden.jsonl")
}

/// Runs the report over `lines`; returns stdout, JSON and Markdown.
fn run(lines: &[Value]) -> (String, String, String) {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("rows.jsonl");
    let rows: String = lines.iter().map(|line| format!("{line}\n")).collect();
    fs::write(&input, rows).unwrap();
    let stdout = write_report(dir.path(), &input, None, None, false).unwrap();
    let read = |name| fs::read_to_string(dir.path().join(name)).unwrap();
    (stdout, read("skip-shadow.json"), read("skip-shadow.md"))
}

fn blocker<'a>(calibration: &'a Value, code: &str) -> &'a Value {
    calibration["blockers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["blocker"] == code)
        .unwrap()
}

/// A clean sentence of `words` distinct words.
fn sentence(words: usize) -> String {
    let rest: Vec<_> = (1..words).map(|i| format!("word{i}")).collect();
    format!("Ready {}.", rest.join(" "))
}

#[test]
fn should_skip_is_exactly_no_blockers_on_the_golden_set() {
    for case in load_golden(&golden_path()).unwrap() {
        for policy in [DisfluencyPolicy::Keep, DisfluencyPolicy::RemoveHesitations] {
            let preset = case.style.preset();
            let language = case.language.as_deref();
            // Golden inputs rarely name a language, so English is tried too.
            for language in [language, Some("en")] {
                assert_eq!(
                    should_skip(&case.input, preset, language, policy),
                    skip_blockers_with_word_limit(
                        &case.input,
                        preset,
                        language,
                        policy,
                        Some(DEFAULT_MAX_WORDS),
                    )
                    .is_empty(),
                    "{}",
                    case.id
                );
            }
        }
    }
}

#[test]
fn sole_blocker_separates_length_from_other_reasons() {
    let filler = format!("Um {}", sentence(34));
    let (_, json, _) = run(&[
        json!({"text": filler, "language": "en"}),
        json!({"text": sentence(35), "language": "en"}),
    ]);
    let report: Value = serde_json::from_str(&json).unwrap();
    let calibration = &report["unlabeled"];
    let word_limit = blocker(calibration, "word_limit");
    assert_eq!(word_limit["first_blocker"], 2);
    assert_eq!(word_limit["any_blocker"], 2);
    assert_eq!(word_limit["sole_blocker"], 1);
    let fillers = blocker(calibration, "filler_or_hedge_word");
    assert_eq!(fillers["first_blocker"], 0);
    assert_eq!(fillers["any_blocker"], 1);
    assert_eq!(fillers["sole_blocker"], 0);
    let skipped: Vec<_> = calibration["word_limits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| (l["max_words"].as_u64(), l["skipped"].as_u64().unwrap()))
        .collect();
    assert_eq!(
        skipped,
        [(Some(30), 0), (Some(60), 1), (Some(100), 1), (None, 1)]
    );
    assert_eq!(calibration["word_buckets"][3]["count"], 2);
}

#[test]
fn word_counts_land_on_the_right_side_of_each_boundary() {
    let rows: Vec<_> = [0, 10, 11, 30, 31, 60, 61, 100, 101]
        .into_iter()
        .map(|words| {
            let text = if words == 0 {
                "   ".into()
            } else {
                sentence(words)
            };
            json!({"text": text, "language": "en"})
        })
        .collect();
    let (_, json, _) = run(&rows);
    let report: Value = serde_json::from_str(&json).unwrap();
    let calibration = &report["unlabeled"];
    let column = |table: &str, key: &str| -> Vec<u64> {
        calibration[table]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row[key].as_u64().unwrap())
            .collect()
    };
    assert_eq!(column("word_buckets", "count"), [1, 1, 2, 2, 2, 1]);
    assert_eq!(column("word_buckets", "skipped"), [0, 1, 2, 0, 0, 0]);
    assert_eq!(column("word_limits", "skipped"), [3, 5, 7, 8]);
    let word_limit = blocker(calibration, "word_limit");
    assert_eq!(word_limit["any_blocker"], 5);
    assert_eq!(word_limit["sole_blocker"], 5);
}

#[test]
fn unlabelled_replay_rows_report_skip_rates_without_accuracy_columns() {
    let (stdout, json, md) = run(&[
        json!({"text": "Ready.", "language": "en"}),
        json!({"transcript": "Ready."}),
        json!({"input": sentence(101), "language": "en", "style": "message"}),
        json!({"text": "Ready.", "language": "en", "style": "off"}),
    ]);
    for report in [&stdout, &md] {
        for heading in ["Precision", "Recall", "False skip", "## Labelled"] {
            assert!(!report.contains(heading), "{heading}");
        }
        assert!(report.contains("| non_english | 1 | 1 | 1 |"), "{report}");
    }
    for key in ["precision", "recall", "false_skip"] {
        assert!(!json.contains(key), "{key}");
    }
    let report: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(report["unlabeled_count"], 4);
    let calibration = &report["unlabeled"];
    assert_eq!(calibration["evaluated"], 3);
    assert_eq!(calibration["polish_disabled"], 1);
    assert_eq!(calibration["skipped"], 1);
    assert_eq!(calibration["word_limits"][3]["skipped"], 2);
    assert_eq!(calibration["word_buckets"][1]["count"], 2);
    assert_eq!(calibration["word_buckets"][5]["count"], 1);
}

#[test]
fn unlabelled_text_ids_and_paths_never_reach_a_report() {
    let (stdout, json, md) = run(&[json!({
        "id": "Zorvi-private-meeting.wav",
        "text": "Zorvi quartz Zorvi quartz, no wait.",
        "language": "en"
    })]);
    for report in [&stdout, &json, &md] {
        let lower = report.to_lowercase();
        for secret in ["zorvi", "quartz", ".wav", "rows.jsonl"] {
            assert!(!lower.contains(secret), "{secret}");
        }
    }
}

#[test]
fn bad_lines_fail_by_number_without_echoing_them() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("rows.jsonl");
    for bad in [
        "Zorvi not json",
        r#"{"id":"Zorvi"}"#,
        r#"{"text":"Zorvi","style":"Zorvi"}"#,
        // A golden case with a mistake must not lose its label silently.
        r#"{"id":"a","input":"Zorvi","style":"clean","tags":[],"safe_to_skip":true}"#,
    ] {
        fs::write(&input, format!("{{\"text\":\"Ready.\"}}\n{bad}\n")).unwrap();
        let error = write_report(dir.path(), &input, None, None, false)
            .unwrap_err()
            .to_string();
        assert_eq!(error, "Invalid evaluation JSON at line 2");
    }
}

#[test]
fn labelled_golden_set_keeps_the_accuracy_table_and_adds_calibration() {
    let out = tempfile::tempdir().unwrap();
    let args = EvalArgs {
        app: None,
        golden: golden_path(),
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
    let md = fs::read_to_string(out.path().join("skip-shadow.md")).unwrap();
    assert!(md.contains("| Precision | Recall | False skip |"));
    assert!(md.contains("## Labelled calibration: baseline_skip_rs"));
}
