//! Applies the app's own Polish output guard to text pairs, for offline
//! dataset tools: one JSON object {"input", "output"} per stdin line in, with
//! the user's known terms in an optional "terms" and `"author": "hosted"` for a
//! hosted provider's output (default: the built-in model, which also keeps
//! long unpunctuated input as spoken), one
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
        let author = match pair["author"].as_str() {
            Some("hosted") => output_guard::Author::Hosted,
            _ => output_guard::Author::BuiltIn,
        };
        let verdict = match if author == output_guard::Author::BuiltIn
            && output_guard::long_unpunctuated(input)
        {
            Err(output_guard::OutputGuardReason::LongUnpunctuated)
        } else {
            output_guard::check_with_terms(input, output, false, terms, author)
        } {
            Ok(()) => serde_json::json!({ "ok": true }),
            Err(reason) => serde_json::json!({ "ok": false, "reason": reason.code() }),
        };
        writeln!(out, "{verdict}")?;
    }
    Ok(())
}
