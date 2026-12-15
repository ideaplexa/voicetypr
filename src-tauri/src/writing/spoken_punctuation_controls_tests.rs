//! Spoken punctuation on the committed control sentences
//! (perf-corpus/real-speech/spoken-punctuation-controls.jsonl): sentences that
//! talk about a mark ("Das Komma fehlt.") must stay as written, and dictated
//! commands must still convert. Counts per language are pinned in
//! spoken-punctuation-baseline.json, so a change in either direction shows in
//! the pull request. Rerun with VOICETYPR_UPDATE_BASELINE=1 to accept it.
//! Output carries ids and counts only, never sentence text.
use super::spoken_punctuation::apply_spoken_punctuation;
use std::collections::BTreeMap;

#[derive(serde::Deserialize)]
struct Control {
    id: String,
    lang: String,
    kind: String,
    input: String,
    expect: String,
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq, Debug, Default)]
struct Counts {
    words_kept: usize,
    words: usize,
    commands_converted: usize,
    commands: usize,
}

fn repo_file(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("perf-corpus/real-speech")
        .join(name)
}

#[test]
fn spoken_punctuation_controls_match_the_pinned_baseline() {
    let controls: Vec<Control> =
        std::fs::read_to_string(repo_file("spoken-punctuation-controls.jsonl"))
            .unwrap()
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
    let mut counts: BTreeMap<String, Counts> = BTreeMap::new();
    let mut failing = Vec::new();
    for control in &controls {
        let output = apply_spoken_punctuation(&control.input, Some(&control.lang))
            .unwrap_or_else(|| control.input.clone());
        let pass = output == control.expect;
        let entry = counts.entry(control.lang.clone()).or_default();
        match control.kind.as_str() {
            "word" => {
                entry.words += 1;
                entry.words_kept += usize::from(pass);
            }
            "command" => {
                entry.commands += 1;
                entry.commands_converted += usize::from(pass);
            }
            other => panic!("unknown control kind {other}"),
        }
        if !pass {
            failing.push(control.id.clone());
        }
    }
    failing.sort();
    let report = serde_json::json!({ "per_language": counts, "failing": failing });
    let path = repo_file("spoken-punctuation-baseline.json");
    if std::env::var("VOICETYPR_UPDATE_BASELINE").as_deref() == Ok("1") {
        std::fs::write(&path, serde_json::to_string_pretty(&report).unwrap() + "\n").unwrap();
        return;
    }
    let baseline: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(
        baseline,
        report,
        "Spoken-punctuation controls changed. If intended, rerun with VOICETYPR_UPDATE_BASELINE=1 and commit the baseline:\n{}",
        serde_json::to_string_pretty(&report).unwrap()
    );
}
