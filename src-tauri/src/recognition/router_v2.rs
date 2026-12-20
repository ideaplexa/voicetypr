//! Router v2 multilingual planning and conservative mismatch detection.
//!
//! Pure: no I/O, no AppHandle, no transcription text in any returned reason.
//! The planner stays deliberately narrow: it reasons only over the languages
//! the user explicitly declared, and reroute candidates must already be ready.

use super::router::{route, Choice, Evidence, Facts, Reason};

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

fn compute_target(engine: &str) -> ComputeTarget {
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

fn covers(engine: &str, model: &str, language: &str) -> bool {
    let language = language_base(language);
    crate::menu::languages::supported(model, engine, None)
        .iter()
        .any(|(code, _)| code == &language)
}

fn covers_all(engine: &PlannedEngine, spoken: &[String]) -> bool {
    spoken
        .iter()
        .all(|language| covers(&engine.engine, &engine.model, language))
}

/// Cheap pre-check used by the stop path: when the primary already covers
/// every declared language the plan can only be `SingleMultilingualEngine`,
/// so no model-inventory I/O is needed to discover that there is no reroute.
pub(crate) fn engine_covers_all(engine: &str, model: &str, spoken: &[String]) -> bool {
    spoken
        .iter()
        .all(|language| covers(engine, model, language))
}

fn automatic_choice(choice: &Choice) -> bool {
    !matches!(
        choice.reason,
        Reason::TooSlowHere | Reason::NotRecommendedForAccuracy
    )
}

fn same_engine(a: &PlannedEngine, b: &PlannedEngine) -> bool {
    a.engine == b.engine && a.model == b.model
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
    let primary_spoken = [facts.language];
    let primary_facts = Facts {
        machine: facts.machine,
        language: facts.language,
        spoken: &primary_spoken,
        downloaded: facts.downloaded,
        cloud_keys: facts.cloud_keys,
        cloud_allowed: facts.cloud_allowed,
    };
    let ranked = route(&primary_facts);
    let Some(primary) = ranked.ready.or(ranked.best) else {
        return MultiLanguagePlan::SingleEngine { spoken };
    };
    let primary = PlannedEngine::from_choice(primary);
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
    if covers_all(&primary, &spoken) {
        return MultiLanguagePlan::SingleMultilingualEngine {
            choice: primary,
            spoken,
        };
    }

    let mut alternates: Vec<PlannedEngine> = Vec::new();
    for language in spoken
        .iter()
        .filter(|language| !covers(&primary.engine, &primary.model, language))
    {
        let language_facts = Facts {
            machine: facts.machine,
            language,
            spoken: facts.spoken,
            downloaded: facts.downloaded,
            cloud_keys: facts.cloud_keys,
            cloud_allowed: facts.cloud_allowed,
        };
        let ranked = route(&language_facts);
        if let Some(choice) = ranked.ready.filter(automatic_choice) {
            let planned = PlannedEngine::from_choice(choice);
            if facts.downloaded.contains(&planned.model)
                && !same_engine(&planned, &primary)
                && !alternates.iter().any(|alt| same_engine(alt, &planned))
            {
                alternates.push(planned);
            }
        }
        for choice in ranked
            .others
            .iter()
            .filter(|choice| compute_target(choice.engine) == ComputeTarget::Cloud)
            .filter(|choice| automatic_choice(choice))
        {
            let planned = PlannedEngine::from_choice(*choice);
            if !same_engine(&planned, &primary)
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
    Arabic,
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
        '\u{0600}'..='\u{06ff}'
        | '\u{0750}'..='\u{077f}'
        | '\u{0870}'..='\u{08ff}'
        | '\u{fb50}'..='\u{fdff}'
        | '\u{fe70}'..='\u{feff}' => Some(ScriptFamily::Arabic),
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
        if count < 2 {
            continue;
        }
        let language = match family {
            ScriptFamily::Bengali => sole_spoken(spoken, &["bn"]),
            ScriptFamily::Devanagari => sole_spoken(spoken, &["hi", "mr", "ne", "sa"]),
            ScriptFamily::Arabic => sole_spoken(spoken, &["ur", "ar", "fa", "ps"]),
            ScriptFamily::Kana => sole_spoken(spoken, &["ja"]),
            ScriptFamily::Han => {
                let zh = spoken.iter().any(|code| code == "zh");
                let ja = spoken.iter().any(|code| code == "ja");
                match (zh, ja) {
                    (true, false) => Some("zh".to_owned()),
                    (false, true) => Some("ja".to_owned()),
                    _ => None,
                }
            }
            ScriptFamily::Hangul => sole_spoken(spoken, &["ko"]),
            ScriptFamily::Cyrillic => {
                sole_spoken(spoken, &["ru", "uk", "bg", "sr", "mk", "kk", "mn", "be"])
            }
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
        .find(|alternate| covers(&alternate.engine, &alternate.model, language))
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

    let uncovered = |language: &str| !covers(&primary.engine, &primary.model, language);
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

    let scores = transcript_text::guard::distinct_function_word_scores(primary_transcript);
    let mut best: Option<(String, usize)> = None;
    for (language, score) in scores {
        if score < MIN_FUNCTION_WORD_HITS
            || !spoken.iter().any(|declared| declared == language)
            || !uncovered(language)
        {
            continue;
        }
        if best
            .as_ref()
            .is_none_or(|(_, best_score)| score > *best_score)
        {
            best = Some((language.to_owned(), score));
        }
    }
    if let Some((language, _)) = best {
        if let Some((target, reason)) = reroute_to(alternates, &language) {
            return RerouteDecision::Reroute {
                target: target.clone(),
                reason,
                language,
            };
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
        Facts {
            machine: Machine::MacAppleSilicon,
            language,
            spoken,
            downloaded,
            cloud_keys,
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
}
