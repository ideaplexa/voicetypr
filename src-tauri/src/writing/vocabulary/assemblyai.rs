use std::collections::HashSet;

use super::super::WritingSettings;
use super::terms::{ranked_vocabulary, strip_control_chars};
use crate::cloud_stt::assemblyai::{supports_streaming_language, DEFAULT_MODEL};

/// AssemblyAI realtime accepts at most 100 keyterms, each no more than
/// 50 characters. Overlong terms are dropped whole rather than truncated.
const ASSEMBLYAI_WS_KEYTERM_MAX: usize = 100;
const ASSEMBLYAI_WS_KEYTERM_MAX_CHARS: usize = 50;
/// AssemblyAI batch keyterm phrases are capped at six whitespace-separated
/// words; every word counts toward the model's total keyterm-word budget.
const ASSEMBLYAI_REST_KEYTERM_MAX_WORDS: usize = 6;
const ASSEMBLYAI_37_REST_KEYTERM_WORD_BUDGET: usize = 1_000;
const UNIVERSAL_2_REST_KEYTERM_WORD_BUDGET: usize = 200;

#[derive(Clone, Copy)]
struct KeytermLimits {
    max_entries: usize,
    max_chars: Option<usize>,
    max_words_per_term: Option<usize>,
    word_budget: Option<usize>,
}

fn clean_term(raw: &str) -> String {
    strip_control_chars(raw).trim().to_owned()
}

fn term_allowed(term: &str, limits: KeytermLimits) -> bool {
    limits
        .max_chars
        .is_none_or(|max| term.chars().count() <= max)
        && limits
            .max_words_per_term
            .is_none_or(|max| term.split_whitespace().count() <= max)
}

fn term_word_cost(term: &str) -> usize {
    term.split_whitespace().count()
}

fn compile_keyterms(
    settings: &WritingSettings,
    transcript_language: Option<&str>,
    limits: KeytermLimits,
) -> Vec<String> {
    let ranked = ranked_vocabulary(settings, transcript_language);
    let (personal, packs) = ranked.terms.split_at(ranked.personal_count);
    let mut seen = HashSet::new();
    let mut remaining_words = limits.word_budget;
    let mut out = Vec::new();

    let budget_exhausted =
        |out: &[String], words: Option<usize>| out.len() >= limits.max_entries || words == Some(0);
    let fits = |entry: &[(String, String)], out: &[String], words: Option<usize>| {
        if out.len() + entry.len() > limits.max_entries {
            return false;
        }
        match words {
            Some(remaining) => {
                entry
                    .iter()
                    .map(|(term, _)| term_word_cost(term))
                    .sum::<usize>()
                    <= remaining
            }
            None => true,
        }
    };
    let entry_cost = |entry: &[(String, String)]| {
        entry
            .iter()
            .map(|(term, _)| term_word_cost(term))
            .sum::<usize>()
    };

    // A personal dictionary entry is canonical spelling plus its spoken forms.
    // Fit or drop that entry as a whole so a spoken form can never survive
    // without the spelling it explains.
    for canonical in personal {
        if budget_exhausted(&out, remaining_words) {
            break;
        }
        let clean_canonical = clean_term(canonical);
        if clean_canonical.is_empty() || !term_allowed(&clean_canonical, limits) {
            continue;
        }
        let canonical_lower = clean_canonical.to_lowercase();
        if seen.contains(&canonical_lower) {
            continue;
        }

        let mut invalid = false;
        let mut entry = vec![(clean_canonical, canonical_lower)];
        for form in ranked.forms(canonical) {
            let clean_form = clean_term(form);
            if clean_form.is_empty() {
                continue;
            }
            if !term_allowed(&clean_form, limits) {
                invalid = true;
                break;
            }
            let lower = clean_form.to_lowercase();
            if !seen.contains(&lower) && !entry.iter().any(|(_, existing)| existing == &lower) {
                entry.push((clean_form, lower));
            }
        }
        if invalid || !fits(&entry, &out, remaining_words) {
            continue;
        }
        if let Some(remaining) = remaining_words.as_mut() {
            *remaining -= entry_cost(&entry);
        }
        for (term, lower) in entry {
            seen.insert(lower);
            out.push(term);
        }
    }

    for pack in packs {
        if budget_exhausted(&out, remaining_words) {
            break;
        }
        let term = clean_term(pack);
        if term.is_empty() || !term_allowed(&term, limits) {
            continue;
        }
        let lower = term.to_lowercase();
        if seen.contains(&lower) {
            continue;
        }
        let entry = vec![(term, lower)];
        if !fits(&entry, &out, remaining_words) {
            continue;
        }
        if let Some(remaining) = remaining_words.as_mut() {
            *remaining -= entry_cost(&entry);
        }
        let (term, lower) = entry.into_iter().next().expect("one pack term");
        seen.insert(lower);
        out.push(term);
    }
    out
}

/// Compile the personal dictionary and enabled packs into AssemblyAI realtime
/// `keyterms_prompt` values. Personal entries stay ahead of pack terms, are
/// control-stripped and deduped case-insensitively, and degrade in priority
/// order without truncating a term or splitting a canonical/spoken-form entry.
pub fn compile_assemblyai_ws_keyterms(
    settings: &WritingSettings,
    transcript_language: Option<&str>,
) -> Vec<String> {
    compile_keyterms(
        settings,
        transcript_language,
        KeytermLimits {
            max_entries: ASSEMBLYAI_WS_KEYTERM_MAX,
            max_chars: Some(ASSEMBLYAI_WS_KEYTERM_MAX_CHARS),
            max_words_per_term: None,
            word_budget: None,
        },
    )
}

/// Compile AssemblyAI batch `keyterms_prompt` values for the selected model.
/// Phrases over six words are dropped whole, and every whitespace-separated
/// word in every phrase counts against the model's total word budget.
///
/// Default AssemblyAI 3.7 batch requests include `universal-2` as a fallback
/// for languages outside the 32 covered by 3.7 (or auto-detect), so the higher
/// 1,000-word budget is used only when the language is explicitly one of those
/// 32; otherwise we clamp to Universal-2's 200-word cap.
pub fn compile_assemblyai_rest_keyterms(
    settings: &WritingSettings,
    transcript_language: Option<&str>,
    model: &str,
) -> Vec<String> {
    let word_budget = if model.trim() == DEFAULT_MODEL
        && transcript_language.is_some_and(supports_streaming_language)
    {
        ASSEMBLYAI_37_REST_KEYTERM_WORD_BUDGET
    } else {
        UNIVERSAL_2_REST_KEYTERM_WORD_BUDGET
    };
    compile_keyterms(
        settings,
        transcript_language,
        KeytermLimits {
            max_entries: usize::MAX,
            max_chars: None,
            max_words_per_term: Some(ASSEMBLYAI_REST_KEYTERM_MAX_WORDS),
            word_budget: Some(word_budget),
        },
    )
}
