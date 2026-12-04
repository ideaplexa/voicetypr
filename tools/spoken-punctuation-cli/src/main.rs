//! Applies the app's own spoken-punctuation stage to text, for the accuracy
//! harness: one JSON object {"text", "lang"} per stdin line in, one {"text"}
//! per stdout line out (unchanged when no command matched).

#[allow(dead_code)]
#[path = "../../../src-tauri/src/writing/spoken_punctuation.rs"]
mod spoken_punctuation;

use std::io::{self, BufRead, Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let stdout = io::stdout();
    let mut out = stdout.lock();
    for line in io::stdin().lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let input: serde_json::Value = serde_json::from_str(&line)?;
        let text = input["text"].as_str().unwrap_or_default();
        let lang = input["lang"].as_str();
        let converted = spoken_punctuation::apply_spoken_punctuation(text, lang)
            .unwrap_or_else(|| text.to_string());
        writeln!(out, "{}", serde_json::json!({ "text": converted }))?;
    }
    Ok(())
}
