use std::collections::HashSet;

use super::super::WritingSettings;
use super::terms::{ranked_vocabulary, strip_control_chars};

/// Maximum number of `keyterm` query-param values Deepgram Nova-3 accepts in a
/// single request (see developers.deepgram.com/docs/keyterm).
const DEEPGRAM_KEYTERM_MAX: usize = 100;
/// Deepgram rejects requests whose keyterms total more than 500 tokens.
/// Keep a 50-token safety margin below the hard 500-token ceiling so
/// conservative subword estimation never trips a 400 Bad Request.
const DEEPGRAM_KEYTERM_TOKEN_BUDGET: usize = 450;

/// Conservatively estimate Deepgram keyterm subword tokens:
/// - Non-ASCII characters (CJK, accented/non-Latin scripts) count as 2 tokens each.
/// - ASCII alphanumeric runs count `max(ceil(len / 4), camel/digit transitions)`.
/// - Each ASCII non-whitespace punctuation character counts as 1 token.
///
/// Always returns at least 1 so non-empty terms always consume budget.
pub(super) fn keyterm_token_count(term: &str) -> usize {
    let mut total = 0usize;
    let mut ascii_run_len = 0usize;
    let mut ascii_segments = 0usize;
    let mut prev_ascii: Option<char> = None;

    let flush_ascii =
        |len: &mut usize, segments: &mut usize, prev: &mut Option<char>, out: &mut usize| {
            if *len > 0 {
                *out += (*len).div_ceil(4).max(*segments);
                *len = 0;
                *segments = 0;
                *prev = None;
            }
        };

    for ch in term.chars() {
        if ch.is_ascii_alphanumeric() {
            if ascii_run_len == 0 {
                ascii_segments = 1;
            } else if let Some(prev) = prev_ascii {
                let boundary = (prev.is_ascii_lowercase() && ch.is_ascii_uppercase())
                    || (prev.is_ascii_alphabetic() != ch.is_ascii_alphabetic());
                if boundary {
                    ascii_segments += 1;
                }
            }
            ascii_run_len += 1;
            prev_ascii = Some(ch);
        } else {
            flush_ascii(
                &mut ascii_run_len,
                &mut ascii_segments,
                &mut prev_ascii,
                &mut total,
            );
            if !ch.is_whitespace() {
                total += if ch.is_ascii() { 1 } else { 2 };
            }
        }
    }
    flush_ascii(
        &mut ascii_run_len,
        &mut ascii_segments,
        &mut prev_ascii,
        &mut total,
    );
    total.max(1)
}

/// Compile the personal dictionary into the flat list of `keyterm` values
/// Deepgram Nova-3 expects as repeatable query params. Only enabled,
/// language-matching entries contribute: each phrase is emitted, plus its
/// spoken form as a separate keyterm (the recognizer reconciles both against
/// the audio). Terms are control-stripped, deduped case-insensitively, and
/// capped at [`DEEPGRAM_KEYTERM_MAX`] values, [`DEEPGRAM_KEYTERM_TOKEN_BUDGET`]
/// estimated tokens, and the conservative URL-byte budget. Returns an empty vec
/// when the dictionary holds no matching entries.
pub fn compile_deepgram_keyterms(
    settings: &WritingSettings,
    transcript_language: Option<&str>,
) -> Vec<String> {
    let ranked = ranked_vocabulary(settings, transcript_language);
    let (personal, packs) = ranked.terms.split_at(ranked.personal_count);
    let mut seen = HashSet::new();
    // Leave room for the endpoint and standard parameters in an 8 KiB request line.
    let mut remaining_bytes = 7_500usize;
    let mut remaining_tokens = DEEPGRAM_KEYTERM_TOKEN_BUDGET;
    let mut out = Vec::new();
    let encoded_len = |term: &str| -> usize {
        "&keyterm=".len()
            + term
                .bytes()
                .map(|b| {
                    if b.is_ascii_alphanumeric() || b"*-._ ".contains(&b) {
                        1
                    } else {
                        3
                    }
                })
                .sum::<usize>()
    };
    let try_push = |raw: &str,
                    seen: &mut HashSet<String>,
                    out: &mut Vec<String>,
                    bytes: &mut usize,
                    tokens: &mut usize|
     -> bool {
        if out.len() >= DEEPGRAM_KEYTERM_MAX {
            return false;
        }
        let term = strip_control_chars(raw).trim().to_owned();
        if term.is_empty() {
            return false;
        }
        let lower = term.to_lowercase();
        if seen.contains(&lower) {
            return false;
        }
        let byte_cost = encoded_len(&term);
        let token_cost = keyterm_token_count(&term);
        if byte_cost > *bytes || token_cost > *tokens {
            return false;
        }
        *bytes -= byte_cost;
        *tokens -= token_cost;
        seen.insert(lower);
        out.push(term);
        true
    };
    // Emit each ranked personal term together with its spoken forms as a whole
    // entry so spoken forms stay adjacent and never orphan without their canonical.
    for canonical in personal {
        if out.len() >= DEEPGRAM_KEYTERM_MAX || remaining_tokens == 0 {
            break;
        }
        let clean_canonical = strip_control_chars(canonical).trim().to_owned();
        if clean_canonical.is_empty() {
            continue;
        }
        let canonical_lower = clean_canonical.to_lowercase();
        if seen.contains(&canonical_lower) {
            continue;
        }
        let mut entry = vec![(clean_canonical, canonical_lower)];
        for form in ranked.forms(canonical) {
            let clean_form = strip_control_chars(form).trim().to_owned();
            if clean_form.is_empty() {
                continue;
            }
            let lower = clean_form.to_lowercase();
            if !seen.contains(&lower) && !entry.iter().any(|(_, l)| l == &lower) {
                entry.push((clean_form, lower));
            }
        }
        let total_bytes: usize = entry.iter().map(|(t, _)| encoded_len(t)).sum();
        let total_tokens: usize = entry.iter().map(|(t, _)| keyterm_token_count(t)).sum();
        if out.len() + entry.len() <= DEEPGRAM_KEYTERM_MAX
            && total_bytes <= remaining_bytes
            && total_tokens <= remaining_tokens
        {
            remaining_bytes -= total_bytes;
            remaining_tokens -= total_tokens;
            for (term, lower) in entry {
                seen.insert(lower);
                out.push(term);
            }
        }
    }
    for pack in packs {
        if out.len() >= DEEPGRAM_KEYTERM_MAX || remaining_tokens == 0 {
            break;
        }
        let _ = try_push(
            pack,
            &mut seen,
            &mut out,
            &mut remaining_bytes,
            &mut remaining_tokens,
        );
    }
    out
}
