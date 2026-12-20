use std::collections::HashSet;

use super::super::WritingSettings;
use super::terms::{ranked_vocabulary, strip_control_chars};

/// Maximum number of `keyterm` query-param values Deepgram Nova-3 accepts in a
/// single request (see developers.deepgram.com/docs/keyterm).
const DEEPGRAM_KEYTERM_MAX: usize = 100;

/// Compile the personal dictionary into the flat list of `keyterm` values
/// Deepgram Nova-3 expects as repeatable query params. Only enabled,
/// language-matching entries contribute: each phrase is emitted, plus its
/// spoken form as a separate keyterm (the recognizer reconciles both against
/// the audio). Terms are control-stripped, deduped case-insensitively, and
/// capped at [`DEEPGRAM_KEYTERM_MAX`]. Returns an empty vec when the dictionary
/// holds no matching entries.
pub fn compile_deepgram_keyterms(
    settings: &WritingSettings,
    transcript_language: Option<&str>,
) -> Vec<String> {
    let ranked = ranked_vocabulary(settings, transcript_language);
    let (personal, packs) = ranked.terms.split_at(ranked.personal_count);
    let mut seen = HashSet::new();
    // Leave room for the endpoint and standard parameters in an 8 KiB request line.
    let mut remaining = 7_500usize;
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
    let try_push =
        |raw: &str, seen: &mut HashSet<String>, out: &mut Vec<String>, rem: &mut usize| -> bool {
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
            let cost = encoded_len(&term);
            if let Some(left) = rem.checked_sub(cost) {
                *rem = left;
                seen.insert(lower);
                out.push(term);
                true
            } else {
                false
            }
        };
    // Emit each ranked personal term together with its spoken forms as a whole
    // entry so spoken forms stay adjacent and never orphan without their canonical.
    for canonical in personal {
        if out.len() >= DEEPGRAM_KEYTERM_MAX {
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
        let total_cost: usize = entry.iter().map(|(t, _)| encoded_len(t)).sum();
        if out.len() + entry.len() <= DEEPGRAM_KEYTERM_MAX && total_cost <= remaining {
            remaining -= total_cost;
            for (term, lower) in entry {
                seen.insert(lower);
                out.push(term);
            }
        }
    }
    for pack in packs {
        if out.len() >= DEEPGRAM_KEYTERM_MAX {
            break;
        }
        let _ = try_push(pack, &mut seen, &mut out, &mut remaining);
    }
    out
}
