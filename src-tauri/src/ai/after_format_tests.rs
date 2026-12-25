use super::*;
use crate::ai::polish_eval::{run_fixture, EvalArgs};
use serde_json::{json, Value};
use std::{fs, path::Path};

fn args(dir: &Path, rows: &[Value], after_format: bool) -> EvalArgs {
    let golden = dir.join("rows.jsonl");
    let rows: String = rows.iter().map(|row| format!("{row}\n")).collect();
    fs::write(&golden, rows).unwrap();
    EvalArgs {
        app: None,
        golden,
        fixture: None,
        provider: vec![],
        model: vec![],
        record: None,
        judge: None,
        skip_shadow: true,
        default_language: None,
        after_format,
        out: dir.join("out"),
        concurrency: 1,
    }
}

/// JSON report, Markdown report.
fn run(rows: &[Value], after_format: bool) -> (Value, String, String) {
    let dir = tempfile::tempdir().unwrap();
    let args = args(dir.path(), rows, after_format);
    run_fixture(&args).unwrap();
    let json = fs::read_to_string(args.out.join("skip-shadow.json")).unwrap();
    let md = fs::read_to_string(args.out.join("skip-shadow.md")).unwrap();
    (serde_json::from_str(&json).unwrap(), json, md)
}

fn error(rows: &[Value]) -> String {
    let dir = tempfile::tempdir().unwrap();
    run_fixture(&args(dir.path(), rows, false))
        .unwrap_err()
        .to_string()
}

fn case(id: &str, safe_to_skip: Option<bool>) -> Value {
    let mut case = json!({"id": id, "input": "um we should ship it tomorrow", "style": "clean",
        "language": "en", "tags": [], "expect": {}});
    if let Some(safe) = safe_to_skip {
        case["safe_to_skip"] = json!(safe);
    }
    case
}

#[test]
fn flag_needs_skip_shadow_and_no_fixture() {
    let dir = tempfile::tempdir().unwrap();
    let mut args = args(dir.path(), &[json!({"text": "Ready."})], true);
    args.skip_shadow = false;
    assert!(args.offline(), "must fail before the app starts");
    assert_eq!(
        run_fixture(&args).unwrap_err().to_string(),
        "--after-format requires --skip-shadow"
    );

    args.skip_shadow = true;
    args.fixture = Some(dir.path().join("fixture.jsonl"));
    assert_eq!(
        run_fixture(&args).unwrap_err().to_string(),
        "--after-format cannot be combined with --fixture (fixtures record responses to raw golden input)"
    );
    assert!(!args.out.exists());
}

#[test]
fn formatting_changes_only_the_unlabelled_hypothetical() {
    let take = "we should ship it tomorrow.";
    let en = Some("en");
    assert_eq!(
        prepare(take, Some("whisper"), en),
        "We should ship it tomorrow."
    );
    // The default engine keeps its own casing; a blank engine is the default.
    for engine in [None, Some(""), Some("  "), Some("parakeet")] {
        assert_eq!(prepare(take, engine, en), take, "{engine:?}");
        assert_eq!(prepare("um Ready.", engine, en), "Ready.", "{engine:?}");
    }

    let rows = [
        case("labelled", Some(false)),
        case("unlabelled", None),
        json!({"recognized_text": take, "language": "en", "engine": "whisper"}),
    ];
    let (raw, _, raw_md) = run(&rows, false);
    let (report, _, md) = run(&rows, true);
    for untouched in ["policies", "labeled_calibration", "unlabeled", "case_count"] {
        assert_eq!(report[untouched], raw[untouched], "{untouched}");
    }
    assert!(raw.get("after_format").is_none());
    assert!(!raw_md.contains("after format"));
    assert!(!raw_md.contains("hosted polish input"));

    let after = &report["after_format"];
    assert_eq!(after["assumption"], CAVEAT);
    assert!(md.contains(CAVEAT));
    for policy in ["baseline_skip_rs", "candidate_lexical_shadow"] {
        assert_eq!(after["current"][policy]["evaluated"], 2, "{policy}");
        assert_eq!(after["current"][policy]["skipped"], 0, "{policy}");
        assert_eq!(after["hypothetical"][policy]["skipped"], 1, "{policy}");
    }
    assert!(md.contains("| baseline_skip_rs | raw | 2 | 0 | 0.0% |"));
    assert!(md.contains("| baseline_skip_rs | after format | 2 | 1 | 50.0% |"));
    assert!(md.contains("## Unlabelled after format (hypothetical): baseline_skip_rs"));
}

fn blocker<'a>(calibration: &'a Value, code: &str) -> &'a Value {
    calibration["blockers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["blocker"] == code)
        .unwrap()
}

#[test]
fn hosted_polish_input_drops_outer_whitespace() {
    let (report, _, md) = run(
        &[json!({"text": " We should ship it tomorrow. ", "language": "en"})],
        true,
    );
    assert_eq!(
        blocker(&report["unlabeled"], "whitespace")["sole_blocker"],
        1
    );
    let after = &report["after_format"];
    for policy in ["baseline_skip_rs", "candidate_lexical_shadow"] {
        assert_eq!(after["current"][policy]["skipped"], 0, "{policy}");
        assert_eq!(
            after["hosted_polish_input"][policy]["skipped"], 1,
            "{policy}"
        );
        assert_eq!(after["hypothetical"][policy]["skipped"], 1, "{policy}");
        assert!(md.contains(&format!(
            "| {policy} | hosted polish input | 1 | 1 | 100.0% |"
        )));
    }
    assert!(md.contains("## Unlabelled hosted polish input: baseline_skip_rs"));
}

#[test]
fn hosted_polish_input_keeps_fillers_for_polish() {
    let (report, _, _) = run(&[json!({"text": "um Ready.", "language": "en"})], true);
    let after = &report["after_format"];
    let hosted = &after["hosted_polish_input"]["baseline_skip_rs"];
    assert_eq!(hosted["skipped"], 0);
    assert_eq!(blocker(hosted, "filler_or_hedge_word")["any_blocker"], 1);
    assert_eq!(after["hypothetical"]["baseline_skip_rs"]["skipped"], 1);
}

#[test]
fn recognized_text_is_an_alias_and_only_one_alias_is_allowed() {
    let (report, _, _) = run(&[json!({"recognized_text": "Ready."})], false);
    assert_eq!(report["unlabeled"]["evaluated"], 1);
    for other in ["text", "input", "transcript"] {
        let mut row = json!({"recognized_text": "Ready."});
        row[other] = json!("Ready.");
        assert_eq!(
            error(&[row]),
            "Invalid evaluation JSON at line 1",
            "{other}"
        );
    }
}

#[test]
fn empty_and_error_rows_are_counted_outside_the_denominator() {
    let (report, _, md) = run(
        &[
            json!({"text": ""}),
            json!({"transcript": ""}),
            json!({"recognized_text": ""}),
            json!({"error": "recognizer crashed"}),
            json!({"text": "   "}),
        ],
        false,
    );
    assert_eq!(report["skipped_empty_rows"], 3);
    assert_eq!(report["skipped_error_rows"], 1);
    assert_eq!(report["case_count"], 1);
    assert_eq!(report["unlabeled"]["word_buckets"][0]["count"], 1);
    assert!(md.contains("Replay rows not evaluated: 3 empty, 1 recognizer errors."));

    let (golden_only, _, md) = run(&[case("labelled", Some(false))], false);
    assert!(golden_only.get("skipped_empty_rows").is_none());
    assert!(!md.contains("Replay rows not evaluated"));
}

#[test]
fn a_null_error_beside_text_is_a_successful_row() {
    let (report, _, _) = run(
        &[
            json!({"text": "Ready.", "error": null}),
            json!({"text": "", "error": null}),
        ],
        false,
    );
    assert_eq!(report["unlabeled"]["evaluated"], 1);
    assert_eq!(report["skipped_empty_rows"], 1);
    assert_eq!(report["skipped_error_rows"], 0);
}

#[test]
fn malformed_skips_and_broken_golden_rows_fail_closed() {
    for bad in [
        json!({"input": ""}),
        json!({"error": null}),
        json!({"error": ""}),
        json!({"error": 7}),
        json!({"error": "boom", "text": "Ready."}),
        json!({"error": "boom", "text": ""}),
        json!({"text": "", "tags": []}),
        json!({"error": "boom", "expect": {}}),
        json!({"error": "boom", "safe_to_skip": true}),
    ] {
        assert_eq!(
            error(&[json!({"text": "Ready."}), bad.clone()]),
            "Invalid evaluation JSON at line 2",
            "{bad}"
        );
    }
    assert_eq!(
        error(&[json!({"text": ""}), json!({"error": "boom"})]),
        "Evaluation set is empty"
    );
}

#[test]
fn no_row_content_reaches_a_report_or_an_error() {
    let rows = [
        json!({"id": "Zorvi-id", "recognized_text": "um Zorvi quartz", "engine": "Zorvi-engine"}),
        json!({"id": "Zorvi-id", "error": "Zorvi failed at /Users/Zorvi/take.wav"}),
        json!({"id": "Zorvi-id", "text": ""}),
    ];
    let dir = tempfile::tempdir().unwrap();
    let args = args(dir.path(), &rows, true);
    let stdout =
        super::super::skip_report::write_report(&args.out, &args.golden, Some("en"), None, true)
            .unwrap();
    let read = |name| fs::read_to_string(args.out.join(name)).unwrap();
    let failure = error(&[json!({"error": "Zorvi", "text": "Zorvi"})]);
    for output in [
        stdout,
        read("skip-shadow.json"),
        read("skip-shadow.md"),
        failure,
    ] {
        let lower = output.to_lowercase();
        for secret in ["zorvi", "quartz", ".wav", "rows.jsonl"] {
            assert!(!lower.contains(secret), "{secret}");
        }
    }
}
