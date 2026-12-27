//! Snippets, replacements and dictionary spoken forms, plus the guard that
//! restores them after a rewrite.
mod final_guard;
mod matching;
mod replacements;
mod rules;

#[cfg(test)]
#[rustfmt::skip]
mod tests;

pub use final_guard::apply_final_restoration_guard;
pub use replacements::LibraryRuleApplication;
pub use rules::{
    apply_replacement_rules, apply_snippet_rule, sanitize_transcript, strip_echoed_hint,
    LibraryRulesResult,
};

#[cfg(test)]
use crate::library_terms::{CustomWord, TextReplacementRule};
#[cfg(test)]
use crate::snippets::match_snippet;
#[cfg(test)]
use crate::writing_record::WritingOperationKind;
#[cfg(test)]
use replacements::{
    apply_text_replacements, apply_text_replacements_with_provenance, LibraryRuleSourceKind,
};
