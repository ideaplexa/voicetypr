//! VOIC-34's hand-judged guard fixture (perf-corpus/polish/guard-fixture):
//! every (input, output) pair of the fine-tuned 350M's rounds 2 and 3, 524
//! per round, each judged `same_meaning`, `changed_meaning` or `borderline`
//! (which counts either way). Each row goes through what the app does with
//! it: long unpunctuated input is kept as spoken, anything else is pasted only
//! if `output_guard::check` passes it.
//!
//! No changed-meaning output may reach the user. The correct outputs the app
//! throws away are pinned by id, so a guard change that throws away more, or
//! fewer, shows in the pull request. Output carries ids and counts only.
use super::output_guard;
use std::collections::BTreeMap;

#[derive(serde::Deserialize)]
struct Row {
    id: String,
    input: String,
    output: String,
    verdict: String,
}

/// What reaches the user: Err with the reason when the speaker's words are
/// kept instead of the output.
fn pasted(row: &Row) -> Result<(), &'static str> {
    if output_guard::long_unpunctuated(&row.input, false) {
        return Err(output_guard::OutputGuardReason::LongUnpunctuated.code());
    }
    output_guard::check(&row.input, &row.output).map_err(|reason| reason.code())
}

fn rows(round: &str) -> Vec<Row> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join(format!("perf-corpus/polish/guard-fixture/{round}.jsonl"));
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn no_changed_meaning_output_reaches_the_user() {
    for round in ["r2", "r3"] {
        let rows = rows(round);
        assert_eq!(rows.len(), 524, "{round}");
        let reached: Vec<&str> = rows
            .iter()
            .filter(|row| row.verdict == "changed_meaning" && pasted(row).is_ok())
            .map(|row| row.id.as_str())
            .collect();
        assert!(
            reached.is_empty(),
            "{round}: meaning changes pasted: {reached:?}"
        );
    }
}

#[test]
fn correct_outputs_thrown_away_are_the_pinned_ones() {
    let pinned = [
        ("r2", vec!["long-05", "long-15", "long-18"]),
        (
            "r3",
            vec![
                "long-10",
                "long-11",
                "long-22",
                "long-27",
                "pin-we-are-missing",
                "self_corrections-06",
                "w150-00",
                "w150-01",
                "w150-02",
                "w150-03",
                "w150-04",
                "w150-05",
                "w150-06",
                "w150-07",
                "w150-08",
                "w150-09",
            ],
        ),
    ];
    for (round, pinned) in pinned {
        let rows = rows(round);
        let same: Vec<&Row> = rows
            .iter()
            .filter(|row| row.verdict == "same_meaning")
            .collect();
        let mut reasons = BTreeMap::<&str, usize>::new();
        let mut thrown: Vec<&str> = Vec::new();
        for row in &same {
            if let Err(reason) = pasted(row) {
                *reasons.entry(reason).or_default() += 1;
                thrown.push(&row.id);
            }
        }
        thrown.sort_unstable();
        println!(
            "{round}: {} of {} correct outputs kept as spoken {reasons:?}",
            thrown.len(),
            same.len()
        );
        assert_eq!(
            thrown, pinned,
            "{round}: correct outputs thrown away changed"
        );
    }
}
