use super::plan::{covers_planned, language_base};
use super::types::{
    ComputeTarget, MultiLanguagePlan, PlannedEngine, RerouteDecision, RerouteReason,
    REROUTE_MAX_AUDIO_MS,
};

const MIN_WORDS: usize = 3;
const MIN_FUNCTION_WORD_HITS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ScriptFamily {
    Bengali,
    Devanagari,
    Gujarati,
    Gurmukhi,
    Odia,
    Tamil,
    Telugu,
    Kannada,
    Malayalam,
    Sinhala,
    Arabic,
    Hebrew,
    Armenian,
    Georgian,
    Thai,
    Lao,
    Myanmar,
    Khmer,
    Ethiopic,
    Tibetan,
    Kana,
    Han,
    Hangul,
    Cyrillic,
    Greek,
}

fn script_family(c: char) -> Option<ScriptFamily> {
    if !c.is_alphabetic() {
        return None;
    }
    match c {
        '\u{0980}'..='\u{09ff}' => Some(ScriptFamily::Bengali),
        '\u{0900}'..='\u{097f}' => Some(ScriptFamily::Devanagari),
        '\u{0a80}'..='\u{0aff}' => Some(ScriptFamily::Gujarati),
        '\u{0a00}'..='\u{0a7f}' => Some(ScriptFamily::Gurmukhi),
        '\u{0b00}'..='\u{0b7f}' => Some(ScriptFamily::Odia),
        '\u{0b80}'..='\u{0bff}' => Some(ScriptFamily::Tamil),
        '\u{0c00}'..='\u{0c7f}' => Some(ScriptFamily::Telugu),
        '\u{0c80}'..='\u{0cff}' => Some(ScriptFamily::Kannada),
        '\u{0d00}'..='\u{0d7f}' => Some(ScriptFamily::Malayalam),
        '\u{0d80}'..='\u{0dff}' => Some(ScriptFamily::Sinhala),
        '\u{0600}'..='\u{06ff}'
        | '\u{0750}'..='\u{077f}'
        | '\u{0870}'..='\u{08ff}'
        | '\u{fb50}'..='\u{fdff}'
        | '\u{fe70}'..='\u{feff}' => Some(ScriptFamily::Arabic),
        '\u{0590}'..='\u{05ff}' | '\u{fb1d}'..='\u{fb4f}' => Some(ScriptFamily::Hebrew),
        '\u{0530}'..='\u{058f}' => Some(ScriptFamily::Armenian),
        '\u{10a0}'..='\u{10ff}' | '\u{2d00}'..='\u{2d2f}' => Some(ScriptFamily::Georgian),
        '\u{0e00}'..='\u{0e7f}' => Some(ScriptFamily::Thai),
        '\u{0e80}'..='\u{0eff}' => Some(ScriptFamily::Lao),
        '\u{1000}'..='\u{109f}' | '\u{aa60}'..='\u{aa7f}' => Some(ScriptFamily::Myanmar),
        '\u{1780}'..='\u{17ff}' | '\u{19e0}'..='\u{19ff}' => Some(ScriptFamily::Khmer),
        '\u{1200}'..='\u{137f}'
        | '\u{1380}'..='\u{139f}'
        | '\u{2d80}'..='\u{2ddf}'
        | '\u{ab00}'..='\u{ab2f}' => Some(ScriptFamily::Ethiopic),
        '\u{0f00}'..='\u{0fff}' => Some(ScriptFamily::Tibetan),
        '\u{3040}'..='\u{30ff}' => Some(ScriptFamily::Kana),
        '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' => {
            Some(ScriptFamily::Han)
        }
        '\u{ac00}'..='\u{d7af}' | '\u{1100}'..='\u{11ff}' => Some(ScriptFamily::Hangul),
        '\u{0400}'..='\u{04ff}' => Some(ScriptFamily::Cyrillic),
        '\u{0370}'..='\u{03ff}' => Some(ScriptFamily::Greek),
        _ => None,
    }
}

fn sole_spoken(spoken: &[String], candidates: &[&str]) -> Option<String> {
    let matches: Vec<_> = candidates
        .iter()
        .filter(|code| spoken.iter().any(|spoken| spoken == *code))
        .collect();
    (matches.len() == 1).then(|| (*matches[0]).to_owned())
}

fn latin_chars(text: &str) -> usize {
    text.chars()
        .filter(|c| {
            let c = *c;
            c.is_ascii_alphabetic()
                || matches!(
                    c,
                    '\u{00c0}'..='\u{024f}' | '\u{1e00}'..='\u{1eff}'
                )
        })
        .count()
}

fn script_is_dominant(count: usize, text: &str) -> bool {
    let alphabetic = text.chars().filter(|c| c.is_alphabetic()).count();
    count >= 2
        && (count.saturating_mul(10) >= alphabetic.saturating_mul(3) || count >= latin_chars(text))
}

/// Script evidence constrained to the user's declared languages. Families that
/// can represent several declared languages (for example Han for Chinese and
/// Japanese) are treated as ambiguous unless only one is declared.
fn script_languages(text: &str, spoken: &[String]) -> Vec<(String, usize)> {
    let mut counts = std::collections::BTreeMap::new();
    for family in text.chars().filter_map(script_family) {
        *counts.entry(family).or_insert(0usize) += 1;
    }
    let mut out = Vec::new();
    for (family, count) in counts {
        if !script_is_dominant(count, text) {
            continue;
        }
        let language = match family {
            ScriptFamily::Bengali => sole_spoken(spoken, &["bn", "as"]),
            ScriptFamily::Devanagari => sole_spoken(spoken, &["hi", "mr", "ne", "sa"]),
            ScriptFamily::Gujarati => sole_spoken(spoken, &["gu"]),
            ScriptFamily::Gurmukhi => sole_spoken(spoken, &["pa"]),
            ScriptFamily::Odia => sole_spoken(spoken, &["or"]),
            ScriptFamily::Tamil => sole_spoken(spoken, &["ta"]),
            ScriptFamily::Telugu => sole_spoken(spoken, &["te"]),
            ScriptFamily::Kannada => sole_spoken(spoken, &["kn"]),
            ScriptFamily::Malayalam => sole_spoken(spoken, &["ml"]),
            ScriptFamily::Sinhala => sole_spoken(spoken, &["si"]),
            ScriptFamily::Arabic => sole_spoken(spoken, &["ur", "ar", "fa", "ps", "sd"]),
            ScriptFamily::Hebrew => sole_spoken(spoken, &["he", "yi"]),
            ScriptFamily::Armenian => sole_spoken(spoken, &["hy"]),
            ScriptFamily::Georgian => sole_spoken(spoken, &["ka"]),
            ScriptFamily::Thai => sole_spoken(spoken, &["th"]),
            ScriptFamily::Lao => sole_spoken(spoken, &["lo"]),
            ScriptFamily::Myanmar => sole_spoken(spoken, &["my"]),
            ScriptFamily::Khmer => sole_spoken(spoken, &["km"]),
            ScriptFamily::Ethiopic => sole_spoken(spoken, &["am"]),
            ScriptFamily::Tibetan => sole_spoken(spoken, &["bo"]),
            ScriptFamily::Kana => sole_spoken(spoken, &["ja"]),
            ScriptFamily::Han => sole_spoken(spoken, &["zh", "yue", "ja"]),
            ScriptFamily::Hangul => sole_spoken(spoken, &["ko"]),
            ScriptFamily::Cyrillic => sole_spoken(
                spoken,
                &[
                    "ru", "uk", "bg", "sr", "mk", "kk", "mn", "be", "tg", "tt", "ba", "uz", "tk",
                    "bs",
                ],
            ),
            ScriptFamily::Greek => sole_spoken(spoken, &["el"]),
        };
        if let Some(language) = language {
            out.push((language, count));
        }
    }
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out
}

fn has_minimum_evidence(text: &str) -> bool {
    if text.split_whitespace().count() >= MIN_WORDS {
        return true;
    }
    // Japanese and Chinese transcripts normally have no whitespace-delimited
    // words at all. For non-Latin scripts, alphabetic characters are the only
    // stable evidence unit; three characters is the same conservative floor.
    text.chars().filter(|c| script_family(*c).is_some()).count() >= MIN_WORDS
}

fn latin_function_word_language(language: &str) -> bool {
    matches!(
        language,
        "en" | "de" | "fr" | "es" | "it" | "pt" | "nl" | "pl"
    )
}

fn target_for<'a>(alternates: &'a [PlannedEngine], language: &str) -> Option<&'a PlannedEngine> {
    alternates
        .iter()
        .find(|alternate| covers_planned(alternate, language))
}

fn reroute_to<'a>(
    alternates: &'a [PlannedEngine],
    language: &str,
) -> Option<(&'a PlannedEngine, RerouteReason)> {
    let target = target_for(alternates, language)?;
    let reason = if latin_function_word_language(language) {
        RerouteReason::LanguageMismatch
    } else {
        RerouteReason::ScriptMismatch
    };
    Some((target, reason))
}

fn function_word_language(
    text: &str,
    spoken: &[String],
    primary: &PlannedEngine,
) -> Option<String> {
    let scores = transcript_text::guard::distinct_function_word_scores_for_routing(text);
    let mut best_uncovered = 0usize;
    let mut uncovered_leaders: Vec<&str> = Vec::new();
    let mut best_covered = 0usize;

    for (language, score) in scores {
        if !spoken.iter().any(|declared| declared == language) {
            continue;
        }
        if covers_planned(primary, language) {
            best_covered = best_covered.max(score);
            continue;
        }
        if score < MIN_FUNCTION_WORD_HITS {
            continue;
        }
        if score > best_uncovered {
            best_uncovered = score;
            uncovered_leaders.clear();
            uncovered_leaders.push(language);
        } else if score == best_uncovered {
            uncovered_leaders.push(language);
        }
    }

    if uncovered_leaders.len() != 1 || best_uncovered < best_covered.saturating_add(2) {
        return None;
    }
    Some(uncovered_leaders[0].to_owned())
}

/// Conservative mismatch evaluation. It is intentionally allowed to miss a
/// mismatch; it must almost never invent one. Only declared spoken languages
/// are considered, short/long takes keep the primary, and European language
/// evidence requires at least three distinct function-word hits.
pub fn evaluate_reroute(
    plan: &MultiLanguagePlan,
    primary_transcript: &str,
    primary_language: &str,
    audio_duration_ms: u64,
) -> RerouteDecision {
    let MultiLanguagePlan::PrimaryWithAlternates {
        primary,
        alternates,
        spoken,
    } = plan
    else {
        return RerouteDecision::Keep;
    };
    if alternates.is_empty()
        || audio_duration_ms > REROUTE_MAX_AUDIO_MS
        || !has_minimum_evidence(primary_transcript)
    {
        return RerouteDecision::Keep;
    }

    let uncovered = |language: &str| !covers_planned(primary, language);
    let reported = language_base(primary_language);
    if !reported.is_empty()
        && spoken.iter().any(|language| language == &reported)
        && uncovered(&reported)
    {
        if let Some((target, reason)) = reroute_to(alternates, &reported) {
            return RerouteDecision::Reroute {
                target: target.clone(),
                reason,
                language: reported,
            };
        }
    }

    for (language, _) in script_languages(primary_transcript, spoken) {
        if !uncovered(&language) {
            continue;
        }
        if let Some((target, reason)) = reroute_to(alternates, &language) {
            return RerouteDecision::Reroute {
                target: target.clone(),
                reason,
                language,
            };
        }
    }

    if let Some(language) = function_word_language(primary_transcript, spoken, primary) {
        if uncovered(&language) {
            if let Some((target, reason)) = reroute_to(alternates, &language) {
                return RerouteDecision::Reroute {
                    target: target.clone(),
                    reason,
                    language,
                };
            }
        }
    }
    RerouteDecision::Keep
}

/// The automatic compute boundary. `bound` is the destination captured when
/// the take started. Local takes may reroute only to local compute. Cloud takes
/// may use cloud compute only when cloud was allowed for that take; the caller
/// must additionally verify the exact provider binding. Remote/unknown takes
/// are fail-closed for automatic reroute.
pub fn automatic_target_allowed(
    bound: ComputeTarget,
    target: &PlannedEngine,
    cloud_allowed: bool,
) -> bool {
    match target.compute {
        ComputeTarget::Local => bound == ComputeTarget::Local,
        ComputeTarget::Cloud => bound == ComputeTarget::Cloud && cloud_allowed,
        ComputeTarget::Remote => false,
    }
}
