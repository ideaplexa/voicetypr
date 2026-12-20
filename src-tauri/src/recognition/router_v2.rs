//! Router v2 multilingual planning and conservative mismatch detection.
//!
//! Pure: no I/O, no AppHandle, no transcription text in any returned reason.
//! The planner stays deliberately narrow: it reasons only over the languages
//! the user explicitly declared, and reroute candidates must already be ready.

use super::router::{route, Choice, Evidence, Facts, Reason};
use crate::cloud_stt::CloudProvider;

/// Takes longer than this are never redecoded automatically. The bound also
/// keeps an opted-in reroute small beside the recorder stop budget.
pub const REROUTE_MAX_AUDIO_MS: u64 = 30_000;
const MIN_WORDS: usize = 3;
const MIN_FUNCTION_WORD_HITS: usize = 3;

/// Where a planned engine would execute. Remote is part of the transport seam
/// for LAN/relay nodes; router v2 never picks one as an automatic alternate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ComputeTarget {
    Local,
    Cloud,
    Remote,
}

/// A serializable engine choice with its transport attached. Unlike the v1
/// router's static catalog choice, runtime-selected model names can be owned
/// here without borrowing settings storage.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct PlannedEngine {
    pub engine: String,
    pub model: String,
    pub compute: ComputeTarget,
    pub reason: Reason,
    pub evidence: Evidence,
}

impl PlannedEngine {
    pub fn from_choice(choice: Choice) -> Self {
        Self {
            engine: choice.engine.to_owned(),
            model: choice.model.to_owned(),
            compute: compute_target(choice.engine),
            reason: choice.reason,
            evidence: choice.evidence,
        }
    }

    pub fn runtime(engine: impl Into<String>, model: impl Into<String>) -> Self {
        let engine = engine.into();
        Self {
            compute: compute_target(&engine),
            engine,
            model: model.into(),
            reason: Reason::Alternative,
            evidence: Evidence::Unproven,
        }
    }
}

/// How the declared spoken languages are expected to be handled.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "strategy", rename_all = "snake_case")]
pub enum MultiLanguagePlan {
    /// Exactly v1 behaviour: one spoken language needs no multilingual work.
    SingleEngine { spoken: Vec<String> },
    /// The primary ready engine already covers every declared language.
    SingleMultilingualEngine {
        choice: PlannedEngine,
        spoken: Vec<String>,
    },
    /// The primary engine is kept for its normal strengths, with ready
    /// alternates available only for a bounded mismatch retry.
    PrimaryWithAlternates {
        primary: PlannedEngine,
        alternates: Vec<PlannedEngine>,
        spoken: Vec<String>,
    },
}

/// Static reason codes only. They must never carry transcript text, audio,
/// paths, window titles or other user content.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RerouteReason {
    LanguageMismatch,
    ScriptMismatch,
}

impl RerouteReason {
    pub fn code(self) -> &'static str {
        match self {
            Self::LanguageMismatch => "language_mismatch",
            Self::ScriptMismatch => "script_mismatch",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum RerouteDecision {
    Keep,
    Reroute {
        target: PlannedEngine,
        reason: RerouteReason,
        /// The explicit spoken language that matched the mismatch evidence.
        /// This is metadata needed to execute the target, never transcript text.
        language: String,
    },
}

impl RerouteDecision {
    pub fn reroute(&self) -> Option<(&PlannedEngine, RerouteReason, &str)> {
        match self {
            Self::Reroute {
                target,
                reason,
                language,
            } => Some((target, *reason, language)),
            Self::Keep => None,
        }
    }
}

pub(crate) fn compute_target(engine: &str) -> ComputeTarget {
    match engine {
        "whisper" | "whisper.cpp" | "parakeet" => ComputeTarget::Local,
        "remote" => ComputeTarget::Remote,
        _ => ComputeTarget::Cloud,
    }
}

fn language_base(code: &str) -> String {
    code.trim()
        .split(['-', '_'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn normalized_spoken(facts: &Facts<'_>) -> Vec<String> {
    let mut spoken = Vec::new();
    for code in std::iter::once(facts.language).chain(facts.spoken.iter().copied()) {
        let code = language_base(code);
        if !code.is_empty() && !spoken.contains(&code) {
            spoken.push(code);
        }
    }
    spoken
}

fn coverage_cloud_model(engine: &PlannedEngine) -> Option<&str> {
    (engine.compute == ComputeTarget::Cloud).then_some(engine.model.as_str())
}

fn covers_planned(engine: &PlannedEngine, language: &str) -> bool {
    let language = language_base(language);
    crate::menu::languages::supported(&engine.model, &engine.engine, coverage_cloud_model(engine))
        .iter()
        .any(|(code, _)| code == &language)
}

fn covers_all(engine: &PlannedEngine, spoken: &[String]) -> bool {
    spoken
        .iter()
        .all(|language| covers_planned(engine, language))
}

fn effective_cloud_model(facts: &Facts<'_>, engine: &str, model: &str) -> Option<String> {
    let provider = CloudProvider::from_id(engine)?;
    let requested = model.trim();
    if let Some(catalog) = provider.model_by_id(requested) {
        return Some(catalog.id.to_owned());
    }
    if !requested.is_empty() && !requested.eq_ignore_ascii_case(provider.id()) {
        // Runtime-selected engines can carry a concrete provider API id rather
        // than the provider alias. Use it as given for model-specific coverage.
        return Some(requested.to_owned());
    }
    facts
        .cloud_models
        .iter()
        .find(|(provider_id, _)| provider_id.eq_ignore_ascii_case(provider.id()))
        .map(|(_, model)| (*model).to_owned())
        .or_else(|| Some(provider.default_model().id.to_owned()))
}

fn with_effective_model(facts: &Facts<'_>, mut planned: PlannedEngine) -> PlannedEngine {
    if planned.compute == ComputeTarget::Cloud {
        if let Some(model) = effective_cloud_model(facts, &planned.engine, &planned.model) {
            planned.model = model;
        }
    }
    planned
}

fn cloud_choice_configured(facts: &Facts<'_>, choice: &Choice) -> bool {
    compute_target(choice.engine) == ComputeTarget::Cloud
        && automatic_choice(choice)
        && facts.cloud_allowed
        && facts
            .cloud_keys
            .iter()
            .any(|provider| provider == &choice.engine)
}

fn ready_now(facts: &Facts<'_>, choice: &Choice) -> bool {
    if compute_target(choice.engine) == ComputeTarget::Cloud {
        cloud_choice_configured(facts, choice)
    } else {
        facts.downloaded.contains(choice.model)
    }
}

fn ready_and_covers_language(facts: &Facts<'_>, choice: &Choice, language: &str) -> bool {
    ready_now(facts, choice) && {
        let planned = with_effective_model(facts, PlannedEngine::from_choice(*choice));
        covers_planned(&planned, language)
    }
}

/// Cheap pre-check used by the stop path: when the primary already covers
/// every declared language the plan can only be `SingleMultilingualEngine`.
/// Cloud callers pass the concrete selected API model when one is known.
pub(crate) fn engine_covers_all(
    engine: &str,
    model: &str,
    cloud_model: Option<&str>,
    spoken: &[String],
) -> bool {
    let mut planned = PlannedEngine::runtime(engine, model);
    if let Some(cloud_model) = cloud_model.filter(|_| planned.compute == ComputeTarget::Cloud) {
        planned.model = cloud_model.to_owned();
    }
    covers_all(&planned, spoken)
}

fn automatic_choice(choice: &Choice) -> bool {
    !matches!(
        choice.reason,
        Reason::TooSlowHere | Reason::NotRecommendedForAccuracy
    )
}

fn normalized_model_identity(engine: &str, model: &str) -> String {
    let model = model.trim();
    CloudProvider::from_id(engine).map_or_else(
        || model.to_owned(),
        |provider| provider.canonical_model_id(model).to_owned(),
    )
}

fn same_engine(a: &PlannedEngine, b: &PlannedEngine) -> bool {
    a.engine == b.engine
        && normalized_model_identity(&a.engine, &a.model)
            == normalized_model_identity(&b.engine, &b.model)
}

fn fast_multilingual_cover(facts: &Facts<'_>, spoken: &[String]) -> Option<Choice> {
    // A Whisper model is a useful mismatch alternate, but its known long-take
    // loss means it is not silently promoted over a fast primary. Parakeet's
    // multilingual models do not have that loss, so a downloaded one that
    // covers every declared language can be the zero-reroute plan.
    for language in spoken {
        let ranked = route(&Facts {
            machine: facts.machine,
            language,
            spoken: facts.spoken,
            downloaded: facts.downloaded,
            cloud_keys: facts.cloud_keys,
            cloud_models: facts.cloud_models,
            cloud_allowed: facts.cloud_allowed,
        });
        for choice in ranked
            .ready
            .into_iter()
            .chain(ranked.best)
            .chain(ranked.others.iter().copied())
        {
            if choice.engine == "parakeet"
                && automatic_choice(&choice)
                && facts.downloaded.contains(choice.model)
            {
                let planned = PlannedEngine::from_choice(choice);
                if covers_all(&planned, spoken) {
                    return Some(choice);
                }
            }
        }
    }
    None
}

/// Plan using the primary-language performance choice first. Unlike v1's
/// single-engine routing, an English-only model remains eligible here: it is
/// the primary, and declared secondary languages become bounded alternates.
pub fn plan_multilingual(facts: &Facts<'_>) -> MultiLanguagePlan {
    let spoken = normalized_spoken(facts);
    if spoken.len() <= 1 {
        return MultiLanguagePlan::SingleEngine { spoken };
    }
    let primary_language = language_base(facts.language);
    if primary_language.is_empty() {
        return MultiLanguagePlan::SingleEngine { spoken };
    }
    let primary_spoken = [primary_language.as_str()];
    let primary_facts = Facts {
        machine: facts.machine,
        language: primary_language.as_str(),
        spoken: &primary_spoken,
        downloaded: facts.downloaded,
        cloud_keys: facts.cloud_keys,
        cloud_models: facts.cloud_models,
        cloud_allowed: facts.cloud_allowed,
    };
    let ranked = route(&primary_facts);
    // A catalog best is only a real primary when it can run now. In
    // particular, never silently make an undownloaded local model active just
    // because it is the best theoretical choice.
    let primary_choice = ranked
        .ready
        .filter(|choice| ready_and_covers_language(facts, choice, &primary_language))
        .or_else(|| {
            ranked
                .best
                .filter(|choice| ready_and_covers_language(facts, choice, &primary_language))
        })
        .or_else(|| {
            ranked.others.iter().copied().find(|choice| {
                cloud_choice_configured(facts, choice)
                    && ready_and_covers_language(facts, choice, &primary_language)
            })
        });
    let Some(primary_choice) = primary_choice else {
        return MultiLanguagePlan::SingleEngine { spoken };
    };
    let primary = with_effective_model(facts, PlannedEngine::from_choice(primary_choice));
    if !covers_all(&primary, &spoken) {
        if let Some(choice) = fast_multilingual_cover(facts, &spoken) {
            return MultiLanguagePlan::SingleMultilingualEngine {
                choice: PlannedEngine::from_choice(choice),
                spoken,
            };
        }
    }
    plan_multilingual_for_primary(facts, primary)
}

/// Plan against the engine a take is actually using. The CLI and the desktop
/// stop path can therefore inspect the same policy without pretending that a
/// user-selected fallback was the router's catalog choice.
pub(crate) fn plan_multilingual_for_primary(
    facts: &Facts<'_>,
    primary: PlannedEngine,
) -> MultiLanguagePlan {
    let spoken = normalized_spoken(facts);
    if spoken.len() <= 1 {
        return MultiLanguagePlan::SingleEngine { spoken };
    }
    let primary = with_effective_model(facts, primary);
    if covers_all(&primary, &spoken) {
        return MultiLanguagePlan::SingleMultilingualEngine {
            choice: primary,
            spoken,
        };
    }

    let mut alternates: Vec<PlannedEngine> = Vec::new();
    for language in spoken
        .iter()
        .filter(|language| !covers_planned(&primary, language))
    {
        let language_facts = Facts {
            machine: facts.machine,
            language,
            spoken: facts.spoken,
            downloaded: facts.downloaded,
            cloud_keys: facts.cloud_keys,
            cloud_models: facts.cloud_models,
            cloud_allowed: facts.cloud_allowed,
        };
        let ranked = route(&language_facts);
        if let Some(choice) = ranked.ready.filter(automatic_choice) {
            let planned = with_effective_model(facts, PlannedEngine::from_choice(choice));
            if ready_now(facts, &choice)
                && covers_planned(&planned, language)
                && !same_engine(&planned, &primary)
                && !alternates.iter().any(|alt| same_engine(alt, &planned))
            {
                alternates.push(planned);
            }
        }
        for choice in ranked
            .others
            .iter()
            .filter(|choice| cloud_choice_configured(facts, choice))
        {
            let planned = with_effective_model(facts, PlannedEngine::from_choice(*choice));
            if covers_planned(&planned, language)
                && !same_engine(&planned, &primary)
                && !alternates.iter().any(|alt| same_engine(alt, &planned))
            {
                alternates.push(planned);
            }
        }
    }

    MultiLanguagePlan::PrimaryWithAlternates {
        primary,
        alternates,
        spoken,
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recognition::router::Machine;
    use std::collections::BTreeSet;

    const V2: &str = "parakeet-tdt-0.6b-v2";
    const V3: &str = "parakeet-tdt-0.6b-v3";
    const TURBO: &str = "large-v3-turbo";

    fn downloaded(models: &[&str]) -> BTreeSet<String> {
        models.iter().map(|model| model.to_string()).collect()
    }

    fn facts<'a>(
        language: &'a str,
        spoken: &'a [&'a str],
        downloaded: &'a BTreeSet<String>,
        cloud_keys: &'a [&'a str],
        cloud_allowed: bool,
    ) -> Facts<'a> {
        facts_with_cloud_models(language, spoken, downloaded, cloud_keys, &[], cloud_allowed)
    }

    fn facts_with_cloud_models<'a>(
        language: &'a str,
        spoken: &'a [&'a str],
        downloaded: &'a BTreeSet<String>,
        cloud_keys: &'a [&'a str],
        cloud_models: &'a [(&'a str, &'a str)],
        cloud_allowed: bool,
    ) -> Facts<'a> {
        Facts {
            machine: Machine::MacAppleSilicon,
            language,
            spoken,
            downloaded,
            cloud_keys,
            cloud_models,
            cloud_allowed,
        }
    }

    fn local(engine: &str, model: &str) -> PlannedEngine {
        PlannedEngine::runtime(engine, model)
    }

    fn cloud(engine: &str) -> PlannedEngine {
        PlannedEngine::runtime(engine, engine)
    }

    #[test]
    fn single_spoken_language_is_exactly_v1_single_engine() {
        let downloaded = downloaded(&[V2, TURBO]);
        let plan = plan_multilingual(&facts("en", &["en"], &downloaded, &[], false));
        assert_eq!(
            plan,
            MultiLanguagePlan::SingleEngine {
                spoken: vec!["en".into()]
            }
        );
    }

    #[test]
    fn multi_eu_covered_by_ready_parakeet_v3_is_single_multilingual_engine() {
        let downloaded = downloaded(&[V3]);
        let plan = plan_multilingual(&facts("en", &["en", "de", "es"], &downloaded, &[], false));
        match plan {
            MultiLanguagePlan::SingleMultilingualEngine { choice, spoken } => {
                assert_eq!(
                    (choice.engine.as_str(), choice.model.as_str()),
                    ("parakeet", V3)
                );
                assert_eq!(choice.compute, ComputeTarget::Local);
                assert_eq!(spoken, ["en", "de", "es"]);
            }
            other => panic!("expected a single multilingual engine, got {other:?}"),
        }
    }

    #[test]
    fn turbo_as_the_ready_primary_is_a_single_multilingual_engine() {
        let downloaded = downloaded(&[TURBO]);
        let plan = plan_multilingual(&facts("en", &["en", "de", "es"], &downloaded, &[], false));
        match plan {
            MultiLanguagePlan::SingleMultilingualEngine { choice, .. } => {
                assert_eq!(
                    (choice.engine.as_str(), choice.model.as_str()),
                    ("whisper", TURBO)
                );
            }
            other => panic!("expected Turbo alone to be the multilingual plan, got {other:?}"),
        }
    }

    #[test]
    fn english_and_german_on_v2_plus_turbo_plan_primary_with_ready_alternate() {
        let downloaded = downloaded(&[V2, TURBO]);
        let plan = plan_multilingual(&facts("en", &["en", "de"], &downloaded, &[], false));
        match plan {
            MultiLanguagePlan::PrimaryWithAlternates {
                primary,
                alternates,
                ..
            } => {
                assert_eq!(
                    (primary.engine.as_str(), primary.model.as_str()),
                    ("parakeet", V2)
                );
                assert!(
                    alternates
                        .iter()
                        .any(|choice| choice.engine == "whisper" && choice.model == TURBO),
                    "Turbo must be the ready German alternate: {alternates:?}"
                );
                assert!(alternates
                    .iter()
                    .all(|choice| choice.compute == ComputeTarget::Local));
            }
            other => panic!("expected primary with alternates, got {other:?}"),
        }
    }

    #[test]
    fn cloud_alternates_fail_closed_when_cloud_is_not_allowed() {
        let downloaded = downloaded(&[V2]);
        let keys = ["soniox"];
        let plan = plan_multilingual(&facts("en", &["en", "de"], &downloaded, &keys, false));
        let MultiLanguagePlan::PrimaryWithAlternates { alternates, .. } = plan else {
            panic!("coverage gap should still be explicit");
        };
        assert!(!alternates
            .iter()
            .any(|choice| choice.compute == ComputeTarget::Cloud));

        let no_key = plan_multilingual(&facts("en", &["en", "de"], &downloaded, &[], true));
        let MultiLanguagePlan::PrimaryWithAlternates {
            alternates: no_key_alternates,
            ..
        } = no_key
        else {
            panic!("coverage gap should still be explicit");
        };
        assert!(!no_key_alternates
            .iter()
            .any(|choice| choice.compute == ComputeTarget::Cloud));

        let allowed = plan_multilingual(&facts("en", &["en", "de"], &downloaded, &keys, true));
        let MultiLanguagePlan::PrimaryWithAlternates { alternates, .. } = allowed else {
            panic!("coverage gap should still be explicit");
        };
        assert!(alternates
            .iter()
            .any(|choice| choice.engine == "soniox" && choice.compute == ComputeTarget::Cloud));
    }

    fn v2_turbo_plan(spoken: &[&str], language: &str) -> MultiLanguagePlan {
        let downloaded = downloaded(&[V2, TURBO]);
        plan_multilingual(&facts(language, spoken, &downloaded, &[], false))
    }

    fn rerouted(plan: &MultiLanguagePlan, text: &str) -> RerouteDecision {
        evaluate_reroute(plan, text, "en", 5_000)
    }

    #[test]
    fn short_and_long_takes_keep_the_primary() {
        let plan = v2_turbo_plan(&["en", "de"], "en");
        assert_eq!(rerouted(&plan, "der die"), RerouteDecision::Keep);
        let long = evaluate_reroute(
            &plan,
            "der die und das ist nicht eine lange aufnahme",
            "en",
            REROUTE_MAX_AUDIO_MS + 1,
        );
        assert_eq!(long, RerouteDecision::Keep);
    }

    #[test]
    fn valid_english_with_code_and_jargon_keeps_the_primary() {
        let plan = v2_turbo_plan(&["en", "de"], "en");
        let text = "please update the compiler pipeline and commit the refactor for strict types";
        assert_eq!(rerouted(&plan, text), RerouteDecision::Keep);
    }

    #[test]
    fn german_function_words_reroute_from_english_only_v2_to_turbo() {
        let plan = v2_turbo_plan(&["en", "de"], "en");
        let decision = rerouted(&plan, "der die und das ist nicht ein einfacher satz");
        let Some((target, reason, language)) = decision.reroute() else {
            panic!("expected reroute, got {decision:?}");
        };
        assert_eq!(reason, RerouteReason::LanguageMismatch);
        assert_eq!(language, "de");
        assert_eq!(
            (target.engine.as_str(), target.model.as_str()),
            ("whisper", TURBO)
        );
    }

    #[test]
    fn bengali_script_reroutes_to_a_covering_multilingual_alternate() {
        let plan = v2_turbo_plan(&["en", "bn"], "en");
        let decision = rerouted(&plan, "আমি বাংলা বলছি এবং এখন লিখছি");
        let Some((target, reason, language)) = decision.reroute() else {
            panic!("expected reroute, got {decision:?}");
        };
        assert_eq!(reason, RerouteReason::ScriptMismatch);
        assert_eq!(language, "bn");
        assert_eq!(
            (target.engine.as_str(), target.model.as_str()),
            ("whisper", TURBO)
        );
    }

    #[test]
    fn hindi_script_reroutes_to_a_covering_multilingual_alternate() {
        let plan = v2_turbo_plan(&["en", "hi"], "en");
        let decision = rerouted(&plan, "मैं हिंदी बोल रहा हूँ और लिख रहा हूँ");
        assert!(matches!(
            decision.reroute(),
            Some((_, RerouteReason::ScriptMismatch, "hi"))
        ));
    }

    #[test]
    fn japanese_and_chinese_script_without_whitespace_reroutes() {
        let japanese = v2_turbo_plan(&["en", "ja"], "en");
        assert!(matches!(
            rerouted(&japanese, "これは日本語です").reroute(),
            Some((_, RerouteReason::ScriptMismatch, "ja"))
        ));
        let chinese = v2_turbo_plan(&["en", "zh"], "en");
        assert!(matches!(
            rerouted(&chinese, "我现在在说中文").reroute(),
            Some((_, RerouteReason::ScriptMismatch, "zh"))
        ));
    }

    #[test]
    fn no_ready_alternate_keeps_the_primary() {
        let downloaded = downloaded(&[V2]);
        let plan = plan_multilingual(&facts("en", &["en", "de"], &downloaded, &[], false));
        assert_eq!(
            rerouted(&plan, "der die und das ist nicht ein einfacher satz"),
            RerouteDecision::Keep
        );
    }

    #[test]
    fn privacy_reasons_are_static_and_local_never_automatically_crosses_to_cloud() {
        assert_eq!(RerouteReason::LanguageMismatch.code(), "language_mismatch");
        assert_eq!(RerouteReason::ScriptMismatch.code(), "script_mismatch");
        let whisper = local("whisper", TURBO);
        let soniox = cloud("soniox");
        assert!(automatic_target_allowed(
            ComputeTarget::Local,
            &whisper,
            false
        ));
        assert!(!automatic_target_allowed(
            ComputeTarget::Local,
            &soniox,
            true
        ));
        assert!(!automatic_target_allowed(
            ComputeTarget::Cloud,
            &whisper,
            true
        ));
        assert!(automatic_target_allowed(
            ComputeTarget::Cloud,
            &soniox,
            true
        ));
        assert!(!automatic_target_allowed(
            ComputeTarget::Cloud,
            &soniox,
            false
        ));
        assert!(!automatic_target_allowed(
            ComputeTarget::Remote,
            &whisper,
            true
        ));
    }

    #[test]
    fn facts_language_is_normalized_before_v1_routing() {
        let base_downloaded = downloaded(&[V2, TURBO]);
        let canonical =
            plan_multilingual(&facts("en", &["en", "de"], &base_downloaded, &[], false));
        for language in ["en-US", "EN", " en "] {
            assert_eq!(
                plan_multilingual(&facts(
                    language,
                    &["en", "de"],
                    &base_downloaded,
                    &[],
                    false
                )),
                canonical,
                "{language:?} must route exactly like en"
            );
        }

        for (language, canonical_language, spoken) in
            [("bn-BD", "bn", ["bn", "en"]), ("zh-CN", "zh", ["zh", "en"])]
        {
            let turbo_downloaded = downloaded(&[TURBO]);
            assert_eq!(
                plan_multilingual(&facts(language, &spoken, &turbo_downloaded, &[], false)),
                plan_multilingual(&facts(
                    canonical_language,
                    &spoken,
                    &turbo_downloaded,
                    &[],
                    false
                )),
                "{language:?} must route exactly like {canonical_language}"
            );
        }
    }

    #[test]
    fn ordinary_english_urls_and_identifiers_do_not_reroute_to_eu_alternates() {
        let samples = [
            "I want to do the deployment tomorrow",
            "I want to do refactoring",
            "I need to do benchmarks",
            "What do I need to do?",
            "I used to do yoga every morning",
            "No, do a quick fix",
            "Do a demo, no problem",
            "I said no to a quick demo, do something else",
            "https://example.com/do/to/i",
            "foo_to_do_i",
            "I have a plan as good as no alternative",
            "if Dan is in the van",
            "please open https://example.com/do/to/i now",
            "please update foo_to_do_i now",
        ];
        for secondary in ["pl", "pt", "nl"] {
            let spoken = ["en", secondary];
            let plan = v2_turbo_plan(&spoken, "en");
            for text in samples {
                assert_eq!(
                    rerouted(&plan, text),
                    RerouteDecision::Keep,
                    "{text:?} must not reroute en/{secondary}"
                );
            }
        }
    }

    #[test]
    fn genuine_polish_portuguese_and_dutch_sentences_still_reroute() {
        for (secondary, text) in [
            ("pl", "i to nie jest dobra decyzja dla nas"),
            ("pt", "eu não vou para a escola com eles amanhã"),
            ("nl", "dat is niet goed voor ons in het huis"),
        ] {
            let spoken = ["en", secondary];
            let plan = v2_turbo_plan(&spoken, "en");
            let decision = rerouted(&plan, text);
            assert!(
                matches!(
                    decision.reroute(),
                    Some((_, RerouteReason::LanguageMismatch, language)) if language == secondary
                ),
                "expected a {secondary} reroute, got {decision:?}"
            );
        }
    }

    #[test]
    fn uncovered_function_word_ties_keep_the_primary() {
        let spoken = ["en", "de", "nl"];
        let plan = v2_turbo_plan(&spoken, "en");
        let tied = "der das ist die dat het in";
        assert_eq!(rerouted(&plan, tied), RerouteDecision::Keep);
    }

    #[test]
    fn a_small_foreign_script_island_in_english_keeps_the_primary() {
        let plan = v2_turbo_plan(&["en", "bn"], "en");
        assert_eq!(
            rerouted(&plan, "add বাংলা support to the header"),
            RerouteDecision::Keep
        );
    }

    #[test]
    fn hebrew_thai_and_tamil_scripts_reroute_when_they_dominate() {
        for (language, text) in [
            ("he", "אני מדבר עברית עכשיו"),
            ("th", "ฉันกำลังพูดภาษาไทย"),
            ("ta", "நான் தமிழ் பேசுகிறேன்"),
        ] {
            let spoken = ["en", language];
            let plan = v2_turbo_plan(&spoken, "en");
            let decision = rerouted(&plan, text);
            assert!(
                matches!(
                    decision.reroute(),
                    Some((_, RerouteReason::ScriptMismatch, found)) if found == language
                ),
                "expected a {language} script reroute, got {decision:?}"
            );
        }
    }

    #[test]
    fn undownloaded_best_local_model_is_not_an_active_primary() {
        let downloaded = downloaded(&[]);
        assert_eq!(
            plan_multilingual(&facts("en", &["en", "de"], &downloaded, &[], false)),
            MultiLanguagePlan::SingleEngine {
                spoken: vec!["en".into(), "de".into()]
            }
        );
    }

    #[test]
    fn configured_cloud_can_be_primary_when_nothing_local_is_ready() {
        let downloaded = downloaded(&[]);
        let keys = ["soniox"];
        let plan = plan_multilingual(&facts("en", &["en", "de"], &downloaded, &keys, true));
        let MultiLanguagePlan::SingleMultilingualEngine { choice, .. } = plan else {
            panic!("configured Soniox should be a ready multilingual primary: {plan:?}");
        };
        assert_eq!(choice.engine, "soniox");
        assert_eq!(choice.compute, ComputeTarget::Cloud);
    }

    #[test]
    fn deepgram_coverage_uses_the_selected_cloud_model() {
        let downloaded = downloaded(&[]);
        let keys = ["deepgram"];
        let nova2 = [("deepgram", "nova-2")];
        let plan = plan_multilingual(&facts_with_cloud_models(
            "en",
            &["en", "bn"],
            &downloaded,
            &keys,
            &nova2,
            true,
        ));
        let MultiLanguagePlan::PrimaryWithAlternates {
            primary,
            alternates,
            ..
        } = plan
        else {
            panic!("Nova 2 must not claim Bengali coverage: {plan:?}");
        };
        assert_eq!(primary.model, "nova-2");
        assert!(alternates.is_empty());

        let nova3 = [("deepgram", "nova-3")];
        let plan = plan_multilingual(&facts_with_cloud_models(
            "en",
            &["en", "bn"],
            &downloaded,
            &keys,
            &nova3,
            true,
        ));
        assert!(
            matches!(plan, MultiLanguagePlan::SingleMultilingualEngine { ref choice, .. }
                if choice.engine == "deepgram" && choice.model == "nova-3"),
            "Nova 3 should cover English and Bengali: {plan:?}"
        );
    }

    #[test]
    fn deepgram_nova2_is_not_a_primary_for_a_nova3_only_language() {
        let downloaded = downloaded(&[]);
        let keys = ["deepgram"];
        let nova2 = [("deepgram", "nova-2")];
        assert_eq!(
            plan_multilingual(&facts_with_cloud_models(
                "bn",
                &["bn", "en"],
                &downloaded,
                &keys,
                &nova2,
                true,
            )),
            MultiLanguagePlan::SingleEngine {
                spoken: vec!["bn".into(), "en".into()]
            },
            "Nova 2 must not inherit Nova 3's Bengali coverage"
        );
    }

    #[test]
    fn deepgram_nova2_is_not_an_alternate_for_a_nova3_only_language() {
        let v2_downloaded = downloaded(&[V2]);
        let keys = ["deepgram"];
        let nova2 = [("deepgram", "nova-2")];
        let plan = plan_multilingual(&facts_with_cloud_models(
            "en",
            &["en", "bn"],
            &v2_downloaded,
            &keys,
            &nova2,
            true,
        ));
        let MultiLanguagePlan::PrimaryWithAlternates { alternates, .. } = plan else {
            panic!("English-only V2 should remain the primary: {plan:?}");
        };
        assert!(
            alternates.iter().all(|engine| engine.engine != "deepgram"),
            "Nova 2 must not be offered for Bengali: {alternates:?}"
        );

        let nova3 = [("deepgram", "nova-3")];
        let plan = plan_multilingual(&facts_with_cloud_models(
            "en",
            &["en", "bn"],
            &v2_downloaded,
            &keys,
            &nova3,
            true,
        ));
        let MultiLanguagePlan::PrimaryWithAlternates { alternates, .. } = plan else {
            panic!("English-only V2 should remain the primary: {plan:?}");
        };
        assert!(
            alternates
                .iter()
                .any(|engine| engine.engine == "deepgram" && engine.model == "nova-3"),
            "Nova 3 should be a Bengali alternate: {alternates:?}"
        );
    }

    #[test]
    fn engine_covers_all_uses_the_concrete_cloud_model() {
        let spoken = vec!["en".to_owned(), "bn".to_owned()];
        assert!(!engine_covers_all(
            "deepgram",
            "deepgram",
            Some("nova-2"),
            &spoken
        ));
        assert!(engine_covers_all(
            "deepgram",
            "deepgram",
            Some("nova-3"),
            &spoken
        ));
    }

    #[test]
    fn same_engine_normalizes_cloud_successor_models() {
        assert!(same_engine(
            &PlannedEngine::runtime("soniox", "stt-async-v5"),
            &PlannedEngine::runtime("soniox", "stt-async-v6")
        ));
        assert!(!same_engine(
            &PlannedEngine::runtime("deepgram", "nova-2"),
            &PlannedEngine::runtime("deepgram", "nova-3")
        ));
    }
}
