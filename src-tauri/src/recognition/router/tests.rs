use std::collections::BTreeSet;

use super::catalog::{speaks, todays_order};
use super::measurements::{
    APPLE_SILICON_BAKE_OFF, APPLE_SILICON_MEASURED, COHERE_2B, COHERE_HELD_OUT, FLEURS,
    FLEURS_100_ULTRA, FLEURS_ULTRA, LONG_TAKES, LONG_TAKE_LOSS, NANO_8BIT, TURBO, ULTRA, V2, V3,
    WHISPER,
};
use super::routing::{language_download_choice, recommendation, route, LanguageDownload};
use super::test_support::{best, route_for, route_spoken, MAC, WINDOWS_CPU, WINDOWS_GPU};
use super::types::{Evidence, Facts, Gpu, Machine, Reason, Recommendation};
use crate::whisper::manager::MULTILINGUAL_SMALL;

#[test]
fn t13_each_platform_catalog_has_a_single_model_covering_the_whole_picker() {
    let all: Vec<_> = crate::whisper::languages::SUPPORTED_LANGUAGES
        .keys()
        .copied()
        .collect();
    for machine in [
        MAC,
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
    assert_eq!(
        best(MAC, "en"),
        (
            ULTRA,
            Reason::AsAccurateAndFaster,
            Evidence::Measured(APPLE_SILICON_BAKE_OFF)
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
            best(MAC, language),
            (
                ULTRA,
                Reason::AsAccurateAndFaster,
                Evidence::Measured(source)
            ),
            "{language}"
        );
    }
    for language in ["de", "es", "fr", "it", "pt"] {
        let r = route_for(MAC, language, &[], &[]);
        let others: Vec<_> = r.others.iter().map(|c| c.model).collect();
        assert!(others.contains(&TURBO), "{language}");
        assert!(
            !others.contains(&V3),
            "{language}: leaving-soon V3 is not recommended"
        );
        // With V3 and Turbo downloaded, the active download runs now.
        let r = route_for(MAC, language, &[V3, TURBO], &[]);
        assert_eq!(r.ready.unwrap().model, TURBO, "{language}");
        // An installed leaving-soon model still runs when nothing active is downloaded.
        let r = route_for(MAC, language, &[V3], &[]);
        assert_eq!(r.ready.unwrap().model, V3, "{language}");
    }
}

#[test]
fn ultra_is_a_new_choice_only_and_a_downloaded_model_still_runs_now() {
    for language in ["de", "es", "fr", "it", "pt"] {
        let r = route_for(MAC, language, &[V3], &[]);
        assert_eq!(r.best.unwrap().model, ULTRA, "{language}");
        let ready = r.ready.unwrap();
        assert_eq!(
            (ready.model, ready.reason),
            (V3, Reason::AlreadyDownloaded),
            "{language}"
        );
    }
    // Swedish has no Ultra measurement; today's recommended order picks it.
    assert_eq!(
        best(MAC, "sv"),
        (ULTRA, Reason::TodaysChoice, Evidence::Unproven)
    );
    // Windows lists Ultra too, and its CPU order picks it over V3.
    let windows = Machine::WindowsX64 {
        gpu: Gpu::None,
        parakeet_cpu: true,
    };
    assert_eq!(best(windows, "de").0, ULTRA);
}

#[test]
fn ultra_leads_english_for_one_or_many_languages_and_v2_stays_a_fallback() {
    let r = route_spoken(MAC, "en", &["en"], &[], &[]);
    let b = r.best.unwrap();
    assert_eq!(
        (b.model, b.reason, b.evidence),
        (
            ULTRA,
            Reason::AsAccurateAndFaster,
            Evidence::Measured(APPLE_SILICON_BAKE_OFF)
        )
    );
    let others: Vec<_> = r.others.iter().map(|c| c.model).collect();
    assert_eq!(others, [NANO_8BIT, TURBO]);
    assert!(!others.contains(&V2) && !others.contains(&V3));
    let multilingual = route_spoken(MAC, "en", &["en", "de"], &[], &[]);
    assert_eq!(multilingual.best.unwrap().model, ULTRA);
    // A downloaded legacy model still runs now until the user switches.
    let r = route_spoken(MAC, "en", &["en"], &[V3], &[]);
    assert_eq!(r.best.unwrap().model, ULTRA);
    let ready = r.ready.unwrap();
    assert_eq!((ready.model, ready.reason), (V3, Reason::AlreadyDownloaded));
}

#[test]
fn dutch_keeps_its_measured_order_and_long_take_guard() {
    let r = route_for(MAC, "nl", &[V3, TURBO], &[]);
    let best = r.best.unwrap();
    assert_eq!(
        (best.model, best.reason, best.evidence),
        (
            ULTRA,
            Reason::KeepsLongDictations,
            Evidence::Measured(LONG_TAKES)
        )
    );
    assert_eq!(r.ready.unwrap().model, TURBO);
    let turbo = r.others[0];
    assert_eq!(
        (turbo.model, turbo.reason, turbo.evidence),
        (
            TURBO,
            Reason::MoreAccurateOnShortTakes,
            Evidence::Measured(FLEURS)
        )
    );
    assert_eq!(r.others[1].model, NANO_8BIT);
    assert!(r.others.iter().all(|c| c.model != V3));
}

#[test]
fn cohere_8bit_models_precede_turbo_only_on_measured_apple_silicon_rows() {
    for language in ["ar", "de", "en", "es", "ja", "ko", "vi"] {
        let r = route_for(MAC, language, &[TURBO, NANO_8BIT, COHERE_2B], &[]);
        let order: Vec<_> = r
            .best
            .iter()
            .chain(&r.others)
            .map(|c| c.model)
            .filter(|model| [COHERE_2B, NANO_8BIT, TURBO].contains(model))
            .collect();
        assert_eq!(order, [COHERE_2B, NANO_8BIT, TURBO], "{language}");
        assert_eq!(r.ready.unwrap().model, COHERE_2B);
        let nano = route_for(MAC, language, &[TURBO, NANO_8BIT], &[]);
        assert_eq!(nano.ready.unwrap().model, NANO_8BIT);
    }
    assert_eq!(
        best(MAC, "zh"),
        (NANO_8BIT, Reason::TodaysChoice, Evidence::Unproven)
    );
    let legacy = route_for(MAC, "ja", &["cohere-transcribe-2-nano-full"], &[]);
    assert_eq!(legacy.ready.unwrap().model, "cohere-transcribe-2-nano-full");
}

#[test]
fn nano_is_the_download_and_only_an_installed_2b_on_a_16_gib_mac_can_lead() {
    for (bytes, eligible) in [
        (0, false),
        (8 << 30, false),
        ((16 << 30) - 1, false),
        (16 << 30, true),
        (48 << 30, true),
    ] {
        let machine = Machine::apple_silicon(bytes);
        for language in ["ar", "ja", "ko", "vi"] {
            let facts = Facts {
                machine,
                language,
                spoken: &[language],
                downloaded: &BTreeSet::new(),
                cloud_keys: &[],
                cloud_models: &[],
                cloud_allowed: false,
            };
            let empty = route(&facts);
            let download = empty.best.unwrap();
            assert_eq!(download.model, NANO_8BIT);
            assert_eq!(download.evidence, Evidence::Measured(COHERE_HELD_OUT));
            assert_eq!(
                recommendation(&facts),
                Some(Recommendation::from_choice(download))
            );
            assert_eq!(
                language_download_choice(&empty, language),
                LanguageDownload::Model(download)
            );
            let installed = route_for(machine, language, &[TURBO, NANO_8BIT, COHERE_2B], &[]);
            let expected = if eligible { COHERE_2B } else { NANO_8BIT };
            assert_eq!(
                installed.ready.unwrap().model,
                expected,
                "{language} {bytes}"
            );
            let only_2b = route_for(machine, language, &[COHERE_2B], &[]);
            assert_eq!(
                only_2b.ready.map(|c| c.model),
                eligible.then_some(COHERE_2B)
            );
            assert_eq!(
                machine.allows_automatic_model("parakeet", "cohere-transcribe-2-full"),
                eligible,
                "full 2B {language} {bytes}"
            );
            let only_full_2b = route_for(machine, language, &["cohere-transcribe-2-full"], &[]);
            assert_eq!(
                only_full_2b.ready.map(|c| c.model),
                eligible.then_some("cohere-transcribe-2-full")
            );
        }
    }
}

#[test]
fn polish_keeps_ultra_for_single_and_multilingual_dictation() {
    for machine in [Machine::apple_silicon(8 << 30), MAC] {
        for spoken in [&["pl"][..], &["pl", "uk"], &["pl", "cs"]] {
            let installed = [ULTRA, COHERE_2B, NANO_8BIT, TURBO];
            let ranked = route_spoken(machine, "pl", spoken, &installed, &[]);
            assert_eq!(ranked.best.unwrap().model, ULTRA);
            assert_eq!(ranked.ready.unwrap().model, ULTRA);
            let empty = route_spoken(machine, "pl", spoken, &[], &[]);
            assert_eq!(empty.best.unwrap().model, ULTRA);
        }
    }
}

#[test]
fn an_engine_that_loses_long_takes_is_never_chosen_over_one_that_does_not() {
    let machines = [
        MAC,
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
    let r = route_spoken(MAC, "en", &["en", "de"], &[V2], &[]);
    let b = r.best.unwrap();
    assert_eq!((b.model, b.reason), (ULTRA, Reason::AsAccurateAndFaster));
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
    // Swedish has no measurement; the recommended catalog order picks Ultra.
    assert_eq!(
        best(MAC, "sv"),
        (ULTRA, Reason::TodaysChoice, Evidence::Unproven)
    );
}

#[test]
fn a_language_no_parakeet_speaks_gets_turbo_never_large_v3() {
    assert_eq!(
        best(MAC, "th"),
        (TURBO, Reason::OnlyOption, Evidence::OnlyOption)
    );
}

#[test]
fn large_v3_and_nemotron_are_never_the_best_on_a_measured_language() {
    for (language, ..) in APPLE_SILICON_MEASURED {
        let model = best(MAC, language).0;
        assert!(
            model != "large-v3" && model != "nemotron-multilingual-1120ms",
            "{language}"
        );
    }
}

#[test]
fn without_the_best_model_downloaded_the_best_downloaded_one_runs_now() {
    let r = route_for(MAC, "en", &[V3, TURBO], &[]);
    assert_eq!(r.best.unwrap().model, ULTRA);
    let ready = r.ready.unwrap();
    assert_eq!(
        (ready.model, ready.reason),
        (TURBO, Reason::AlreadyDownloaded),
        "an active download runs before an installed leaving-soon model"
    );
    let turbo_only = route_for(MAC, "en", &[TURBO], &[]);
    assert_eq!(turbo_only.ready.unwrap().model, TURBO);
    let leaving_soon_only = route_for(MAC, "en", &[V3], &[]);
    assert_eq!(
        (
            leaving_soon_only.ready.unwrap().model,
            leaving_soon_only.ready.unwrap().reason
        ),
        (V3, Reason::AlreadyDownloaded),
        "an installed leaving-soon model still runs"
    );
    assert!(route_for(MAC, "en", &[], &[]).ready.is_none());
    let only_v2 = route_for(MAC, "de", &[V2], &[]);
    assert!(
        only_v2.ready.is_none(),
        "an English-only model never runs German"
    );
}

#[test]
fn cloud_is_offered_only_when_allowed_and_never_becomes_the_default() {
    let r = route_for(MAC, "de", &[], &["deepgram", "soniox"]);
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
        machine: MAC,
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
        (ULTRA, Reason::TodaysChoice, Evidence::Unproven)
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
            lifecycle: m.lifecycle,
            successor: m.successor,
        })
        .collect();
    let today = crate::recognition::model_selection::pick_best_parakeet_model(statuses).unwrap();
    assert_eq!(todays_order(MAC)[0].1, today);
    assert_eq!(todays_order(MAC)[0].1, ULTRA);
}

#[test]
fn equally_accurate_recommended_models_are_ranked_by_speed_before_size() {
    // Nano 8-bit is the smaller download, Ultra the faster model.
    assert_eq!(best(MAC, "el").0, ULTRA);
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

#[test]
fn x86_host_isa_applies_before_ranking_even_with_a_proven_gpu() {
    for gpu in [Gpu::None, Gpu::Usable] {
        crate::whisper::with_unsupported_cpu_for_test(|| {
            for os in ["windows", "macos"] {
                let machine = Machine::for_host(os, "x86_64", gpu);
                assert!(!machine.allows_automatic_engine("whisper"));
                assert!(!machine.allows_automatic_engine("parakeet"));
                let r = route_for(machine, "en", &[TURBO, V3, "base.en"], &["soniox"]);
                assert_eq!((r.best, r.ready), (None, None));
                assert_eq!(r.others.len(), 1);
                assert_eq!(r.others[0].engine, "soniox");
                assert!(matches!(language_download_choice(&r, "en"),
                    LanguageDownload::Model(choice) if choice.engine == "tinyasr"));
            }
        });
        crate::onnx_runtime::without_cpu(|| {
            let machine = Machine::for_host("windows", "x86_64", gpu);
            assert!(!machine.allows_automatic_engine("parakeet"));
            let r = route_for(machine, "en", &[V3, ULTRA, TURBO, "base.en"], &[]);
            assert!(r
                .best
                .iter()
                .chain(&r.ready)
                .chain(&r.others)
                .all(|c| c.engine != "parakeet"));
            if crate::whisper::cpu_supported() {
                assert_eq!(r.ready.unwrap().engine, "whisper");
                assert_eq!(r.best.unwrap().engine, "whisper");
            }
        });
    }
}

#[test]
fn bangla_recommends_tinyasr_on_every_machine_not_whisper_turbo() {
    for machine in [MAC, Machine::MacIntel, WINDOWS_GPU, WINDOWS_CPU] {
        let facts = Facts {
            machine,
            language: "bn",
            spoken: &["bn"],
            downloaded: &BTreeSet::new(),
            cloud_keys: &[],
            cloud_models: &[],
            cloud_allowed: false,
        };
        let rec = recommendation(&facts)
            .unwrap_or_else(|| panic!("no recommendation for Bangla on {machine:?}"));
        assert_eq!(rec.engine, "tinyasr", "{machine:?}");
        assert_eq!(rec.model, "bn", "{machine:?}");
        assert_eq!(rec.packs, vec!["bn"], "{machine:?}");
        let routed = route(&facts);
        assert!(
            routed.best.is_none_or(|choice| choice.model != TURBO),
            "{machine:?} recommended Whisper Turbo for Bangla: {:?}",
            routed.best
        );
        assert!(
            matches!(
                language_download_choice(&routed, "bn"),
                LanguageDownload::Model(choice) if choice.engine == "tinyasr" && choice.model == "bn"
            ),
            "{machine:?}"
        );
    }
}

#[test]
fn downloaded_whisper_stays_a_runnable_fallback_without_becoming_the_recommendation() {
    for machine in [MAC, Machine::MacIntel, WINDOWS_GPU] {
        let downloaded = BTreeSet::from([TURBO.to_string()]);
        let facts = Facts {
            machine,
            language: "bn",
            spoken: &["bn"],
            downloaded: &downloaded,
            cloud_keys: &[],
            cloud_models: &[],
            cloud_allowed: false,
        };
        let routed = route(&facts);
        assert!(
            routed.best.is_none_or(|choice| choice.model != TURBO),
            "{machine:?}"
        );
        let ready = routed.ready.unwrap_or_else(|| panic!("{machine:?}"));
        assert_eq!(
            (ready.engine, ready.model, ready.reason),
            ("whisper", TURBO, Reason::AlreadyDownloaded),
            "{machine:?}"
        );
        assert_eq!(recommendation(&facts).unwrap().engine, "tinyasr");
        assert!(matches!(
            language_download_choice(&routed, "bn"),
            LanguageDownload::Model(choice) if choice.engine == "tinyasr"
        ));
    }
}

#[test]
fn english_and_bangla_recommends_tinyasr_with_both_packs() {
    for machine in [MAC, Machine::MacIntel, WINDOWS_GPU, WINDOWS_CPU] {
        for (language, spoken, expected) in [
            ("en", &["en", "bn"][..], vec!["en-ru-uk", "bn"]),
            ("bn", &["bn", "en"][..], vec!["bn", "en-ru-uk"]),
        ] {
            let facts = Facts {
                machine,
                language,
                spoken,
                downloaded: &BTreeSet::new(),
                cloud_keys: &[],
                cloud_models: &[],
                cloud_allowed: false,
            };
            let rec = recommendation(&facts)
                .unwrap_or_else(|| panic!("no recommendation for {spoken:?} on {machine:?}"));
            assert_eq!(rec.engine, "tinyasr", "{machine:?} {spoken:?}");
            assert_eq!(rec.packs, expected, "{machine:?} {spoken:?}");
            assert_eq!(rec.model, expected[0], "{machine:?} {spoken:?}");
            assert_ne!(rec.model, TURBO, "{machine:?} {spoken:?}");
            assert!(
                matches!(
                    language_download_choice(&route(&facts), language),
                    LanguageDownload::Model(choice) if choice.engine == "tinyasr"
                ),
                "{machine:?} {spoken:?}"
            );
        }
    }
}

#[test]
fn english_only_on_apple_silicon_still_recommends_parakeet_ultra() {
    let facts = Facts {
        machine: MAC,
        language: "en",
        spoken: &["en"],
        downloaded: &BTreeSet::new(),
        cloud_keys: &[],
        cloud_models: &[],
        cloud_allowed: false,
    };
    let rec = recommendation(&facts).unwrap();
    assert_eq!((rec.engine, rec.model), ("parakeet", ULTRA));
    assert!(rec.packs.is_empty());
}

#[test]
fn other_high_wer_whisper_languages_recommend_tinyasr() {
    for machine in [MAC, Machine::MacIntel, WINDOWS_GPU, WINDOWS_CPU] {
        for (language, expected_pack) in [
            ("gu", "gu-bn-pa-si-or-as"),
            ("mr", "hi-mr-ur"),
            ("te", "ta-te-kn-ml"),
            ("fa", "fa"),
        ] {
            let facts = Facts {
                machine,
                language,
                spoken: &[language],
                downloaded: &BTreeSet::new(),
                cloud_keys: &[],
                cloud_models: &[],
                cloud_allowed: false,
            };
            let rec = recommendation(&facts)
                .unwrap_or_else(|| panic!("no recommendation for {language} on {machine:?}"));
            assert_eq!(rec.engine, "tinyasr", "{machine:?} {language}");
            assert_eq!(rec.model, expected_pack, "{machine:?} {language}");
            assert_eq!(rec.packs, vec![expected_pack], "{machine:?} {language}");
            assert_ne!(rec.model, TURBO, "{machine:?} {language}");
        }
    }
}

#[test]
fn an_explicit_whisper_id_survives_without_admitting_an_unsupported_fallback() {
    for (machine, selected, expected) in [
        (Machine::UnsupportedX86, "", vec![]),
        (Machine::UnsupportedX86, TURBO, vec![TURBO]),
        (Machine::UnsupportedX86, "missing", vec![]),
        (WINDOWS_CPU, "", vec![TURBO]),
        (
            WINDOWS_CPU,
            MULTILINGUAL_SMALL,
            vec![TURBO, MULTILINGUAL_SMALL],
        ),
    ] {
        let mut candidates = vec![TURBO.to_owned(), MULTILINGUAL_SMALL.to_owned()];
        super::retain_whisper_candidates(machine, &mut candidates, selected, "bn");
        assert_eq!(candidates, expected);
    }
}
