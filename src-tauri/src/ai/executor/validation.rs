//! Pure validation and sanitization of model output.

use crate::ai::error::AiProviderError;
use crate::ai::{contract, output_guard};

#[cfg(test)]
pub(super) fn validate_ai_output(output: &str, input: &str) -> Result<String, AiProviderError> {
    validate_ai_output_with_intent(output, input, false, "", None)
}

pub(super) fn validate_ai_output_with_intent(
    output: &str,
    input: &str,
    translation: bool,
    known_terms: &str,
    indic: Option<&transcript_text::scripts::IndicPolishIntent>,
) -> Result<String, AiProviderError> {
    let output = strip_wrapping_quotes(strip_markdown_fence(output).trim(), input);
    let output = strip_known_preamble(output, input);
    let output = output_guard::strip_inline_wrapper(output, input);
    let cleaned = strip_wrapping_quotes(output, input).trim().to_string();

    if cleaned.is_empty() {
        return Err(AiProviderError::BadResponse);
    }
    if let Some(intent) = indic {
        if intent.target.is_some() || intent.keep_latin {
            output_guard::check_transliterated(input, &cleaned, intent, known_terms)
        } else {
            output_guard::check_indic(input, &cleaned, known_terms, output_guard::Author::Hosted)
        }
    } else {
        output_guard::check_with_terms(
            input,
            &cleaned,
            translation,
            known_terms,
            output_guard::Author::Hosted,
        )
    }
    .map_err(AiProviderError::OutputGuard)?;

    if output_guard::starts_with_refusal_or_commentary(&cleaned, input)
        || has_anomalous_cleanup_length(&cleaned, input)
    {
        Err(AiProviderError::BadResponse)
    } else {
        Ok(cleaned)
    }
}

fn strip_markdown_fence(output: &str) -> &str {
    let trimmed = output.trim();
    if !trimmed.starts_with("```") {
        return trimmed;
    }

    let Some(first_newline) = trimmed.find('\n') else {
        return trimmed;
    };
    let body_and_close = &trimmed[first_newline + 1..];
    let Some(close_start) = body_and_close.rfind("```") else {
        return trimmed;
    };
    if body_and_close[close_start + 3..].trim().is_empty() {
        body_and_close[..close_start].trim()
    } else {
        trimmed
    }
}

fn strip_wrapping_quotes<'a>(output: &'a str, input: &str) -> &'a str {
    let trimmed = output.trim();
    let input_trimmed = input.trim();
    if is_wrapped_in_quotes(input_trimmed).is_some() {
        return trimmed;
    }

    match is_wrapped_in_quotes(trimmed) {
        Some((open_len, close_len)) => trimmed[open_len..trimmed.len() - close_len].trim(),
        None => trimmed,
    }
}

fn is_wrapped_in_quotes(text: &str) -> Option<(usize, usize)> {
    let pairs = [
        ('"', '"'),
        ('\'', '\''),
        ('\u{201c}', '\u{201d}'),
        ('\u{2018}', '\u{2019}'),
    ];
    pairs.iter().find_map(|(open, close)| {
        if text.starts_with(*open) && text.ends_with(*close) && text.len() > open.len_utf8() {
            Some((open.len_utf8(), close.len_utf8()))
        } else {
            None
        }
    })
}

/// Normalize a candidate first line for preamble handling: trim whitespace,
/// strip wrapping quotes, drop trailing colons. Case-insensitive comparison
/// is applied by the caller. Shared by the ownership guard and the known-list
/// lookup so both agree on what "the same line" means.
fn normalize_preamble_line(line: &str) -> &str {
    line.trim()
        .trim_matches(|ch: char| ch == '"' || ch == '\'' || ch.is_whitespace())
        .trim_end_matches(':')
        .trim()
}

fn strip_known_preamble<'a>(output: &'a str, input: &str) -> &'a str {
    // Single-line output has no preamble; the common case returns before any
    // guard work.
    let Some((first_line, rest)) = output.split_once('\n') else {
        return output;
    };
    // The first line is only a strip candidate if the input does not itself
    // begin with that line. When it does, the line is user content even if
    // the rest was polished ("Sure\nI will send it." -> "Sure:\nI'll send
    // it."): stripping it would delete the user's words. Both sides go
    // through the same borrowed normalizer as the known-list lookup below
    // (whitespace, wrapping quotes, trailing colons, then ASCII
    // case-insensitive compare), so a punctuation-fiddled echo still counts
    // as user content.
    let candidate = normalize_preamble_line(first_line);
    let input_first_line = normalize_preamble_line(input.split('\n').next().unwrap_or(input));
    if !candidate.is_empty() && candidate.eq_ignore_ascii_case(input_first_line) {
        return output;
    }
    // NOTE: no bare "sure" entry. A standalone greeting/acknowledgement is
    // plausibly the user's own dictated content ("Sure!\nI will send it
    // tomorrow.", or reflowed to "Sure\nI'll send it tomorrow."), so
    // stripping it deletes user words. Only an explicit "Here is the …"
    // wrapper phrase counts as a removable preamble.
    let known = [
        "here is the fixed text",
        "here's the fixed text",
        "here is the cleaned text",
        "here's the cleaned text",
        "here is the corrected text",
        "here's the corrected text",
        "here is the polished text",
        "here's the polished text",
        "sure, here is the fixed text",
        "sure, here's the fixed text",
        "sure, here is the cleaned text",
        "sure, here's the cleaned text",
        "sure, here is the corrected text",
        "sure, here's the corrected text",
        "sure, here is the polished text",
        "sure, here's the polished text",
    ];
    if known
        .iter()
        .any(|entry| entry.eq_ignore_ascii_case(candidate))
    {
        rest.trim()
    } else {
        output
    }
}

fn has_anomalous_cleanup_length(output: &str, input: &str) -> bool {
    let input_len = input.trim().len();
    let output_len = output.trim().len();
    if input_len < 80 {
        output_len > 4096
    } else if input_len >= 256 {
        output_len >= input_len.saturating_mul(4).saturating_sub(32)
    } else {
        output_len > input_len.saturating_mul(12).max(4096)
    }
}

/// Sanitize a model's cleanup response before it is returned for auto-typing.
///
/// Drops control characters except `\n` and `\t` (carriage returns collapse to
/// `\n`) and the bidirectional-formatting controls (Unicode `Cf`) used in
/// Trojan-Source-style injection, then enforces a length ceiling relative to
/// the input so a runaway model cannot dump unbounded text at the cursor.
pub(super) fn sanitize_ai_output(output: &str, input_byte_len: usize) -> (String, bool) {
    // 4x covers normal cleanup/translation; the floor keeps short inputs (whose
    // cleaned form can be several times larger) from being clipped.
    let cap = input_byte_len
        .saturating_mul(4)
        .max(usize::try_from(contract::AI_OUTPUT_MIN_TOKEN_CAP).unwrap_or(4096) * 4);

    let mut sanitized = String::with_capacity(output.len().min(cap));
    let mut chars = output.chars().peekable();
    let mut truncated = false;
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if sanitized.len() + '\n'.len_utf8() > cap {
                truncated = true;
                break;
            }
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            sanitized.push('\n');
        } else if ch == '\n' || ch == '\t' {
            if sanitized.len() + ch.len_utf8() > cap {
                truncated = true;
                break;
            }
            sanitized.push(ch);
        } else if ch.is_control() || is_bidi_override(ch) {
            // Drop Cc control and Cf bidi-format characters.
        } else {
            if sanitized.len() + ch.len_utf8() > cap {
                truncated = true;
                break;
            }
            sanitized.push(ch);
        }
    }
    if truncated {
        log::warn!(
            "AI cleanup output exceeded the {cap}-byte length ceiling; truncated before insertion"
        );
    }
    (sanitized, truncated)
}

/// Bidirectional-formatting controls (Unicode category `Cf`) with no legitimate
/// place in auto-typed prose: the Trojan-Source override set. Zero-width
/// joiners/non-joiners are intentionally excluded — they are load-bearing in
/// some scripts and emoji sequences, so stripping them would corrupt text.
fn is_bidi_override(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'                          // ARABIC LETTER MARK
            | '\u{200E}' | '\u{200F}'       // LTR / RTL MARK
            | '\u{202A}'..='\u{202E}'       // LRE / RLE / PDF / LRO / RLO
            | '\u{2066}'..='\u{2069}'       // LRI / RLI / FSI / PDI
    )
}
