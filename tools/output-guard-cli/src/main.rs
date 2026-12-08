//! Applies the app's own Polish output guard to text pairs, for offline
//! dataset tools: one JSON object {"input", "output"} per stdin line in, with
//! the user's known terms in an optional "terms" and `"hosted": true` for a
//! hosted provider (no long-unpunctuated rule, as in the app), one
//! {"ok": true} or {"ok": false, "reason": "<code>"} per stdout line out.

#[allow(dead_code)]
#[path = "../../../src-tauri/src/ai/output_guard.rs"]
mod output_guard;

use std::io::{self, BufRead, Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let stdout = io::stdout();
    let mut out = stdout.lock();
    for line in io::stdin().lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let pair: serde_json::Value = serde_json::from_str(&line)?;
        let input = pair["input"].as_str().unwrap_or_default();
        let output = pair["output"].as_str().unwrap_or_default();
        let terms = pair["terms"].as_str().unwrap_or_default();
        let local = !pair["hosted"].as_bool().unwrap_or_default();
        let verdict = match if local && output_guard::long_unpunctuated(input, false) {
            Err(output_guard::OutputGuardReason::LongUnpunctuated)
        } else {
            output_guard::check_with_terms(input, output, false, terms)
        } {
            Ok(()) => serde_json::json!({ "ok": true }),
            Err(reason) => serde_json::json!({ "ok": false, "reason": reason.code() }),
        };
        writeln!(out, "{verdict}")?;
    }
    Ok(())
}
