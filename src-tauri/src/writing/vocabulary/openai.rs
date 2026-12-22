use std::collections::HashSet;

use super::super::WritingSettings;
use super::terms::{ranked_vocabulary, strip_control_chars};

/// Maximum number of repeatable `keywords[]` parts sent to OpenAI
/// `gpt-transcribe` in one request.
const OPENAI_KEYWORD_MAX: usize = 200;
/// Keywords are exact recognition hints; overlong entries are dropped rather
/// than truncated into a different term.
const OPENAI_KEYWORD_MAX_CHARS: usize = 100;
/// Total UTF-8 bytes across all keyword values. Multipart field names and
/// transport framing are not part of the provider vocabulary payload.
const OPENAI_KEYWORDS_MAX_BYTES: usize = 4_000;

/// Compile the personal dictionary and enabled packs into the ordered list of
/// repeatable `keywords[]` values OpenAI `gpt-transcribe` accepts. Personal
/// entries stay ahead of pack terms; each personal canonical term is emitted
/// together with its spoken forms as a whole entry, so a spoken form cannot be
/// kept when its canonical spelling did not fit. Values are control-stripped,
/// deduped case-insensitively, and degrade in priority order when caps are hit.
pub fn compile_openai_keywords(
    settings: &WritingSettings,
    transcript_language: Option<&str>,
) -> Vec<String> {
    let ranked = ranked_vocabulary(settings, transcript_language);
    let (personal, packs) = ranked.terms.split_at(ranked.personal_count);
    let mut seen = HashSet::new();
    let mut remaining_bytes = OPENAI_KEYWORDS_MAX_BYTES;
    let mut out = Vec::new();

    let clean = |raw: &str| strip_control_chars(raw).trim().to_owned();

    for canonical in personal {
        if out.len() >= OPENAI_KEYWORD_MAX || remaining_bytes == 0 {
            break;
        }
        let clean_canonical = clean(canonical);
        if clean_canonical.is_empty() {
            continue;
        }
        let canonical_lower = clean_canonical.to_lowercase();
        if seen.contains(&canonical_lower) {
            continue;
        }
        let mut entry = vec![(clean_canonical, canonical_lower)];
        for form in ranked.forms(canonical) {
            let clean_form = clean(form);
            if clean_form.is_empty() {
                continue;
            }
            let lower = clean_form.to_lowercase();
            if !seen.contains(&lower) && !entry.iter().any(|(_, existing)| existing == &lower) {
                entry.push((clean_form, lower));
            }
        }
        let total_bytes: usize = entry.iter().map(|(term, _)| term.len()).sum();
        if entry
            .iter()
            .all(|(term, _)| term.chars().count() <= OPENAI_KEYWORD_MAX_CHARS && !term.is_empty())
            && out.len() + entry.len() <= OPENAI_KEYWORD_MAX
            && total_bytes <= remaining_bytes
        {
            remaining_bytes -= total_bytes;
            for (term, lower) in entry {
                seen.insert(lower);
                out.push(term);
            }
        }
    }

    for pack in packs {
        if out.len() >= OPENAI_KEYWORD_MAX || remaining_bytes == 0 {
            break;
        }
        let term = clean(pack);
        if term.is_empty()
            || term.chars().count() > OPENAI_KEYWORD_MAX_CHARS
            || term.len() > remaining_bytes
        {
            continue;
        }
        let lower = term.to_lowercase();
        if seen.insert(lower) {
            remaining_bytes -= term.len();
            out.push(term);
        }
    }
    out
}
