use std::collections::BTreeSet;

use super::super::whisper_small_wer::FLEURS as WHISPER_FLEURS;
use super::catalog::{speaks, todays_order};
use super::measurements::{
    LARGE_V3, LONG_TAKES, TURBO, ULTRA, V3, WINDOWS_LAPTOP, WINDOWS_LAPTOP_AND_VOIC_40,
};
use super::routing::{language_download_choice, recommendation, route, LanguageDownload};
use super::test_support::{best, route_for, route_spoken, WINDOWS_CPU, WINDOWS_GPU};
use super::types::{Choice, Evidence, Facts, Gpu, Machine, Reason};
use crate::whisper::manager::MULTILINGUAL_SMALL;

#[test]
fn moi_1533_t2_windows_cpu_recommends_small_for_eligible_languages() {
    for language in ["ja", "tr", "ko", "zh"] {
        let r = route_for(WINDOWS_CPU, language, &["small"], &[]);
        assert_eq!(
            r.best.map(|choice| choice.model),
            Some("small"),
            "{language}"
        );
        assert_eq!(
            r.ready.map(|choice| choice.model),
            Some("small"),
            "{language}"
        );
    }
}

#[test]
fn moi_1533_t3_windows_cpu_lists_small_without_recommending_it_above_cutoff() {
    for language in ["ar", "hi", "bn", "sq"] {
        let r = route_for(WINDOWS_CPU, language, &["small"], &[]);
        assert_eq!((r.best, r.ready), (None, None), "{language}");
        assert!(
            r.others
                .iter()
                .any(|c| c.model == "small" && c.reason == Reason::NotRecommendedForAccuracy),
            "{language}"
        );
    }
}

#[test]
fn moi_1533_t4_windows_cpu_prefers_ultra_with_small_also_available() {
    for language in ["de", "pl"] {
        let r = route_for(WINDOWS_CPU, language, &[V3, "small"], &[]);
        assert_eq!(r.best.map(|choice| choice.model), Some(ULTRA), "{language}");
        assert_eq!(r.ready.map(|choice| choice.model), Some(V3), "{language}");
        assert!(r.others.iter().any(|c| c.model == "small"), "{language}");
        assert!(recommendation(&Facts {
            machine: WINDOWS_CPU,
            language,
            spoken: &[language, "ja"],
            downloaded: &BTreeSet::new(),
            cloud_keys: &[],
            cloud_models: &[],
            cloud_allowed: false,
        })
        .is_none());
    }
}

#[test]
fn moi_1533_t5_windows_gpu_keeps_turbo_for_turkish() {
    let r = route_for(WINDOWS_GPU, "tr", &["small", TURBO, LARGE_V3], &[]);
    assert_eq!(r.best.map(|choice| choice.model), Some(TURBO));
    assert_eq!(r.ready.map(|choice| choice.model), Some(TURBO));
}

#[test]
fn moi_1533_t6_windows_cpu_never_chooses_turbo_or_large_v3() {
    for (language, _) in crate::menu::languages::supported(TURBO, "whisper", None) {
        let r = route_for(WINDOWS_CPU, &language, &["small", TURBO, LARGE_V3], &[]);
        for choice in [r.best, r.ready].into_iter().flatten() {
            assert!(!matches!(choice.model, TURBO | LARGE_V3), "{language}");
        }
    }
}

#[test]
fn moi_1533_t8_wer_data_names_every_picker_language_once() {
    let picker: BTreeSet<_> = crate::menu::languages::supported(TURBO, "whisper", None)
        .into_iter()
        .map(|(code, _)| code)
        .collect();
    let rows: BTreeSet<_> = WHISPER_FLEURS
        .iter()
        .map(|(code, ..)| code.to_string())
        .collect();
    assert_eq!(rows.len(), WHISPER_FLEURS.len(), "no duplicate WER rows");
    assert_eq!(rows, picker);
}

#[test]
fn small_cutoff_uses_measured_margin() {
    let windows_without_parakeet = Machine::WindowsX64 {
        gpu: Gpu::None,
        parakeet_cpu: false,
    };
    let romanian = route_for(windows_without_parakeet, "ro", &[MULTILINGUAL_SMALL], &[]);
    assert_eq!((romanian.best, romanian.ready), (None, None));
    assert!(romanian.others.iter().any(|choice| {
        choice.model == MULTILINGUAL_SMALL && !choice.reason.allows_automatic_choice()
    }));
    for language in ["ja", "tr", "zh"] {
        let route = route_for(WINDOWS_CPU, language, &[MULTILINGUAL_SMALL], &[]);
        assert_eq!(
            route.best.map(|choice| choice.model),
            Some(MULTILINGUAL_SMALL),
            "{language}"
        );
        assert_eq!(
            route.ready.map(|choice| choice.model),
            Some(MULTILINGUAL_SMALL),
            "{language}"
        );
    }
    assert!(recommendation(&Facts {
        machine: WINDOWS_CPU,
        language: "tr",
        spoken: &["tr", "no"],
        downloaded: &BTreeSet::new(),
        cloud_keys: &[],
        cloud_models: &[],
        cloud_allowed: false,
    })
    .is_none());
}

#[test]
fn catalog_coverage_preserves_explicit_downloads_after_small_margin() {
    let catalog = todays_order(WINDOWS_CPU);
    for (language, _) in crate::menu::languages::supported(TURBO, "whisper", None) {
        assert!(
            catalog
                .iter()
                .any(|(engine, model)| speaks(engine, model, &language)),
            "{language}"
        );
    }
    for language in ["no", "th", "tl", "vi"] {
        let route = route_for(WINDOWS_CPU, language, &[MULTILINGUAL_SMALL, TURBO], &[]);
        assert_eq!((route.best, route.ready), (None, None), "{language}");
        assert!(
            route
                .others
                .iter()
                .any(|choice| choice.model == MULTILINGUAL_SMALL),
            "{language}"
        );
        assert!(
            matches!(
                language_download_choice(&route, language),
                LanguageDownload::Model(Choice {
                    model: TURBO,
                    reason: Reason::TooSlowHere,
                    ..
                })
            ),
            "{language}"
        );
    }
    for language in ["fi", "ro"] {
        let route = route_for(WINDOWS_CPU, language, &[V3, MULTILINGUAL_SMALL], &[]);
        assert_eq!(
            route.best.map(|choice| choice.model),
            Some(ULTRA),
            "{language}"
        );
    }
}

#[test]
fn moi_1533_t9_no_recommendation_line_for_small_above_cutoff() {
    let downloaded = BTreeSet::from(["small".to_string()]);
    for language in ["ar", "hi", "bn"] {
        let facts = Facts {
            machine: WINDOWS_CPU,
            language,
            spoken: &[language],
            downloaded: &downloaded,
            cloud_keys: &[],
            cloud_models: &[],
            cloud_allowed: false,
        };
        let rec = recommendation(&facts);
        if language == "bn" {
            // Whisper small is never recommended for Bangla; offline TinyASR pack wins.
            assert!(
                matches!(
                    rec,
                    Some(Choice {
                        engine: "tinyasr",
                        model: "bn",
                        ..
                    })
                ),
                "expected offline TinyASR bn pack for Bangla, got {rec:?}"
            );
        } else {
            assert!(rec.is_none(), "{language}");
        }
        assert!(
            route(&facts).others.iter().any(|c| c.model == "small"),
            "{language}"
        );
    }
}

#[test]
fn moi_1533_t10_t11_t12_language_download_offers_follow_the_windows_cpu_policy() {
    for language in ["ar", "hi"] {
        let r = route_for(WINDOWS_CPU, language, &[TURBO], &[]);
        assert!(r.ready.is_none(), "{language}");
        assert!(
            matches!(
                language_download_choice(&r, language),
                LanguageDownload::Model(Choice {
                    model: TURBO,
                    reason: Reason::TooSlowHere,
                    ..
                })
            ),
            "{language}"
        );
    }
    let german = route_for(WINDOWS_CPU, "de", &[], &[]);
    assert!(matches!(
        language_download_choice(&german, "de"),
        LanguageDownload::Model(Choice { model: ULTRA, .. })
    ));
    // Languages covered by an offline TinyASR pack recommend that pack instead of Cloud.
    for (language, expected_pack) in [("bn", "bn"), ("sq", "ro-sq")] {
        let r = route_for(WINDOWS_CPU, language, &[], &[]);
        assert!(
            matches!(
                language_download_choice(&r, language),
                LanguageDownload::Model(Choice {
                    engine: "tinyasr",
                    model,
                    ..
                }) if model == expected_pack
            ),
            "expected offline TinyASR pack {expected_pack} for {language}, got {:?}",
            language_download_choice(&r, language)
        );
    }
    // Languages with neither viable Whisper/Parakeet nor an offline TinyASR pack still suggest Cloud.
    for language in ["sw", "bo"] {
        let r = route_for(WINDOWS_CPU, language, &[], &[]);
        assert_eq!(
            language_download_choice(&r, language),
            LanguageDownload::Cloud,
            "{language}"
        );
    }
    for machine in [Machine::MacAppleSilicon, Machine::MacIntel, WINDOWS_GPU] {
        for language in ["ar", "hi", "bn"] {
            let r = route_for(machine, language, &[], &[]);
            assert!(
                matches!(language_download_choice(&r, language), LanguageDownload::Model(choice) if choice.reason != Reason::TooSlowHere),
                "{machine:?} {language}"
            );
        }
    }
}

#[test]
fn whisper_slower_than_real_time_on_a_windows_cpu_is_listed_but_never_chosen_or_run() {
    let cpu_only = Machine::WindowsX64 {
        gpu: Gpu::None,
        parakeet_cpu: false,
    };
    for machine in [WINDOWS_CPU, cpu_only] {
        for language in ["en", "de", "ja"] {
            let r = route_for(machine, language, &[TURBO, LARGE_V3], &[]);
            assert!(
                r.best.is_none_or(|b| !matches!(b.model, TURBO | LARGE_V3)),
                "{machine:?} {language}"
            );
            assert!(
                r.ready.is_none(),
                "{machine:?} {language}: nothing downloaded keeps up"
            );
            let slow = r.others.iter().find(|c| c.model == TURBO).unwrap();
            assert_eq!(
                (slow.reason, slow.evidence),
                (Reason::TooSlowHere, Evidence::Measured(WINDOWS_LAPTOP))
            );
        }
    }
    assert_eq!(
        route_for(cpu_only, "en", &["base.en", LARGE_V3], &[])
            .ready
            .unwrap()
            .model,
        "base.en"
    );
}

#[test]
fn on_windows_parakeet_on_the_cpu_wins_and_turbo_on_a_proven_gpu_is_the_short_take_option() {
    for language in ["de", "es", "pl"] {
        assert_eq!(
            best(WINDOWS_CPU, language),
            (ULTRA, Reason::TodaysChoice, Evidence::Unproven),
            "{language}"
        );
    }
    // Base (English) keeps up on the CPU too, but it is Whisper, which the
    // long-take rule ranks below Parakeet, and it can't do German.
    for (spoken, reason, evidence) in [
        (
            &["en"][..],
            Reason::KeepsLongDictations,
            Evidence::Measured(LONG_TAKES),
        ),
        (
            &["en", "de"][..],
            Reason::CoversAllYourLanguages,
            Evidence::OnlyOption,
        ),
    ] {
        for downloaded in [&["base.en"][..], &["base.en", V3][..]] {
            let r = route_spoken(WINDOWS_CPU, "en", spoken, downloaded, &[]);
            let b = r.best.unwrap();
            assert_eq!(
                (b.model, b.reason, b.evidence),
                (ULTRA, reason, evidence),
                "{spoken:?}"
            );
            if downloaded.contains(&V3) {
                let ready = r.ready.unwrap();
                assert_eq!(
                    (ready.model, ready.reason),
                    (V3, Reason::AlreadyDownloaded),
                    "{spoken:?}"
                );
            }
        }
    }
    // Ultra leads V3 only where it was measured on Windows, and only those
    // rows cite VOIC-40.
    for (language, parakeet, source) in [
        ("en", ULTRA, WINDOWS_LAPTOP_AND_VOIC_40),
        ("de", V3, WINDOWS_LAPTOP),
        ("es", V3, WINDOWS_LAPTOP),
        ("pl", ULTRA, WINDOWS_LAPTOP_AND_VOIC_40),
    ] {
        let r = route_for(WINDOWS_GPU, language, &[TURBO], &[]);
        let b = r.best.unwrap();
        assert_eq!(
            (b.model, b.reason),
            (parakeet, Reason::KeepsLongDictations),
            "{language}"
        );
        let turbo = r.others.iter().find(|c| c.model == TURBO).unwrap();
        assert_eq!(
            (turbo.reason, turbo.evidence),
            (Reason::MoreAccurateOnShortTakes, Evidence::Measured(source)),
            "{language}"
        );
        assert_eq!(
            r.ready.unwrap().model,
            TURBO,
            "{language}: downloaded and keeps up"
        );
    }
}
