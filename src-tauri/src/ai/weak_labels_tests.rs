use crate::ai::polish_eval::{run_fixture, EvalArgs};
use serde_json::{json, Value};
use std::{fs, path::Path};

fn jsonl(path: &Path, lines: &[Value]) {
    let rows: String = lines.iter().map(|line| format!("{line}\n")).collect();
    fs::write(path, rows).unwrap();
}

fn args(golden: &Path, fixture: Option<&Path>, out: &Path, language: Option<&str>) -> EvalArgs {
    EvalArgs {
        app: None,
        golden: golden.to_path_buf(),
        fixture: fixture.map(Path::to_path_buf),
        provider: vec![],
        model: vec![],
        record: None,
        judge: None,
        skip_shadow: true,
        default_language: language.map(str::to_owned),
        after_format: false,
        out: out.to_path_buf(),
        concurrency: 1,
    }
}

fn report(out: &Path) -> Value {
    serde_json::from_slice(&fs::read(out.join("skip-shadow.json")).unwrap()).unwrap()
}

#[test]
fn default_language_is_rejected_without_skip_shadow_or_a_language_code() {
    let dir = tempfile::tempdir().unwrap();
    let golden = dir.path().join("rows.jsonl");
    jsonl(&golden, &[json!({"text": "Ready."})]);
    let out = dir.path().join("out");

    let mut without_shadow = args(&golden, None, &out, Some("en"));
    without_shadow.skip_shadow = false;
    assert!(without_shadow.offline(), "must fail before the app starts");
    assert_eq!(
        run_fixture(&without_shadow).unwrap_err().to_string(),
        "--default-language requires --skip-shadow"
    );

    for invalid in [
        "Zorvi private words",
        "Zorvi/notes",
        "zz-zorvi-and-much-more",
        "éé",
        "z",
        "",
        "AUTO",
        "unknown",
        "--",
        "99",
        "en-",
        "en-1",
    ] {
        let error = run_fixture(&args(&golden, None, &out, Some(invalid)))
            .unwrap_err()
            .to_string();
        assert_eq!(
            error,
            "--default-language must be a language code such as en or pt-BR"
        );
    }
    assert!(!out.exists());
}

#[test]
fn default_language_fills_only_missing_replay_languages() {
    let labelled = |id: &str, language: Option<&str>| {
        json!({"id": id, "input": "Ready.", "style": "clean", "language": language,
               "tags": [], "expect": {}, "safe_to_skip": true})
    };
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("rows.jsonl");
    jsonl(
        &input,
        &[
            labelled("a", None),
            labelled("b", Some("en")),
            json!({"text": "Ready."}),
            json!({"text": "Ready.", "language": null}),
            json!({"text": "Ready.", "language": "de"}),
        ],
    );
    let run = |name: &str, language| {
        let out = dir.path().join(name);
        run_fixture(&args(&input, None, &out, language)).unwrap();
        let md = fs::read_to_string(out.join("skip-shadow.md")).unwrap();
        (report(&out), md)
    };
    let (plain, plain_md) = run("plain", None);
    let (assumed, assumed_md) = run("assumed", Some("en"));

    assert_eq!(plain["unlabeled"]["skipped"], 0);
    assert_eq!(assumed["unlabeled"]["skipped"], 2);
    let non_english = |report: &Value| {
        report["unlabeled"]["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["blocker"] == "non_english")
            .unwrap()["any_blocker"]
            .clone()
    };
    assert_eq!(non_english(&plain), 3);
    assert_eq!(non_english(&assumed), 1);

    // The human-labelled numbers must not move.
    assert_eq!(assumed["policies"], plain["policies"]);
    assert_eq!(assumed["labeled_calibration"], plain["labeled_calibration"]);
    assert_eq!(assumed["labeled_calibration"]["skipped"], 1);

    assert_eq!(assumed["default_language"], "en");
    assert!(assumed_md.contains("Assumed default language: en"));
    assert!(plain.get("default_language").is_none());
    assert!(!plain_md.contains("Assumed default language"));
    assert!(plain.get("weak_labels").is_none());
}

#[test]
fn weak_labels_count_only_polished_responses_per_provider_and_model() {
    let case = |id: &str, style: &str| {
        json!({"id": format!("zorvi-{id}"), "input": "Quartz is ready.", "style": style,
               "tags": [], "expect": {}})
    };
    let row = |id: &str, model: &str, output: &str, outcome: Option<&str>| {
        let mut row = json!({"id": format!("zorvi-{id}"), "output": output,
                             "provider": "test", "model": model});
        if let Some(outcome) = outcome {
            row["outcome"] = outcome.into();
        }
        row
    };
    let dir = tempfile::tempdir().unwrap();
    let golden = dir.path().join("zorvi-golden.jsonl");
    let mut cases: Vec<_> = ["1", "2", "3", "4", "5", "6", "7"]
        .iter()
        .map(|id| case(id, "clean"))
        .collect();
    cases.push(case("off", "off"));
    // Production never skips Writing: a `run` observation.
    cases.push(case("writing", "writing"));
    jsonl(&golden, &cases);

    let same = "Quartz is ready.";
    let polished = Some("polished");
    let fixture = dir.path().join("zorvi-fixture.jsonl");
    jsonl(
        &fixture,
        &[
            row("1", "first", "Quartz is ready!", polished),
            row("2", "first", same, polished),
            row("3", "first", same, Some("skipped")),
            row("4", "first", same, Some("fallback_raw")),
            // Claims success, but the guard rejects it.
            row("5", "first", &"quartz ".repeat(40), polished),
            row("6", "first", same, None),
            row("off", "first", same, polished),
            row("writing", "first", same, polished),
            // The same id in another group is its own observation.
            row("1", "second", same, Some("skipped")),
        ],
    );
    let out = dir.path().join("out");
    run_fixture(&args(&golden, Some(&fixture), &out, Some("en"))).unwrap();

    let weak = report(&out)["weak_labels"].clone();
    let counts = |policy: &str, sc: u32, su: u32, rc: u32, ru: u32, rate: Option<f64>| {
        json!({"policy": policy, "skip_changed": sc, "skip_unchanged": su,
               "run_changed": rc, "run_unchanged": ru, "changed_among_skips_rate": rate})
    };
    assert_eq!(
        weak,
        json!({"groups": [
            {"provider": "test", "model": "first", "eligible": 3, "excluded_skipped": 1,
             "excluded_fallback": 2, "excluded_unknown_outcome": 1,
             "excluded_polish_disabled": 1, "unmatched_cases": 1,
             "policies": [
                counts("baseline_skip_rs", 1, 1, 0, 1, Some(0.5)),
                counts("candidate_lexical_shadow", 1, 1, 0, 1, Some(0.5)),
             ]},
            {"provider": "test", "model": "second", "eligible": 0, "excluded_skipped": 1,
             "excluded_fallback": 0, "excluded_unknown_outcome": 0,
             "excluded_polish_disabled": 0, "unmatched_cases": 8,
             "policies": [
                counts("baseline_skip_rs", 0, 0, 0, 0, None),
                counts("candidate_lexical_shadow", 0, 0, 0, 0, None),
             ]},
        ]})
    );

    let md = fs::read_to_string(out.join("skip-shadow.md")).unwrap();
    assert!(md.contains("| test | second | baseline_skip_rs | 0 | 0 | 0 | 0 | N/A |"));
    let json = fs::read_to_string(out.join("skip-shadow.json")).unwrap();
    // No labelled cases, so nothing in either report may name one.
    for text in [&md, &json] {
        let lower = text.to_lowercase();
        for secret in ["zorvi", "quartz", ".jsonl"] {
            assert!(!lower.contains(secret), "{secret}");
        }
    }
}
