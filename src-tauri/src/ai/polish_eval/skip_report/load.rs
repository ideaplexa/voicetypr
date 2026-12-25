//! Reads golden cases and unlabelled replay rows. Errors name a line number,
//! never its content.
use super::{ReplayRow, Rows, SkippedRows};
use crate::ai::{
    polish_eval::{check_golden, EvalResult},
    polish_score::GoldenCase,
};
use std::{
    fs,
    io::{BufRead, BufReader},
    path::Path,
};

/// Every key that carries a replay row's text.
const TEXT_KEYS: [&str; 4] = ["text", "input", "transcript", "recognized_text"];

/// Golden cases stay strict. A line with no golden-only field may instead be a
/// replay row; a broken golden case is never silently read as unlabelled.
pub(super) fn load(path: &Path) -> EvalResult<Rows> {
    let file = fs::File::open(path).map_err(|_| "Cannot open evaluation data")?;
    let (mut golden, mut replay) = (Vec::new(), Vec::new());
    let mut skipped = SkippedRows::default();
    for (index, line) in BufReader::new(file).lines().enumerate() {
        let line = line.map_err(|_| "Cannot read evaluation data")?;
        let invalid = || format!("Invalid evaluation JSON at line {}", index + 1);
        if let Ok(case) = serde_json::from_str::<GoldenCase>(&line) {
            golden.push(case);
            continue;
        }
        let value: serde_json::Value = serde_json::from_str(&line).map_err(|_| invalid())?;
        let golden_only = ["expect", "tags", "safe_to_skip"];
        if !value.is_object() || golden_only.iter().any(|key| value.get(key).is_some()) {
            return Err(invalid().into());
        }
        let has_text = TEXT_KEYS.iter().any(|key| value.get(key).is_some());
        // Only a `null` error may sit beside text: that is a successful row.
        match (has_text, value.get("error")) {
            (_, None) | (true, Some(serde_json::Value::Null)) => {}
            (false, Some(serde_json::Value::String(error))) if !error.is_empty() => {
                skipped.skipped_error_rows += 1;
                continue;
            }
            _ => return Err(invalid().into()),
        }
        // `input` is the golden field, so an empty one stays an error.
        let golden_field = value.get("input").is_some();
        let row: ReplayRow = serde_json::from_value(value).map_err(|_| invalid())?;
        if row.input.is_empty() {
            if golden_field {
                return Err(invalid().into());
            }
            skipped.skipped_empty_rows += 1;
            continue;
        }
        replay.push(row);
    }
    check_golden(&golden)?;
    if golden.is_empty() && replay.is_empty() {
        return Err("Evaluation set is empty".into());
    }
    Ok(Rows {
        golden,
        replay,
        skipped,
    })
}
