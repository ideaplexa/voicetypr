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
        machine: Machine::MacAppleSilicon { high_memory: true },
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
    // Auto-planning prefers the active Turbo download, which covers both.
    let auto = plan_multilingual(&facts("en", &["en", "de"], &downloaded, &[], false));
    assert!(
        matches!(
            auto,
            MultiLanguagePlan::SingleMultilingualEngine { ref choice, .. }
                if choice.engine == "whisper" && choice.model == TURBO
        ),
        "expected Turbo alone, got {auto:?}"
    );
    // An already-selected retired V2 still keeps its ready German alternate.
    let plan = plan_multilingual_for_primary(
        &facts("en", &["en", "de"], &downloaded, &[], false),
        local("parakeet", V2),
    );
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

#[test]
fn local_compute_never_automatically_crosses_to_cloud() {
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
    let canonical = plan_multilingual(&facts("en", &["en", "de"], &base_downloaded, &[], false));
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
    // A saved Nova 2 selection now runs its successor Nova 3, which covers Bengali.
    assert!(
        matches!(plan, MultiLanguagePlan::SingleMultilingualEngine { ref choice, .. }
            if choice.engine == "deepgram" && choice.model == "nova-3"),
        "Nova 2 resolves to Nova 3 and covers English and Bengali: {plan:?}"
    );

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
fn same_engine_normalizes_cloud_successor_models() {
    assert!(same_engine(
        &PlannedEngine::runtime("soniox", "stt-async-v5"),
        &PlannedEngine::runtime("soniox", "stt-async-v6")
    ));
    assert!(same_engine(
        &PlannedEngine::runtime("deepgram", "nova-2"),
        &PlannedEngine::runtime("deepgram", "nova-3")
    ));
    assert!(!same_engine(
        &PlannedEngine::runtime("deepgram", "nova-3"),
        &PlannedEngine::runtime("deepgram", "nova-3-general")
    ));
}
