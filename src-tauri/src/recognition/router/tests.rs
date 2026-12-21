use std::collections::BTreeSet;

use super::catalog::{speaks, todays_order};
use super::measurements::{
    APPLE_SILICON_MEASURED, FLEURS, FLEURS_100_ULTRA, FLEURS_EN_V2, FLEURS_ULTRA, LONG_TAKES,
    LONG_TAKE_LOSS, TURBO, ULTRA, V2, V3, WHISPER,
};
use super::routing::{language_download_choice, route, LanguageDownload};
use super::test_support::{best, route_for, route_spoken, WINDOWS_CPU};
use super::types::{Evidence, Facts, Gpu, Machine, Reason};
use crate::whisper::manager::MULTILINGUAL_SMALL;

#[test]
fn t13_each_platform_catalog_has_a_single_model_covering_the_whole_picker() {
    let all: Vec<_> = crate::whisper::languages::SUPPORTED_LANGUAGES
        .keys()
        .copied()
        .collect();
    for machine in [
        Machine::MacAppleSilicon,
        Machine::MacIntel,
        Machine::WindowsX64 {
            gpu: Gpu::None,
            parakeet_cpu: true,
        },
        Machine::WindowsX64 {
            gpu: Gpu::None,
            parakeet_cpu: false,
        },
        Machine::WindowsX64 {
            gpu: Gpu::Usable,
            parakeet_cpu: true,
        },
    ] {
        let catalog = todays_order(machine);
        assert!(
            catalog
                .iter()
                .any(|(engine, model)| all.iter().all(|language| speaks(engine, model, language))),
            "No single catalog model covers the picker on {machine:?}"
        );
    }
    let route = route_for(WINDOWS_CPU, "tr", &[], &[]);
    assert_eq!(
        route.best.map(|choice| choice.model),
        Some(MULTILINGUAL_SMALL)
    );
    assert_eq!(
        language_download_choice(&route, "tr"),
        LanguageDownload::Model(route.best.unwrap())
    );
}
#[test]
fn apple_silicon_follows_the_real_speech_measurements() {
    let mac = Machine::MacAppleSilicon;
    assert_eq!(
        best(mac, "en"),
        (
            V2,
            Reason::AsAccurateAndFaster,
            Evidence::Measured(FLEURS_EN_V2)
        )
    );
    for (language, source) in [
        ("de", FLEURS_ULTRA),
        ("es", FLEURS_ULTRA),
        ("fr", FLEURS_100_ULTRA),
        ("it", FLEURS_100_ULTRA),
        ("pt", FLEURS_100_ULTRA),
    ] {
        assert_eq!(
            best(mac, language),
            (
                ULTRA,
                Reason::AsAccurateAndFaster,
                Evidence::Measured(source)
            ),
            "{language}"
        );
    }
    // English: Ultra is lower than Turbo in only 2.5% of resamples.
    assert_ne!(best(mac, "en").0, ULTRA);
    for language in ["de", "es", "fr", "it", "pt"] {
        let r = route_for(mac, language, &[], &[]);
        let others: Vec<_> = r.others.iter().map(|c| c.model).collect();
        assert!(
            others.contains(&V3) && others.contains(&TURBO),
            "{language}"
        );
        // With V3 and Turbo downloaded, the long-take rule still runs V3 now.
        let r = route_for(mac, language, &[V3, TURBO], &[]);
        assert_eq!(r.ready.unwrap().model, V3, "{language}");
    }
}

#[test]
fn ultra_is_a_new_choice_only_and_a_downloaded_model_still_runs_now() {
    for language in ["de", "es", "fr", "it", "pt"] {
        let r = route_for(Machine::MacAppleSilicon, language, &[V3], &[]);
        assert_eq!(r.best.unwrap().model, ULTRA, "{language}");
        let ready = r.ready.unwrap();
        assert_eq!(
            (ready.model, ready.reason),
            (V3, Reason::AlreadyDownloaded),
            "{language}"
        );
    }
    // Swedish has no Ultra measurement.
    assert_ne!(best(Machine::MacAppleSilicon, "sv").0, ULTRA);
    // Windows has no Ultra rows yet.
    let windows = Machine::WindowsX64 {
        gpu: Gpu::None,
        parakeet_cpu: true,
    };
    assert_ne!(best(windows, "de").0, ULTRA);
}

#[test]
fn ultra_takes_v3s_place_behind_turbo_and_v2_in_english_dutch_and_polish() {
    let mac = Machine::MacAppleSilicon;
    let r = route_spoken(mac, "en", &["en"], &[], &[]);
    let b = r.best.unwrap();
    assert_eq!(
        (b.model, b.reason, b.evidence),
        (
            V2,
            Reason::AsAccurateAndFaster,
            Evidence::Measured(FLEURS_EN_V2)
        )
    );
    let others: Vec<_> = r.others.iter().map(|c| c.model).collect();
    assert_eq!(others[..3], [TURBO, ULTRA, V3]);
    let multilingual_english = route_spoken(mac, "en", &["en", "de"], &[], &[]);
    for (language, r, ahead) in [
        ("en", multilingual_english, &[V2, TURBO, V3][..]),
        ("nl", route_for(mac, "nl", &[], &[]), &[TURBO, V3]),
        ("pl", route_for(mac, "pl", &[], &[]), &[TURBO, V3]),
    ] {
        let b = r.best.unwrap();
        assert_eq!(
            (b.model, b.reason),
            (ULTRA, Reason::KeepsLongDictations),
            "{language}"
        );
        let others: Vec<_> = r.others.iter().map(|c| c.model).collect();
        assert_eq!(others[..ahead.len()], *ahead, "{language}");
    }
    for (language, spoken) in [("en", &["en", "de"][..]), ("nl", &["nl"]), ("pl", &["pl"])] {
        let r = route_spoken(mac, language, spoken, &[V3], &[]);
        assert_eq!(r.best.unwrap().model, ULTRA, "{language}");
        let ready = r.ready.unwrap();
        assert_eq!(
            (ready.model, ready.reason),
            (V3, Reason::AlreadyDownloaded),
            "{language}"
        );
    }
}

#[test]
fn an_engine_that_loses_long_takes_is_never_chosen_over_one_that_does_not() {
    for language in ["nl", "pl"] {
        let r = route_for(Machine::MacAppleSilicon, language, &[], &[]);
        let b = r.best.unwrap();
        assert_eq!(
            (b.model, b.reason, b.evidence),
            (
                ULTRA,
                Reason::KeepsLongDictations,
                Evidence::Measured(LONG_TAKES)
            )
        );
        let turbo = r.others.iter().find(|c| c.model == TURBO).unwrap();
        assert_eq!(
            (turbo.reason, turbo.evidence),
            (Reason::MoreAccurateOnShortTakes, Evidence::Measured(FLEURS))
        );
    }
    let machines = [
        Machine::MacAppleSilicon,
        Machine::MacIntel,
        Machine::WindowsX64 {
            gpu: Gpu::Usable,
            parakeet_cpu: true,
        },
        Machine::WindowsX64 {
            gpu: Gpu::None,
            parakeet_cpu: false,
        },
    ];
    for machine in machines {
        for (code, _) in crate::menu::languages::supported(TURBO, "whisper", None) {
            let r = route_for(machine, &code, &[], &[]);
            let Some(b) = r.best else { continue };
            if LONG_TAKE_LOSS.contains(&b.engine) {
                assert!(
                    r.others.iter().all(|c| LONG_TAKE_LOSS.contains(&c.engine)),
                    "{machine:?} {code}: {} chosen over an engine without the loss",
                    b.model
                );
            }
        }
    }
}

#[test]
fn english_only_models_are_chosen_only_for_someone_who_speaks_only_english() {
    let r = route_spoken(Machine::MacAppleSilicon, "en", &["en", "de"], &[V2], &[]);
    let b = r.best.unwrap();
    assert_eq!((b.model, b.reason), (ULTRA, Reason::KeepsLongDictations));
    assert!(
        r.ready.is_none(),
        "V2 alone never runs for someone who also speaks German"
    );
    let windows = Machine::WindowsX64 {
        gpu: Gpu::Usable,
        parakeet_cpu: false,
    };
    let r = route_spoken(windows, "en", &["en", "fr"], &[], &[]);
    assert_eq!(r.best.unwrap().model, TURBO);
}

#[test]
fn an_unmeasured_language_keeps_todays_choice() {
    assert_eq!(
        best(Machine::MacAppleSilicon, "sv"),
        (V3, Reason::TodaysChoice, Evidence::Unproven)
    );
    // Nemotron speaks Japanese and today's order puts it first; unmeasured, so it stays.
    assert_eq!(best(Machine::MacAppleSilicon, "ja").2, Evidence::Unproven);
}

#[test]
fn a_language_no_parakeet_speaks_gets_turbo_never_large_v3() {
    assert_eq!(
        best(Machine::MacAppleSilicon, "th"),
        (TURBO, Reason::OnlyOption, Evidence::OnlyOption)
    );
}

#[test]
fn large_v3_and_nemotron_are_never_the_best_on_a_measured_language() {
    for (language, ..) in APPLE_SILICON_MEASURED {
        let model = best(Machine::MacAppleSilicon, language).0;
        assert!(
            model != "large-v3" && model != "nemotron-multilingual-1120ms",
            "{language}"
        );
    }
}

#[test]
fn without_the_best_model_downloaded_the_best_downloaded_one_runs_now() {
    let r = route_for(Machine::MacAppleSilicon, "en", &[V3, TURBO], &[]);
    assert_eq!(r.best.unwrap().model, V2);
    let ready = r.ready.unwrap();
    assert_eq!(
        (ready.model, ready.reason),
        (V3, Reason::AlreadyDownloaded),
        "the long-take rule holds for what runs now"
    );
    let turbo_only = route_for(Machine::MacAppleSilicon, "en", &[TURBO], &[]);
    assert_eq!(turbo_only.ready.unwrap().model, TURBO);
    assert!(route_for(Machine::MacAppleSilicon, "en", &[], &[])
        .ready
        .is_none());
    let only_v2 = route_for(Machine::MacAppleSilicon, "de", &[V2], &[]);
    assert!(
        only_v2.ready.is_none(),
        "an English-only model never runs German"
    );
}

#[test]
fn cloud_is_offered_only_when_allowed_and_never_becomes_the_default() {
    let r = route_for(Machine::MacAppleSilicon, "de", &[], &["deepgram", "soniox"]);
    assert_eq!(r.best.unwrap().engine, "parakeet");
    let cloud: Vec<_> = r
        .others
        .iter()
        .filter(|c| !matches!(c.engine, "parakeet" | "whisper"))
        .map(|c| c.engine)
        .collect();
    assert_eq!(cloud, ["soniox", "deepgram"]);
    assert!(
        r.ready.is_none(),
        "a cloud key alone never runs as the default"
    );

    let downloaded = BTreeSet::new();
    let not_allowed = route(&Facts {
        machine: Machine::MacAppleSilicon,
        language: "de",
        spoken: &["de"],
        downloaded: &downloaded,
        cloud_keys: &["soniox"],
        cloud_models: &[],
        cloud_allowed: false,
    });
    assert!(not_allowed.others.iter().all(|c| c.engine != "soniox"));
    assert!(not_allowed.ready.is_none());
}

#[test]
fn windows_and_intel_keep_todays_order_until_measured() {
    let gpu = Machine::WindowsX64 {
        gpu: Gpu::Usable,
        parakeet_cpu: false,
    };
    assert_eq!(
        best(gpu, "de"),
        (TURBO, Reason::TodaysChoice, Evidence::Unproven)
    );
    let cpu_parakeet = Machine::WindowsX64 {
        gpu: Gpu::None,
        parakeet_cpu: true,
    };
    assert_eq!(
        best(cpu_parakeet, "sv"),
        (V3, Reason::TodaysChoice, Evidence::Unproven)
    );
    assert_eq!(best(Machine::MacIntel, "en").0, TURBO);
}
#[test]
fn unmeasured_parakeet_order_matches_todays_auto_select() {
    let statuses = crate::parakeet::models::AVAILABLE_MODELS
        .iter()
        .map(|m| crate::parakeet::ParakeetModelStatus {
            name: m.id.to_string(),
            display_name: String::new(),
            size: m.estimated_size,
            url: String::new(),
            sha256: String::new(),
            downloaded: true,
            speed_score: m.speed_score,
            accuracy_score: m.accuracy_score,
            recommended: m.recommended,
            engine: "parakeet".to_string(),
            supported_languages: Vec::new(),
            runtime: String::new(),
            update_size: None,
        })
        .collect();
    let today = crate::recognition::model_selection::pick_best_parakeet_model(statuses).unwrap();
    assert_eq!(todays_order(Machine::MacAppleSilicon)[0].1, today);
}

#[test]
fn the_whisper_ranking_fields_match_the_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let catalog =
        crate::whisper::manager::WhisperManager::new(dir.path().to_path_buf()).get_models_status();
    assert_eq!(
        catalog.len() - usize::from(catalog.contains_key(MULTILINGUAL_SMALL)),
        WHISPER.len()
    );
    for (name, recommended, speed, accuracy, size) in WHISPER {
        let info = &catalog[*name];
        assert_eq!(
            (
                info.recommended,
                info.speed_score,
                info.accuracy_score,
                info.size
            ),
            (*recommended, *speed, *accuracy, *size),
            "{name}"
        );
    }
}
