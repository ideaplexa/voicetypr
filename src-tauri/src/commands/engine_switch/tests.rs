use super::*;
use crate::recognition::router::Evidence;

fn route(ready: Option<(&'static str, &'static str)>) -> Route {
    Route {
        best: None,
        ready: ready.map(|(engine, model)| Choice {
            engine,
            model,
            reason: Reason::AlreadyDownloaded,
            evidence: Evidence::Unproven,
        }),
        others: Vec::new(),
        tinyasr_download: None,
        recommendation: None,
    }
}

const V2: (&str, &str) = ("parakeet", "parakeet-tdt-0.6b-v2");
const V3: (&str, &str) = ("parakeet", "parakeet-tdt-0.6b-v3");

#[test]
fn a_local_model_that_cannot_do_the_language_switches_to_the_ready_one() {
    let target = switch_target(V2, true, false, &route(Some(V3))).unwrap();
    assert_eq!((target.engine, target.model), V3);
}

#[test]
fn nothing_switches_when_the_language_is_honoured_or_nothing_downloaded_can_do_it() {
    assert!(switch_target(V2, true, true, &route(Some(V3))).is_none());
    assert!(switch_target(V2, true, false, &route(None)).is_none());
    assert!(switch_target(V3, true, false, &route(Some(V3))).is_none());
}

fn awaiting_turbo() -> PendingLanguage {
    PendingLanguage {
        language: "ja".into(),
        from_language: "en".into(),
        from: Source {
            engine: V3.0.into(),
            model: V3.1.into(),
            label: "Parakeet V3".into(),
            packs: Vec::new(),
        },
        download: Some(Source {
            engine: "whisper".into(),
            model: "large-v3-turbo".into(),
            label: "Large v3 Turbo".into(),
            packs: Vec::new(),
        }),
        guidance: None,
        downloading: true,
        progress: 0,
        id: 1,
    }
}

#[test]
fn a_finished_download_takes_over_only_while_language_model_and_device_are_unchanged() {
    let awaited = awaiting_turbo();
    assert!(awaited.matches_selection(&selected_settings(), true));
    assert!(!awaited.matches_selection(
        &Settings {
            speech_language: "de".into(),
            ..selected_settings()
        },
        true
    ));
    assert!(!awaited.matches_selection(
        &Settings {
            current_model: V2.1.into(),
            ..selected_settings()
        },
        true
    ));
    assert!(!awaited.matches_selection(&selected_settings(), false));
}

#[test]
fn an_awaited_download_acts_once_and_only_for_its_own_model() {
    let request = awaiting_turbo();
    assert!(!request.waits_for("large-v3"));
    assert!(request.waits_for("large-v3-turbo"));
    assert!(!PendingLanguage {
        downloading: false,
        ..request
    }
    .waits_for("large-v3-turbo"));
}

fn selected_settings() -> Settings {
    Settings {
        current_model_engine: V3.0.into(),
        current_model: V3.1.into(),
        speech_language: "en".into(),
        ..Settings::default()
    }
}

#[test]
fn t10_holds_an_unsupported_language_without_a_settings_write() {
    let settings = selected_settings();
    let target = Choice {
        engine: "whisper",
        model: "large-v3-turbo",
        reason: Reason::OnlyOption,
        evidence: Evidence::OnlyOption,
    };
    let route = Route {
        best: Some(target),
        ready: None,
        others: vec![],
        tinyasr_download: None,
        recommendation: None,
    };
    let decision = decide_language(&settings, "ja", true, false, true, &route);
    match decision {
        LanguageDecision::Hold(download) => {
            assert_eq!(download, LanguageDownload::Model(target))
        }
        LanguageDecision::Save { settings, .. } => panic!(
            "would save {} instead of holding the requested language",
            settings.speech_language
        ),
    }
    assert_eq!(settings.speech_language, "en");
    assert_eq!(settings.current_model, V3.1);
}

#[test]
fn moi_1533_t10_t11_hold_unsupported_languages_even_when_v3_auto_detects() {
    use crate::recognition::router::{route, Facts, Gpu, Machine};

    let settings = selected_settings();
    let downloaded = std::collections::BTreeSet::new();
    for language in ["ar", "hi", "bn", "sw", "de"] {
        let route = route(&Facts {
            machine: Machine::WindowsX64 {
                gpu: Gpu::None,
                parakeet_cpu: true,
            },
            language,
            spoken: &[language],
            downloaded: &downloaded,
            cloud_keys: &[],
            cloud_models: &[],
            cloud_allowed: false,
        });
        let decision = decide_language(&settings, language, true, false, false, &route);
        match (language, decision) {
            (
                "ar" | "hi",
                LanguageDecision::Hold(LanguageDownload::Model(Choice {
                    model: "large-v3-turbo",
                    reason: Reason::TooSlowHere,
                    ..
                })),
            )
            | (
                "bn",
                LanguageDecision::Hold(LanguageDownload::Model(Choice {
                    engine: "tinyasr",
                    model: "bn",
                    ..
                })),
            )
            | ("sw", LanguageDecision::Hold(LanguageDownload::Cloud))
            | ("de", LanguageDecision::Save { target: None, .. }) => {}
            _ => panic!("unexpected V3 language choice for {language}"),
        }
    }
}

#[test]
fn t11_verification_stages_language_and_model_together_only_for_the_original_selection() {
    let request = awaiting_turbo();
    let target = Choice {
        engine: "whisper",
        model: "large-v3-turbo",
        reason: Reason::OnlyOption,
        evidence: Evidence::OnlyOption,
    };
    let (next, guard, change) = request
        .verified_change(selected_settings(), true, target)
        .unwrap();
    let staged = guard.applied(next, selected_settings());
    assert_eq!(staged.speech_language, "ja");
    assert_eq!(staged.current_model, "large-v3-turbo");
    assert_eq!(staged.current_model_engine, "whisper");
    assert_eq!(change.from_language, "en");
    let mut slot = Some(request.clone());
    let guard = guard.language_choice.unwrap();
    assert!(guard.holds(1, slot.as_ref()));
    assert!(take_pending(&mut slot, |pending| pending.waits_for("large-v3-turbo")).is_some());
    assert!(slot.is_none());
    assert!(!guard.holds(1, slot.as_ref()));
    let newer = PendingLanguage {
        id: 2,
        ..request.clone()
    };
    assert!(!guard.holds(2, Some(&newer)));
    assert!(!ChoiceGuard::Immediate(1).holds(2, Some(&newer)));
    assert!(request
        .verified_change(
            Settings {
                speech_language: "de".into(),
                ..selected_settings()
            },
            true,
            target
        )
        .is_none());
    assert!(request
        .verified_change(
            Settings {
                current_model: V2.1.into(),
                ..selected_settings()
            },
            true,
            target
        )
        .is_none());
    assert!(request
        .verified_change(selected_settings(), false, target)
        .is_none());
    assert!(PendingLanguage {
        downloading: false,
        ..request
    }
    .verified_change(selected_settings(), true, target)
    .is_none());
}

#[test]
fn a_cloud_or_remote_source_the_user_chose_is_never_switched() {
    assert!(switch_target(("soniox", "soniox"), true, false, &route(Some(V3))).is_none());
    assert!(switch_target(V2, false, false, &route(Some(V3))).is_none());
}

#[test]
fn tinyasr_pack_download_resolves_and_switches_to_canonical_tinyasr_model() {
    use crate::recognition::router::{route, Facts, Gpu, Machine};

    let settings = selected_settings();
    let downloaded = std::collections::BTreeSet::new();
    let routed = route(&Facts {
        machine: Machine::WindowsX64 {
            gpu: Gpu::None,
            parakeet_cpu: true,
        },
        language: "bn",
        spoken: &["bn"],
        downloaded: &downloaded,
        cloud_keys: &[],
        cloud_models: &[],
        cloud_allowed: false,
    });

    // Step 1: picking Bangla on Windows CPU holds for the TinyASR `bn` pack.
    let offer = match decide_language(&settings, "bn", true, false, true, &routed) {
        LanguageDecision::Hold(LanguageDownload::Model(choice)) => choice,
        _ => panic!("expected Hold(Model(tinyasr, bn))"),
    };
    assert_eq!((offer.engine, offer.model), ("tinyasr", "bn"));

    // Step 2: once `change_tinyasr_pack("bn", true)` finishes, the pending
    // request resolves the pack choice and stages canonical `tinyasr` settings.
    let target = resolve_downloaded_choice(&routed, "bn", "tinyasr", "bn")
        .expect("TinyASR bn pack should resolve after install");
    assert_eq!((target.engine, target.model), ("tinyasr", "bn"));

    let pending = PendingLanguage {
        language: "bn".into(),
        from_language: "en".into(),
        from: Source {
            engine: V3.0.into(),
            model: V3.1.into(),
            label: "Parakeet V3".into(),
            packs: Vec::new(),
        },
        download: Some(Source {
            engine: "tinyasr".into(),
            model: "bn".into(),
            label: "TinyASR (bn)".into(),
            packs: vec!["bn".into()],
        }),
        guidance: None,
        downloading: true,
        progress: 100,
        id: 7,
    };
    let (next, guard, change) = pending
        .verified_change(settings.clone(), true, target)
        .expect("pending TinyASR bn install should verify cleanly");
    let staged = guard.applied(next, settings);
    assert_eq!(staged.speech_language, "bn");
    assert_eq!(staged.current_model_engine, "tinyasr");
    assert_eq!(staged.current_model, "tinyasr");
    assert_eq!(change.to.engine, "tinyasr");
    assert_eq!(change.to.model, "tinyasr");
    assert_eq!(change.to.label, "TinyASR (bn)");
    assert!(change.after_download);

    // An unrelated pack (`ja`) must not resolve for Bangla.
    assert!(resolve_downloaded_choice(&routed, "bn", "tinyasr", "ja").is_none());
}
