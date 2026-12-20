use serde::{Deserialize, Serialize};

use super::super::WritingSettings;
use super::terms::ranked_vocabulary;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SonioxContextField {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SonioxContext {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub general: Vec<SonioxContextField>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub terms: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

pub(super) const SONIOX_CONTEXT_MAX_BYTES: usize = 10_000;

fn strip_nul_bytes(value: &str) -> String {
    value.chars().filter(|ch| *ch != '\0').collect()
}

pub fn compile_soniox_context(
    settings: &WritingSettings,
    language: Option<&str>,
) -> Option<SonioxContext> {
    fit_soniox_context(settings, language, SONIOX_CONTEXT_MAX_BYTES)
}

pub(super) fn fit_soniox_context(
    settings: &WritingSettings,
    language: Option<&str>,
    limit: usize,
) -> Option<SonioxContext> {
    let ranked = ranked_vocabulary(settings, language);
    let mut terms = Vec::new();
    let mut mappings = Vec::new();
    const PREFIX: &str = "Spoken forms map to canonical spellings: ";
    // Charge JSON escaping per entry without serializing the entire list on every iteration.
    let mut used = r#"{"terms":[]}"#.len();
    for term in &ranked.terms {
        let phrase = strip_nul_bytes(term);
        if phrase.is_empty() {
            continue;
        }
        let mapping = ranked
            .forms(term)
            .iter()
            .map(|form| format!("{} -> {phrase}", strip_nul_bytes(form)))
            .collect::<Vec<_>>()
            .join("; ");
        let mut size = serde_json::to_vec(&phrase).ok()?.len() + usize::from(!terms.is_empty());
        if !mapping.is_empty() {
            size += serde_json::to_vec(&mapping).ok()?.len() - 2;
            size += if mappings.is_empty() {
                r#","text":".""#.len() + PREFIX.len()
            } else {
                "; ".len()
            };
        }
        if used + size > limit {
            continue;
        }
        used += size;
        terms.push(phrase);
        if !mapping.is_empty() {
            mappings.push(mapping);
        }
    }
    let text = (!mappings.is_empty()).then(|| format!("{PREFIX}{}.", mappings.join("; ")));
    let context = SonioxContext {
        general: vec![],
        terms,
        text,
    };
    if context.terms.is_empty() {
        return None;
    }
    debug_assert_eq!(serde_json::to_vec(&context).ok()?.len(), used);
    Some(context)
}
