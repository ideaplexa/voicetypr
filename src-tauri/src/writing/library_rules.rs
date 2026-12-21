use super::{vocabulary, vocabulary_scope};

mod final_guard;
mod matching;
mod replacements;
mod rules;

#[cfg(test)]
#[rustfmt::skip]
mod tests;

pub(crate) use final_guard::apply_final_restoration_guard;
#[allow(unused_imports)]
pub(crate) use replacements::LibraryRuleApplication;
#[allow(unused_imports)]
pub(crate) use rules::LibraryRulesResult;
pub(crate) use rules::{apply_library_rules, sanitize_transcript};

#[cfg(test)]
use std::borrow::Cow;

#[cfg(test)]
use super::snippets::match_snippet;
#[cfg(test)]
use super::{CustomWord, TextReplacementRule, WritingOperationKind, WritingSettings};
#[cfg(test)]
use replacements::{
    apply_text_replacements, apply_text_replacements_with_provenance, LibraryRuleSourceKind,
};
