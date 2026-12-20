use std::collections::{HashMap, HashSet};

use super::super::{language_scope_matches, WritingSettings};

pub(super) fn same_term(left: &str, right: &str) -> bool {
    left.trim().to_lowercase() == right.trim().to_lowercase()
}

pub(super) fn push_unique_term(terms: &mut Vec<String>, value: &str) {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return;
    }
    if terms.iter().any(|term| same_term(term, trimmed)) {
        return;
    }
    terms.push(trimmed.to_string());
}

pub(super) fn strip_control_chars(value: &str) -> String {
    value.chars().filter(|ch| !ch.is_control()).collect()
}

pub(super) struct RankedVocabulary {
    pub(super) terms: Vec<String>,
    pub(super) personal_count: usize,
    pub(super) aliases: HashMap<String, Vec<String>>,
}

impl RankedVocabulary {
    pub(super) fn forms(&self, phrase: &str) -> &[String] {
        self.aliases
            .get(&phrase.to_lowercase())
            .map_or(&[], Vec::as_slice)
    }
}

/// Keep aliases indexed by their canonical spelling so fitting a provider list
/// does not rescan the entire dictionary for each term.
pub(super) fn ranked_vocabulary(
    settings: &WritingSettings,
    language: Option<&str>,
) -> RankedVocabulary {
    let resolved = super::vocabulary_scope::resolve(settings, language);
    let mut aliases = HashMap::new();
    let mut personal = vec![];
    let mut add = |canonical: &str, spoken: Option<&str>| {
        let phrase = canonical.trim();
        if phrase.is_empty() {
            return;
        }
        let forms = aliases.entry(phrase.to_lowercase()).or_insert_with(|| {
            personal.push(phrase.to_owned());
            vec![]
        });
        if let Some(alias) = spoken.filter(|alias| !same_term(alias, phrase)) {
            push_unique_term(forms, alias);
        }
    };
    for word in &resolved.custom_words {
        add(&word.phrase, word.spoken_form.as_deref());
    }
    for rule in &resolved.replacements {
        if rule.enabled && language_scope_matches(rule.language.as_deref(), language) {
            add(&rule.to, Some(&rule.from));
        }
    }
    super::vocabulary_scope::rank(&resolved, &mut personal);
    let personal_count = personal.len();
    let mut terms = transcript_text::packs::resolve_effective_vocabulary_with_limit(
        personal,
        &settings.enabled_dictionary_packs,
        language,
        usize::MAX,
    );
    terms[personal_count..].sort();
    RankedVocabulary {
        terms,
        personal_count,
        aliases,
    }
}

pub(crate) fn effective_vocabulary_terms(
    settings: &WritingSettings,
    language: Option<&str>,
) -> Vec<String> {
    ranked_vocabulary(settings, language).terms
}

pub(crate) fn case_protected_vocabulary_terms(
    settings: &WritingSettings,
    transcript_language: Option<&str>,
) -> Vec<String> {
    // Casing protection should not change when usage counters advance.
    let resolved = super::vocabulary_scope::resolve(settings, transcript_language);
    let mut seen = HashSet::new();
    let personal: Vec<_> = resolved
        .custom_words
        .iter()
        .map(|w| &w.phrase)
        .chain(
            resolved
                .replacements
                .iter()
                .filter(|r| {
                    r.enabled && language_scope_matches(r.language.as_deref(), transcript_language)
                })
                .map(|r| &r.to),
        )
        .map(|term| term.trim())
        .filter(|term| !term.is_empty() && seen.insert(term.to_lowercase()))
        .map(str::to_owned)
        .collect();
    if personal.len() >= transcript_text::packs::vocabulary_budget(transcript_language) {
        return personal;
    }
    transcript_text::packs::resolve_case_protected_vocabulary(
        personal,
        &settings.enabled_dictionary_packs,
        transcript_language,
    )
}
