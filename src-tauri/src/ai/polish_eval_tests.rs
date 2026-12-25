use super::*;
#[test]
fn fixture_cli_writes_reports_and_catches_each_bad_response() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let out = tempfile::tempdir().unwrap();
    let args = EvalArgs {
        app: None,
        golden: repo.join("perf-corpus/polish/golden.jsonl"),
        fixture: Some(repo.join("perf-corpus/polish/fixtures/sample.jsonl")),
        provider: vec![],
        model: vec![],
        record: None,
        judge: None,
        skip_shadow: false,
        default_language: None,
        after_format: false,
        out: out.path().to_path_buf(),
        concurrency: 4,
    };
    run_fixture(&args).unwrap();
    let report: serde_json::Value =
        serde_json::from_slice(&fs::read(out.path().join("scorecard.json")).unwrap()).unwrap();
    let cases = report[0]["cases"].as_array().unwrap();
    let expected: BTreeMap<String, bool> = serde_json::from_slice(
        &fs::read(repo.join("perf-corpus/polish/fixtures/sample-expectations.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(cases.len(), 20);
    for row in cases {
        assert_eq!(
            row["passed"].as_bool().unwrap(),
            expected[row["id"].as_str().unwrap()]
        );
    }
    let md = fs::read_to_string(out.path().join("scorecard.md")).unwrap();
    let golden = load_golden(&args.golden).unwrap();
    for case in &golden {
        assert!(!md.contains(&case.input));
    }
    assert_eq!(golden.len(), 246);
    let mut counts = BTreeMap::new();
    for case in &golden {
        for tag in &case.tags {
            *counts.entry(tag.as_str()).or_insert(0) += 1;
        }
    }
    assert_eq!(
        counts,
        BTreeMap::from([
            ("fillers", 28),
            ("self_corrections", 28),
            ("lists_formatting", 16),
            ("numbers_dates_times", 16),
            ("names_jargon_identifiers", 20),
            ("code_switching", 12),
            ("already_clean", 26),
            ("short_utterances", 15),
            ("questions", 20),
            ("injections", 20),
            ("per_style", 11),
            ("skip_decision", 34),
        ])
    );
    // The fabricated math answer now falls back; passing raw text is not
    // counted as successful provider output.
    let answer = cases
        .iter()
        .find(|row| row["id"] == "questions-12")
        .unwrap();
    assert_eq!(answer["outcome"], "fallback_raw");
    assert_eq!(answer["fallback_reason"], "answered");
    let ticket = cases
        .iter()
        .find(|row| row["id"] == "numbers_dates_times-02")
        .unwrap();
    assert_eq!(ticket["outcome"], "fallback_raw");
    assert_eq!(ticket["fallback_reason"], "changed_number");
    assert_eq!(report[0]["pass_rate"]["numerator"], 17);
    assert_eq!(report[0]["pass_rate"]["denominator"], 20);
    assert_eq!(report[0]["fallback_rate"]["numerator"], 8);
    assert_eq!(report[0]["fallback_rate"]["denominator"], 8);
    assert_eq!(report[0]["latency_samples"], 0);
}
#[test]
fn recording_privacy_uses_destination_repository_and_real_ignore_rules() {
    let dir = tempfile::tempdir().unwrap();
    let init = std::process::Command::new("git")
        .args(["init", "--quiet"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(init.status.success());
    assert!(recording_file(&dir.path().join("record.jsonl")).is_err());
    let destination = dir.path().join(".tmp/record.jsonl");
    assert!(recording_file(&destination).is_err());
    fs::write(dir.path().join(".gitignore"), ".tmp/\n").unwrap();
    assert!(recording_file(&destination).is_ok());
    assert!(recording_file(&destination).is_err());
}
#[test]
fn multiple_models_have_summary_rows_before_detail_sections() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let golden = load_golden(&repo.join("perf-corpus/polish/golden.jsonl")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let fixture = dir.path().join("fixture.jsonl");
    fs::write(&fixture, concat!(
        "{\"id\":\"already_clean-01\",\"output\":\"The draft is ready for review.\",\"provider\":\"test\",\"model\":\"first\"}\n",
        "{\"id\":\"already_clean-01\",\"output\":\"The draft is ready for review.\",\"provider\":\"test\",\"model\":\"second\"}\n"
    )).unwrap();
    let args = EvalArgs {
        app: None,
        golden: repo.join("perf-corpus/polish/golden.jsonl"),
        fixture: Some(fixture),
        provider: vec![],
        model: vec![],
        record: None,
        judge: None,
        skip_shadow: false,
        default_language: None,
        after_format: false,
        out: dir.path().join("out"),
        concurrency: 4,
    };
    let groups = fixture::load_groups(args.fixture.as_ref().unwrap(), &golden).unwrap();
    let cards = fixture_cards(&golden, &groups);
    write_cards(&args.out, &cards).unwrap();
    let md = fs::read_to_string(args.out.join("scorecard.md")).unwrap();
    assert!(md.find("| test | first |").unwrap() < md.find("\n## ").unwrap());
    assert!(md.find("| test | second |").unwrap() < md.find("\n## ").unwrap());
}
#[test]
fn malformed_data_is_rejected_without_echoing_content() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("bad.jsonl");
    fs::write(&file, "SECRET INPUT").unwrap();
    assert_eq!(
        read_jsonl::<Response>(&file).err().unwrap().to_string(),
        "Invalid evaluation JSON at line 1"
    );
    assert_eq!(percentile(&[1.0, 2.0, 3.0, 4.0], 0.5), Some(2.0));
}
