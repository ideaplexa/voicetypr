//! The edge-case bank as a regression test (perf-corpus/edge-cases, format in
//! its README). Every case whose stage runs without an engine or a provider
//! (spoken punctuation, the Polish output guard, the no-speech check) goes
//! through the app's own code and must deliver its expected text. Which cases
//! fail today is pinned in baseline.json, so a fix and a regression both show
//! in the pull request; speech and Polish cases are counted and run by the
//! scoreboard and `polish-eval` instead.
//!
//! With VOICETYPR_EDGE_BANK set, the private bank in that folder runs too,
//! against its own baseline.json there. Output is ids and counts, never text.
//! Rerun with VOICETYPR_UPDATE_BASELINE=1 to accept a change.
use super::spoken_punctuation::apply_spoken_punctuation;
use crate::ai::output_guard;
use crate::commands::audio::is_non_speech_transcript;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn public_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("perf-corpus/edge-cases")
}

fn load(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(index, line)| {
            serde_json::from_str(line)
                .unwrap_or_else(|_| panic!("line {} of a bank file is not JSON", index + 1))
        })
        .collect()
}

fn text<'a>(case: &'a Value, field: &str) -> &'a str {
    case[field]
        .as_str()
        .unwrap_or_else(|| panic!("case {} has no {field}", case["id"].as_str().unwrap_or("?")))
}

/// What the app delivers for this case, or None when its stage needs an
/// engine or a provider.
fn delivered(case: &Value) -> Option<String> {
    let input = || text(case, "input");
    match text(case, "stage") {
        "spoken_punctuation" => Some(
            apply_spoken_punctuation(input(), Some(text(case, "language")))
                .unwrap_or_else(|| input().to_string()),
        ),
        "polish_guard" => Some(
            match output_guard::check(
                input(),
                text(case, "candidate"),
                output_guard::Author::BuiltIn,
            ) {
                Ok(()) => text(case, "candidate").to_string(),
                Err(_) => input().to_string(),
            },
        ),
        "no_speech" => Some(if is_non_speech_transcript(input()) {
            String::new()
        } else {
            input().to_string()
        }),
        _ => None,
    }
}

#[derive(serde::Serialize, Default)]
struct Run {
    run: usize,
    passed: usize,
}

fn report(cases: &[Value]) -> Value {
    let mut per_stage: BTreeMap<String, Run> = BTreeMap::new();
    let mut not_run: BTreeMap<String, usize> = BTreeMap::new();
    let mut failing = Vec::new();
    for case in cases {
        let stage = text(case, "stage").to_string();
        let Some(output) = delivered(case) else {
            *not_run.entry(stage).or_default() += 1;
            continue;
        };
        let entry = per_stage.entry(stage).or_default();
        entry.run += 1;
        if output == text(case, "expected") {
            entry.passed += 1;
        } else {
            failing.push(text(case, "id").to_string());
        }
    }
    failing.sort();
    serde_json::json!({ "per_stage": per_stage, "not_run": not_run, "failing": failing })
}

fn matches_baseline(report: &Value, path: &Path) -> Result<(), String> {
    let pretty = serde_json::to_string_pretty(report).unwrap();
    // CI never writes a baseline: a missing or regenerated pin would pass.
    let in_ci = std::env::var_os("CI").is_some();
    let update = std::env::var("VOICETYPR_UPDATE_BASELINE").as_deref() == Ok("1");
    if !in_ci && (update || !path.exists()) {
        std::fs::write(path, pretty + "\n").unwrap();
        return Ok(());
    }
    if !path.exists() {
        return Err(format!(
            "baseline.json is missing; run this test locally and commit it. Results now:\n{pretty}"
        ));
    }
    let baseline: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    if &baseline == report {
        Ok(())
    } else {
        Err(pretty)
    }
}

#[test]
fn edge_case_bank_matches_the_pinned_baseline() {
    let dir = public_dir();
    let cases: Vec<Value> = ["imported.jsonl", "fixes.jsonl"]
        .iter()
        .flat_map(|name| load(&dir.join(name)))
        .collect();
    assert!(!cases.is_empty(), "the public bank is empty");
    if let Err(now) = matches_baseline(&report(&cases), &dir.join("baseline.json")) {
        panic!("Edge-case bank results changed. If intended, rerun with VOICETYPR_UPDATE_BASELINE=1 and commit the baseline:\n{now}");
    }
    let Ok(bank) = std::env::var("VOICETYPR_EDGE_BANK") else {
        return;
    };
    let bank = PathBuf::from(bank);
    assert!(
        bank.join("cases.jsonl").is_file(),
        "VOICETYPR_EDGE_BANK names a folder without cases.jsonl"
    );
    let private = load(&bank.join("cases.jsonl"));
    let result = report(&private);
    eprintln!(
        "private bank: {} cases, {} failing",
        private.len(),
        result["failing"].as_array().map_or(0, Vec::len)
    );
    if let Err(now) = matches_baseline(&result, &bank.join("baseline.json")) {
        panic!("Private bank results changed. If intended, rerun with VOICETYPR_UPDATE_BASELINE=1:\n{now}");
    }
}

#[test]
fn every_stage_the_test_runs_delivers_text() {
    let case = |stage: &str, input: &str| serde_json::json!({ "id": "t", "stage": stage, "language": "de", "input": input, "candidate": "x" });
    assert_eq!(
        delivered(&case("no_speech", "[BLANK_AUDIO]")).as_deref(),
        Some("")
    );
    assert_eq!(delivered(&case("no_speech", "Ja.")).as_deref(), Some("Ja."));
    assert_eq!(
        delivered(&case("spoken_punctuation", "Kommst du Fragezeichen")).as_deref(),
        Some("Kommst du?")
    );
    assert_eq!(delivered(&case("stt", "x")), None);
    assert_eq!(delivered(&case("polish", "x")), None);
}
