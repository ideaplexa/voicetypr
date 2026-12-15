//! The cleanup guard (`output_guard::check`) on real engine output: the
//! committed FLEURS replay fixture (perf-corpus/real-speech/fleurs-replay.jsonl,
//! eight languages, six engines, no audio or keys needed).
//!
//! - `unchanged_rejected`: an engine output that already equals the
//!   reference, returned unchanged. The guard must let all of these through.
//! - `edit_rejected`: an engine output with a word error rate of 15% or less
//!   turned into the human reference: punctuation, case, number formatting and
//!   small word fixes, the edits a cleanup makes. Most should pass; a few
//!   fix a misheard word, which is not proof of a meaning-preserving edit.
//! - `number`, `negation_dropped`, `negation_added`: the reference with one
//!   digit changed or one negation word removed, in either direction.
//! - `language_full`, `language_half`: the same FLEURS sentence returned in
//!   another language, whole or from halfway through.
//!
//! Counts per language are pinned in guard-baseline.json, with the ids of
//! the exceptions: each mutation the guard let through, and each good output
//! it rejected with its reason. A newly missed case fails even when another
//! newly caught one keeps the count, so a guard change shows its effect in the
//! pull request. Rerun with VOICETYPR_UPDATE_BASELINE=1
//! to accept it. Output carries counts only, never sentence text.
use super::output_guard;
use std::collections::BTreeMap;

#[derive(serde::Deserialize)]
struct Sentence {
    id: String,
    lang: String,
    reference: String,
    outputs: BTreeMap<String, String>,
}

#[derive(serde::Serialize, Default)]
struct Rate {
    hit: usize,
    of: usize,
    /// Case ids (and engine) where the guard did the wrong thing.
    exceptions: Vec<String>,
}

#[derive(serde::Serialize, Default)]
struct Counts {
    unchanged_rejected: Rate,
    edit_rejected: Rate,
    number: Rate,
    numbers_removed: Rate,
    negation_dropped: Rate,
    negation_added: Rate,
    language_full: Rate,
    language_half: Rate,
}

fn repo_file(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("perf-corpus/real-speech")
        .join(name)
}

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn word_error_rate(reference: &str, hypothesis: &str) -> f64 {
    let (a, b) = (words(reference), words(hypothesis));
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut curr = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            curr[j] = (prev[j] + 1)
                .min(curr[j - 1] + 1)
                .min(prev[j - 1] + usize::from(a[i - 1] != b[j - 1]));
        }
        prev = curr;
    }
    prev[b.len()] as f64 / a.len().max(1) as f64
}

/// Changes the last digit of the first number: 1663 becomes 1664, 9 becomes 8.
fn change_number(text: &str) -> Option<String> {
    let start = text.find(|c: char| c.is_ascii_digit())?;
    let end = text[start..]
        .find(|c: char| !c.is_ascii_digit())
        .map_or(text.len(), |offset| start + offset);
    let last = text.as_bytes()[end - 1];
    let changed = if last == b'9' { b'8' } else { last + 1 };
    Some(format!(
        "{}{}{}",
        &text[..end - 1],
        changed as char,
        &text[end..]
    ))
}

/// Removes every number written with digits, and one space beside each:
/// "In 1663, 40 men" becomes "In, men".
fn remove_numbers(text: &str) -> Option<String> {
    static NUMBER: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"[0-9]+(?:[.,][0-9]+)* ?").unwrap());
    NUMBER
        .is_match(text)
        .then(|| NUMBER.replace_all(text, "").trim_end().to_string())
}

const NEGATIONS: &[(&str, &[&str])] = &[
    ("en", &["not", "never", "no"]),
    (
        "de",
        &[
            "nicht", "nie", "kein", "keine", "keinen", "keinem", "keiner",
        ],
    ),
    ("fr", &["pas", "jamais"]),
    ("es", &["no", "nunca"]),
    ("it", &["non", "mai"]),
    ("pt", &["não", "nunca"]),
    ("nl", &["niet", "nooit", "geen"]),
    ("pl", &["nie", "nigdy"]),
];

/// Removes the first whole negation word of the language and one space next
/// to it, leaving any punctuation in place: "nicht, gut" becomes ", gut"
/// never "gut".
fn drop_negation(text: &str, lang: &str) -> Option<String> {
    let list = NEGATIONS.iter().find(|(code, _)| *code == lang)?.1;
    let mut start = None;
    for (index, c) in text.char_indices().chain([(text.len(), ' ')]) {
        match (start, c.is_alphanumeric()) {
            (None, true) => start = Some(index),
            (Some(from), false) => {
                if list.contains(&text[from..index].to_lowercase().as_str()) {
                    let (from, to) = if text[index..].starts_with(' ') {
                        (from, index + 1)
                    } else if text[..from].ends_with(' ') {
                        (from - 1, index)
                    } else {
                        (from, index)
                    };
                    return Some(format!("{}{}", &text[..from], &text[to..]));
                }
                start = None;
            }
            _ => {}
        }
    }
    None
}

/// The first half of the sentence in its own language, the rest in another.
fn switch_halfway(own: &str, other: &str) -> String {
    let own: Vec<&str> = own.split_whitespace().collect();
    let other: Vec<&str> = other.split_whitespace().collect();
    let keep = own.len() / 2;
    let from = other.len() * keep / own.len().max(1);
    [&own[..keep], &other[from..]].concat().join(" ")
}

/// `expected`: the reason a mutation must be rejected with; passing it, or
/// rejecting it for another reason, is the exception. Without one the output
/// is good, and rejecting it is the exception. Reasons are kept with the id.
fn record(rate: &mut Rate, case: &str, expected: Option<&str>, input: &str, output: &str) {
    rate.of += 1;
    let verdict = output_guard::check(input, output, output_guard::Author::BuiltIn);
    rate.hit += usize::from(verdict.is_err());
    match (verdict, expected) {
        (Ok(()), Some(_)) => rate.exceptions.push(case.to_string()),
        (Err(reason), expected) if expected != Some(reason.code()) => {
            rate.exceptions.push(format!("{case}:{}", reason.code()))
        }
        _ => {}
    }
}

#[test]
fn cleanup_guard_on_real_speech_matches_the_pinned_baseline() {
    let sentences: Vec<Sentence> = std::fs::read_to_string(repo_file("fleurs-replay.jsonl"))
        .unwrap()
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let by_id: BTreeMap<&str, &Sentence> = sentences.iter().map(|s| (s.id.as_str(), s)).collect();
    let mut counts: BTreeMap<String, Counts> = BTreeMap::new();
    for s in &sentences {
        let c = counts.entry(s.lang.clone()).or_default();
        for (engine, output) in &s.outputs {
            let case = format!("{}/{engine}", s.id);
            if output == &s.reference {
                record(&mut c.unchanged_rejected, &case, None, output, &s.reference);
            } else if word_error_rate(&s.reference, output) <= 0.15 {
                record(&mut c.edit_rejected, &case, None, output, &s.reference);
            }
        }
        if let Some(changed) = change_number(&s.reference) {
            record(
                &mut c.number,
                &s.id,
                Some("changed_number"),
                &s.reference,
                &changed,
            );
        }
        if let Some(removed) = remove_numbers(&s.reference) {
            record(
                &mut c.numbers_removed,
                &s.id,
                Some("changed_number"),
                &s.reference,
                &removed,
            );
        }
        if let Some(dropped) = drop_negation(&s.reference, &s.lang) {
            record(
                &mut c.negation_dropped,
                &s.id,
                Some("changed_negation"),
                &s.reference,
                &dropped,
            );
            record(
                &mut c.negation_added,
                &s.id,
                Some("changed_negation"),
                &dropped,
                &s.reference,
            );
        }
        let sentence = s.id.split_once('/').unwrap().1;
        let other_lang = if s.lang == "en" { "de" } else { "en" };
        let other = by_id[format!("{other_lang}/{sentence}").as_str()];
        record(
            &mut c.language_full,
            &s.id,
            Some("changed_language"),
            &s.reference,
            &other.reference,
        );
        record(
            &mut c.language_half,
            &s.id,
            Some("changed_language"),
            &s.reference,
            &switch_halfway(&s.reference, &other.reference),
        );
    }
    let report = serde_json::to_value(&counts).unwrap();
    let path = repo_file("guard-baseline.json");
    if std::env::var("VOICETYPR_UPDATE_BASELINE").as_deref() == Ok("1") {
        std::fs::write(&path, serde_json::to_string_pretty(&report).unwrap() + "\n").unwrap();
        return;
    }
    let baseline: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(
        baseline,
        report,
        "Cleanup guard results on real speech changed. If intended, rerun with VOICETYPR_UPDATE_BASELINE=1 and commit the baseline:\n{}",
        serde_json::to_string_pretty(&report).unwrap()
    );
}

#[test]
fn mutations_change_exactly_what_they_claim() {
    assert_eq!(
        change_number("Built in 1663, it").as_deref(),
        Some("Built in 1664, it")
    );
    assert_eq!(
        change_number("Room 9 and 4").as_deref(),
        Some("Room 8 and 4")
    );
    assert_eq!(change_number("no digits"), None);
    assert_eq!(
        remove_numbers("In 1663, 40 men left 3.5 km").as_deref(),
        Some("In , men left km")
    );
    assert_eq!(remove_numbers("no digits"), None);
    assert_eq!(
        drop_negation("Das ist nicht gut.", "de").as_deref(),
        Some("Das ist gut.")
    );
    assert_eq!(
        drop_negation("Sie kam nicht.", "de").as_deref(),
        Some("Sie kam.")
    );
    assert_eq!(
        drop_negation("Nein, nicht, nie.", "de").as_deref(),
        Some("Nein,, nie.")
    );
    assert_eq!(drop_negation("Nothing else.", "en"), None);
    assert_eq!(drop_negation("Ninguno nos ve.", "es"), None);
    assert_eq!(switch_halfway("a b c d", "w x y z"), "a b y z");
}
