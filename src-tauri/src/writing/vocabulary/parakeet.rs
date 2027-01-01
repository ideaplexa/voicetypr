use crate::parakeet::messages::ParakeetVocabularyTerm;

use super::super::WritingSettings;
use super::terms::{push_unique_term, ranked_vocabulary, same_term, strip_control_chars};

fn is_tdt(model: &str) -> bool {
    crate::parakeet::models::is_v3_family(model) || model.starts_with("parakeet-tdt-")
}

fn clean_parakeet_vocabulary_value(value: &str) -> String {
    strip_control_chars(value.trim()).trim().to_string()
}

pub fn compile_parakeet_custom_vocabulary(
    settings: &WritingSettings,
    transcript_language: Option<&str>,
) -> Vec<ParakeetVocabularyTerm> {
    let ranked = ranked_vocabulary(settings, transcript_language);
    let mut terms: Vec<ParakeetVocabularyTerm> = Vec::new();

    for canonical in &ranked.terms {
        let phrase = clean_parakeet_vocabulary_value(canonical);
        if phrase.chars().count() < 3 {
            continue;
        }

        let aliases = ranked
            .forms(canonical)
            .iter()
            .map(|form| clean_parakeet_vocabulary_value(form))
            .filter(|form| !form.is_empty() && !same_term(form, &phrase))
            .fold(Vec::new(), |mut aliases, form| {
                push_unique_term(&mut aliases, &form);
                aliases
            });

        if let Some(existing) = terms.iter_mut().find(|term| same_term(&term.text, &phrase)) {
            for alias in aliases {
                if !existing
                    .aliases
                    .iter()
                    .any(|known| same_term(known, &alias))
                {
                    existing.aliases.push(alias);
                }
            }
            continue;
        }

        terms.push(ParakeetVocabularyTerm {
            text: phrase,
            aliases,
        });
    }

    terms
}

/// The vocabulary a Parakeet take carries, on every OS: TDT models only. The
/// runtime decides whether it biases recognition (`parakeet_vocabulary_bias`).
pub fn parakeet_vocabulary_for_model(
    settings: &WritingSettings,
    model: &str,
    transcript_language: Option<&str>,
) -> Vec<ParakeetVocabularyTerm> {
    if !is_tdt(model) {
        return Vec::new();
    }
    #[cfg(target_os = "macos")]
    if crate::parakeet::models::is_v3_family(model) {
        return personal_spellings(settings, transcript_language, None);
    }
    compile_parakeet_custom_vocabulary(settings, transcript_language)
}

// Native bias has no harm calibration for packs or spoken forms. Explicit
// CLI vocabularies can contain both, so intersect them with scoped spellings.
#[cfg(target_os = "macos")]
fn personal_spellings(
    settings: &WritingSettings,
    language: Option<&str>,
    explicit: Option<&[ParakeetVocabularyTerm]>,
) -> Vec<ParakeetVocabularyTerm> {
    use std::collections::HashSet;
    let resolved = super::vocabulary_scope::resolve(settings, language);
    let allowed = explicit.map(|terms| {
        terms
            .iter()
            .map(|term| term.text.trim().to_lowercase())
            .collect::<HashSet<_>>()
    });
    let mut seen = HashSet::new();
    let mut personal = Vec::new();
    for word in &resolved.custom_words {
        let phrase = clean_parakeet_vocabulary_value(&word.phrase);
        let key = phrase.to_lowercase();
        if phrase.chars().count() >= 3
            && allowed.as_ref().is_none_or(|terms| terms.contains(&key))
            && seen.insert(key)
        {
            personal.push(phrase);
        }
    }
    super::vocabulary_scope::rank(&resolved, &mut personal);
    personal
        .into_iter()
        .take(crate::provider_capabilities::COREML_PERSONAL_CAP)
        .map(|text| ParakeetVocabularyTerm {
            text,
            aliases: Vec::new(),
        })
        .collect()
}

/// The list one Parakeet request carries. Outside Core ML V3/Ultra, an explicit list is exact. An
/// empty one suppresses the desktop dictionary — while no explicit list falls
/// back to the stored writing settings. Non-TDT models carry no vocabulary.
pub fn parakeet_vocabulary_for_request<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    model: &str,
    transcript_language: Option<&str>,
    explicit: Option<&[ParakeetVocabularyTerm]>,
    generation: Option<u64>,
) -> Vec<ParakeetVocabularyTerm> {
    if !is_tdt(model) {
        return Vec::new();
    }
    #[cfg(target_os = "macos")]
    if crate::parakeet::models::is_v3_family(model) {
        if !crate::provider_capabilities::parakeet_bias_enabled(app)
            || explicit.is_some_and(<[_]>::is_empty)
        {
            return Vec::new();
        }
        return super::vocabulary_scope::load(app, generation)
            .map(|s| personal_spellings(&s, transcript_language, explicit))
            .unwrap_or_default();
    }
    match explicit {
        Some(terms) => terms.to_vec(),
        None => super::vocabulary_scope::load(app, generation)
            .map(|s| parakeet_vocabulary_for_model(&s, model, transcript_language))
            .unwrap_or_default(),
    }
}
