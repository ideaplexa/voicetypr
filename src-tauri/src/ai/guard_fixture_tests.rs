//! VOIC-34's hand-judged guard fixture (perf-corpus/polish/guard-fixture):
//! every (input, output) pair of the fine-tuned 350M's rounds 2 and 3, 524
//! per round, and round 3 on 88 real long takes (44 VoxPopuli recordings
//! through Parakeet V3 and Nemotron), each judged `same_meaning`,
//! `changed_meaning` or `borderline` (which counts either way). Each row goes
//! through what the app does with the built-in model's output: long
//! unpunctuated input is kept as spoken, anything else is pasted only if
//! `output_guard::check` passes it as `Author::BuiltIn`.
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
    if output_guard::long_unpunctuated(&row.input) {
        return Err(output_guard::OutputGuardReason::LongUnpunctuated.code());
    }
    output_guard::check(&row.input, &row.output, output_guard::Author::BuiltIn)
        .map_err(|reason| reason.code())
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
    for (round, count) in [("r2", 524), ("r3", 524), ("vox", 88)] {
        let rows = rows(round);
        assert_eq!(rows.len(), count, "{round}");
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
        (
            "r2",
            vec!["long-05", "long-15", "long-18", "longreal-it-00"],
        ),
        (
            "r3",
            vec![
                "long-10",
                "long-11",
                "long-22",
                "long-27",
                "mldev-227-en-identity",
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
        (
            "vox",
            vec![
                "vox-de-long-02-nem",
                "vox-en-long-01-nem",
                "vox-en-long-02-nem",
                "vox-en-long-04-nem",
                "vox-en-long-05-nem",
                "vox-en-long-06-nem",
                "vox-en-long-07-nem",
                "vox-en-mid-01-nem",
                "vox-en-mid-01-pv3",
                "vox-en-mid-02-nem",
                "vox-en-mid-04-nem",
                "vox-es-long-01-nem",
                "vox-es-long-01-pv3",
                "vox-es-long-02-pv3",
                "vox-es-long-03-pv3",
                "vox-es-long-04-nem",
                "vox-es-mid-01-nem",
                "vox-fr-long-04-pv3",
                "vox-fr-mid-01-nem",
                "vox-fr-mid-02-nem",
                "vox-nl-long-01-nem",
                "vox-nl-long-02-nem",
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
