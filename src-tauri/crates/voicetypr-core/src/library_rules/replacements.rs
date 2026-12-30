use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};

use regex::{Regex, RegexBuilder};

use super::matching::{candidate_has_boundaries, span_in_protected_token};
use crate::languages::{language_scope_matches, normalize_language_scope};
use crate::library_terms::{CustomWord, TextReplacementRule};
use crate::writing_record::{AppliedWritingOperation, WritingOperationKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LibraryRuleSourceKind {
    ExplicitReplacement,
    CustomWordSpokenForm,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryRuleApplication {
    pub(super) source_form: String,
    pub(super) target_text: String,
    pub(super) source_kind: LibraryRuleSourceKind,
    pub(super) language_scope: Option<String>,
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) target_start: usize,
    pub(super) target_end: usize,
}

#[derive(Clone)]
struct CompiledReplacementRule {
    regex: Regex,
    replacement: String,
    detail: String,
    priority: u8,
    source_form: String,
    source_kind: LibraryRuleSourceKind,
    language_scope: Option<String>,
}

const MAX_REPLACEMENT_RULE_CACHE_ENTRIES: usize = 4;

type ReplacementCacheEntry = (String, Arc<Vec<CompiledReplacementRule>>);

static REPLACEMENT_RULE_CACHE: OnceLock<Mutex<VecDeque<ReplacementCacheEntry>>> = OnceLock::new();

fn push_fingerprint_field(fingerprint: &mut String, value: &str) {
    fingerprint.push_str(&value.len().to_string());
    fingerprint.push(':');
    fingerprint.push_str(value);
    fingerprint.push(';');
}

fn push_fingerprint_option(fingerprint: &mut String, value: Option<&str>) {
    match value {
        Some(value) => {
            fingerprint.push('S');
            push_fingerprint_field(fingerprint, value);
        }
        None => fingerprint.push_str("N;"),
    }
}

fn replacement_rules_fingerprint(
    replacements: &[TextReplacementRule],
    custom_words: &[CustomWord],
) -> String {
    let mut fingerprint = String::new();
    for rule in replacements.iter().filter(|rule| rule.enabled) {
        fingerprint.push_str("R;i;");
        push_fingerprint_field(&mut fingerprint, &rule.from);
        push_fingerprint_field(&mut fingerprint, &rule.to);
        push_fingerprint_option(&mut fingerprint, rule.language.as_deref());
    }
    for word in custom_words.iter().filter(|word| word.enabled) {
        let Some(spoken_form) = word.spoken_form.as_deref() else {
            continue;
        };
        fingerprint.push_str("C;i;");
        push_fingerprint_field(&mut fingerprint, spoken_form);
        push_fingerprint_field(&mut fingerprint, &word.phrase);
        push_fingerprint_option(&mut fingerprint, word.language.as_deref());
    }
    fingerprint
}

fn compiled_replacement_rules(
    replacements: &[TextReplacementRule],
    custom_words: &[CustomWord],
) -> Arc<Vec<CompiledReplacementRule>> {
    let fingerprint = replacement_rules_fingerprint(replacements, custom_words);
    let cache = REPLACEMENT_RULE_CACHE.get_or_init(|| Mutex::new(VecDeque::new()));
    {
        let mut guard = cache.lock().expect("replacement rule cache poisoned");
        if let Some(position) = guard.iter().position(|(key, _)| key == &fingerprint) {
            if let Some(entry) = guard.remove(position) {
                let compiled = Arc::clone(&entry.1);
                guard.push_back(entry);
                return compiled;
            }
        }
    }

    let mut compiled = Vec::new();
    for rule in replacements.iter().filter(|rule| rule.enabled) {
        let Ok(regex) = RegexBuilder::new(&regex::escape(&rule.from))
            .case_insensitive(true)
            .build()
        else {
            continue;
        };
        compiled.push(CompiledReplacementRule {
            regex,
            replacement: rule.to.clone(),
            detail: format!("{} → {}", rule.from, rule.to),
            priority: 2,
            source_form: rule.from.clone(),
            source_kind: LibraryRuleSourceKind::ExplicitReplacement,
            language_scope: normalize_language_scope(rule.language.as_deref()),
        });
    }
    for word in custom_words.iter().filter(|word| word.enabled) {
        let Some(spoken_form) = word.spoken_form.as_deref() else {
            continue;
        };
        let Ok(regex) = RegexBuilder::new(&regex::escape(spoken_form))
            .case_insensitive(true)
            .build()
        else {
            continue;
        };
        compiled.push(CompiledReplacementRule {
            regex,
            replacement: word.phrase.clone(),
            detail: format!("{} → {}", spoken_form, word.phrase),
            priority: 1,
            source_form: spoken_form.to_string(),
            source_kind: LibraryRuleSourceKind::CustomWordSpokenForm,
            language_scope: normalize_language_scope(word.language.as_deref()),
        });
    }

    let compiled = Arc::new(compiled);
    let mut guard = cache.lock().expect("replacement rule cache poisoned");
    if let Some(position) = guard.iter().position(|(key, _)| key == &fingerprint) {
        guard.remove(position);
    } else if guard.len() >= MAX_REPLACEMENT_RULE_CACHE_ENTRIES {
        guard.pop_front();
    }
    guard.push_back((fingerprint, Arc::clone(&compiled)));
    compiled
}

#[derive(Clone)]
struct ReplacementCandidate {
    start: usize,
    end: usize,
    replacement: String,
    detail: String,
    priority: u8,
    source_form: String,
    source_kind: LibraryRuleSourceKind,
    language_scope: Option<String>,
}

fn collect_replacement_candidates(
    text: &str,
    replacements: &[TextReplacementRule],
    custom_words: &[CustomWord],
    transcript_language: Option<&str>,
) -> Vec<ReplacementCandidate> {
    let compiled = compiled_replacement_rules(replacements, custom_words);
    let mut candidates = Vec::new();

    for rule in compiled
        .iter()
        .filter(|rule| language_scope_matches(rule.language_scope.as_deref(), transcript_language))
    {
        for mat in rule.regex.find_iter(text) {
            if !candidate_has_boundaries(text, mat.start(), mat.end())
                || span_in_protected_token(text, mat.start(), mat.end())
            {
                continue;
            }
            candidates.push(ReplacementCandidate {
                start: mat.start(),
                end: mat.end(),
                replacement: rule.replacement.clone(),
                detail: rule.detail.clone(),
                priority: rule.priority,
                source_form: rule.source_form.clone(),
                source_kind: rule.source_kind,
                language_scope: rule.language_scope.clone(),
            });
        }
    }

    candidates.sort_by(|left, right| {
        left.start
            .cmp(&right.start)
            .then(right.priority.cmp(&left.priority))
            .then((right.end - right.start).cmp(&(left.end - left.start)))
    });
    candidates
}

pub(super) struct TextReplacementResult {
    pub(super) text: String,
    pub(super) operations: Vec<AppliedWritingOperation>,
    pub(super) provenance: Vec<LibraryRuleApplication>,
}

pub(super) fn apply_text_replacements_with_provenance(
    text: &str,
    replacements: &[TextReplacementRule],
    custom_words: &[CustomWord],
    transcript_language: Option<&str>,
) -> TextReplacementResult {
    let candidates =
        collect_replacement_candidates(text, replacements, custom_words, transcript_language);
    if candidates.is_empty() {
        return TextReplacementResult {
            text: text.to_string(),
            operations: Vec::new(),
            provenance: Vec::new(),
        };
    }

    let mut selected = Vec::new();
    let mut cursor = 0usize;
    for candidate in candidates {
        if candidate.start < cursor {
            continue;
        }
        cursor = candidate.end;
        selected.push(candidate);
    }

    if selected.is_empty() {
        return TextReplacementResult {
            text: text.to_string(),
            operations: Vec::new(),
            provenance: Vec::new(),
        };
    }

    let mut output = String::with_capacity(text.len());
    let mut operations = Vec::with_capacity(selected.len());
    let mut provenance = Vec::with_capacity(selected.len());
    let mut last = 0usize;

    for candidate in selected {
        output.push_str(&text[last..candidate.start]);
        let target_start = output.len();
        output.push_str(&candidate.replacement);
        let target_end = output.len();
        operations.push(AppliedWritingOperation {
            kind: WritingOperationKind::Replacement,
            detail: candidate.detail,
        });
        provenance.push(LibraryRuleApplication {
            source_form: candidate.source_form,
            target_text: candidate.replacement,
            source_kind: candidate.source_kind,
            language_scope: candidate.language_scope,
            start: candidate.start,
            end: candidate.end,
            target_start,
            target_end,
        });
        last = candidate.end;
    }
    output.push_str(&text[last..]);

    TextReplacementResult {
        text: output,
        operations,
        provenance,
    }
}

#[cfg(test)]
pub(super) fn apply_text_replacements(
    text: &str,
    replacements: &[TextReplacementRule],
    custom_words: &[CustomWord],
    transcript_language: Option<&str>,
) -> (String, Vec<AppliedWritingOperation>) {
    let result = apply_text_replacements_with_provenance(
        text,
        replacements,
        custom_words,
        transcript_language,
    );
    (result.text, result.operations)
}

#[cfg(test)]
mod cache_tests {
    use super::*;

    #[test]
    fn replacement_rule_cache_stays_bounded_when_rules_change() {
        for idx in 0..(MAX_REPLACEMENT_RULE_CACHE_ENTRIES * 3) {
            let from = format!("term_{idx}");
            let to = format!("Term_{idx}");
            let rules = [TextReplacementRule {
                from: from.clone(),
                to: to.clone(),
                language: Some("en".into()),
                enabled: true,
            }];
            let (out, ops) = apply_text_replacements(&from, &rules, &[], Some("en"));
            assert_eq!(out, to);
            assert_eq!(ops.len(), 1);
        }
        let len = REPLACEMENT_RULE_CACHE
            .get()
            .expect("cache initialized")
            .lock()
            .unwrap()
            .len();
        assert!(
            len <= MAX_REPLACEMENT_RULE_CACHE_ENTRIES,
            "cache grew to {len} entries"
        );
    }
}
