use regex::RegexBuilder;

use super::matching::{candidate_has_boundaries, span_in_protected_token};
use super::replacements::LibraryRuleApplication;
use crate::writing_record::{AppliedWritingOperation, WritingOperationKind};

fn exact_target_is_present(text: &str, start: usize, target_text: &str) -> bool {
    let Some(end) = start.checked_add(target_text.len()) else {
        return false;
    };
    text.get(start..end) == Some(target_text) && candidate_has_boundaries(text, start, end)
}

fn target_already_covers_match(
    text: &str,
    application: &LibraryRuleApplication,
    regex: &regex::Regex,
    start: usize,
    end: usize,
) -> bool {
    if application
        .target_start
        .checked_add(application.target_text.len())
        .is_some_and(|end| end == application.target_end)
        && exact_target_is_present(text, application.target_start, &application.target_text)
    {
        return true;
    }

    if application.source_form.to_lowercase() == application.target_text.to_lowercase()
        && text.get(start..end) == Some(application.target_text.as_str())
    {
        return true;
    }

    regex.find_iter(&application.target_text).any(|inside| {
        let Some(target_start) = start.checked_sub(inside.start()) else {
            return false;
        };
        let Some(target_end) = target_start.checked_add(application.target_text.len()) else {
            return false;
        };
        target_start <= start
            && end <= target_end
            && text.get(target_start..target_end) == Some(application.target_text.as_str())
    })
}

#[derive(Clone)]
struct FinalGuardCandidate {
    start: usize,
    end: usize,
    replacement: String,
    detail: String,
}

fn collect_final_guard_candidates(
    text: &str,
    provenance: &[LibraryRuleApplication],
) -> Vec<FinalGuardCandidate> {
    let mut candidates = Vec::new();
    for application in provenance {
        if application.source_form == application.target_text {
            continue;
        }
        let Ok(regex) = RegexBuilder::new(&regex::escape(&application.source_form))
            .case_insensitive(true)
            .build()
        else {
            continue;
        };

        // Primary: re-apply at the exact recorded offset. This holds when AI
        // formatting left the term in place, or when AI never ran (text ==
        // library text). After a free-form AI rewrite, byte positions shift, so
        // the exact match silently fails and the reverted term is left
        // unrestored. Fallback: accept the nearest boundary-valid, non-protected
        // occurrence. Any such occurrence must be a reverted library term,
        // because the library already consumed every boundary-valid source form
        // into target_text — none survive into the text unless the AI
        // reintroduced one. The fallback is gated on `target_start` being a
        // plausible in-text position; in production offsets are always measured
        // in a related string, so this only rejects synthetic, out-of-range
        // provenance.
        let mut exact: Option<(usize, usize)> = None;
        let mut shifted: Option<(usize, usize)> = None;
        for mat in regex.find_iter(text) {
            if !candidate_has_boundaries(text, mat.start(), mat.end())
                || span_in_protected_token(text, mat.start(), mat.end())
            {
                continue;
            }
            if target_already_covers_match(text, application, &regex, mat.start(), mat.end()) {
                continue;
            }
            if mat.start() == application.target_start {
                exact = Some((mat.start(), mat.end()));
            } else if application.target_start < text.len()
                && shifted.is_none_or(|(start, _)| {
                    mat.start().abs_diff(application.target_start)
                        < start.abs_diff(application.target_start)
                })
            {
                shifted = Some((mat.start(), mat.end()));
            }
        }

        if let Some((start, end)) = exact.or(shifted) {
            candidates.push(FinalGuardCandidate {
                start,
                end,
                replacement: application.target_text.clone(),
                detail: format!("{} → {}", application.source_form, application.target_text),
            });
        }
    }
    candidates.sort_by(|left, right| {
        left.start
            .cmp(&right.start)
            .then((right.end - right.start).cmp(&(left.end - left.start)))
    });
    candidates
}

pub fn apply_final_restoration_guard(
    text: &str,
    provenance: &[LibraryRuleApplication],
    literal_locked: bool,
    needs_output_language_transform: bool,
) -> (String, Vec<AppliedWritingOperation>) {
    if literal_locked || needs_output_language_transform || provenance.is_empty() {
        return (text.to_string(), Vec::new());
    }

    let candidates = collect_final_guard_candidates(text, provenance);
    if candidates.is_empty() {
        return (text.to_string(), Vec::new());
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
        return (text.to_string(), Vec::new());
    }

    let mut output = String::with_capacity(text.len());
    let mut operations = Vec::with_capacity(selected.len());
    let mut last = 0usize;
    for candidate in selected {
        output.push_str(&text[last..candidate.start]);
        output.push_str(&candidate.replacement);
        operations.push(AppliedWritingOperation {
            kind: WritingOperationKind::FinalGuard,
            detail: candidate.detail,
        });
        last = candidate.end;
    }
    output.push_str(&text[last..]);

    (output, operations)
}
