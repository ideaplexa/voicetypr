use super::types::{compute_target, ComputeTarget, MultiLanguagePlan, PlannedEngine};
use crate::cloud_stt::CloudProvider;
use crate::recognition::router::{route, Choice, Facts, Reason};

pub(super) fn language_base(code: &str) -> String {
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

pub(super) fn covers_planned(engine: &PlannedEngine, language: &str) -> bool {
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

pub(super) fn same_engine(a: &PlannedEngine, b: &PlannedEngine) -> bool {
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
