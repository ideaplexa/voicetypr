use super::*;
use serde_json::{json, Value};

fn saved() -> Saved<'static> {
    Saved {
        engine: "whisper",
        model: "base.en",
        language: "en",
        paragraphs: true,
        live_preview: false,
        opt_ins: LiveOptIns::default(),
    }
}

fn answer(request: Request<'_>) -> Result<ProviderCapabilityReport, String> {
    describe(
        request,
        saved(),
        "macos",
        |provider| provider.default_model().id,
        |_, _| Install::default(),
    )
}

fn live(engine: &str) -> Value {
    let report = answer(Request {
        engine,
        live_preview: Some(true),
        ..Request::default()
    });
    serde_json::to_value(report.unwrap()).unwrap()
}

#[test]
fn every_provider_has_a_stable_wire_shape() {
    #[rustfmt::skip]
    let cases = [
        ("whisper", "live_preview", "prompt", false, "unknown", false),
        ("parakeet", "live_preview", "none", false, "unknown", false),
        ("tinyasr", "live_preview", "terms", false, "unknown", false),
        ("soniox", "live_words", "structured", false, "upload_delete_attempted", false),
        ("deepgram", "live_words", "terms", false, "model_improvement_opt_out", true),
        ("openai", "after_you_stop", "terms", false, "unknown", false),
        ("groq", "after_you_stop", "prompt", false, "unknown", false),
        ("cohere", "after_you_stop", "none", false, "unknown", false),
        ("gemini", "after_you_stop", "terms", true, "unknown", false),
        ("assemblyai", "live_words", "terms", false, "upload_delete_attempted", false),
        ("muse", "live_turns", "terms", false, "unknown", false),
        ("remote", "live_preview", "none", false, "unknown", false),
    ];
    for (engine, delivery, vocabulary, native_cleanup, privacy, paragraphs_dropped) in cases {
        assert_eq!(
            live(engine),
            json!({
                "delivery": delivery,
                "vocabulary": vocabulary,
                "native_cleanup": native_cleanup,
                "privacy": privacy,
                "effective_delivery": delivery,
                "paragraphs_dropped": paragraphs_dropped,
            }),
            "{engine}"
        );
    }
    assert_eq!(
        serde_json::to_value(super::super::VocabularyStrategy::AcousticBias).unwrap(),
        "acoustic_bias"
    );
}

#[test]
fn settings_and_overrides_decide_effective_delivery() {
    let deepgram = |paragraphs, live_preview| {
        let report = answer(Request {
            engine: "deepgram",
            paragraphs,
            live_preview,
            ..Request::default()
        })
        .unwrap();
        (
            report.capability.delivery,
            report.effective_delivery,
            report.paragraphs_dropped,
        )
    };
    use DeliveryMode::{AfterYouStop, LiveWords};
    assert_eq!(deepgram(None, None), (LiveWords, AfterYouStop, false));
    assert_eq!(deepgram(None, Some(true)), (LiveWords, LiveWords, true));
    assert_eq!(
        deepgram(Some(false), Some(true)),
        (LiveWords, LiveWords, false)
    );

    let blocked = describe(
        Request {
            engine: "parakeet",
            model: Some("cohere-transcribe-2.0-nano"),
            live_preview: Some(true),
            ..Request::default()
        },
        saved(),
        "macos",
        |provider| provider.default_model().id,
        |_, _| Install {
            preview_blocked: true,
            ..Install::default()
        },
    )
    .unwrap();
    assert_eq!(blocked.effective_delivery, AfterYouStop);
}

#[test]
fn missing_model_and_language_come_from_settings() {
    let mut asked = None;
    describe(
        Request {
            engine: "Whisper",
            ..Request::default()
        },
        saved(),
        "macos",
        |provider| provider.default_model().id,
        |_, model| {
            asked = Some(model.to_string());
            Install::default()
        },
    )
    .unwrap();
    assert_eq!(asked.as_deref(), Some("base.en"));
    // A cloud engine saves its provider id as the current model (case-insensitive).
    assert!(answer(Request {
        engine: "Gemini",
        model: Some("Gemini"),
        language: Some(" EN "),
        ..Request::default()
    })
    .is_ok());
    assert!(answer(Request {
        engine: "gemini",
        language: Some("en-US"),
        ..Request::default()
    })
    .is_ok());
}

#[test]
fn rejects_unknown_engine_model_and_language() {
    let error = |engine, model, language| {
        answer(Request {
            engine,
            model,
            language,
            ..Request::default()
        })
        .unwrap_err()
    };
    assert_eq!(error("nope", None, None), "Unknown transcription engine");
    assert_eq!(error("", None, None), "Unknown transcription engine");
    assert_eq!(
        error("openai", Some("not-a-model"), None),
        "Unknown model for this provider"
    );
    assert_eq!(
        error("soniox", Some("not-a-model"), None),
        "Unknown model for this provider"
    );
    assert_eq!(
        error("openai", None, Some("zz-nope")),
        "Unsupported language"
    );
}

#[test]
fn live_models_need_their_own_opt_in_and_real_time_words() {
    for engine in ["openai", "gemini"] {
        for (opted_in, live_preview, expected) in [
            (false, false, DeliveryMode::AfterYouStop),
            (false, true, DeliveryMode::AfterYouStop),
            (true, false, DeliveryMode::AfterYouStop),
            (true, true, DeliveryMode::LiveWords),
        ] {
            let saved = Saved {
                opt_ins: LiveOptIns {
                    // Keep the other provider in the opposite state to catch cross-wiring.
                    openai: if engine == "openai" {
                        opted_in
                    } else {
                        !opted_in
                    },
                    gemini: if engine == "gemini" {
                        opted_in
                    } else {
                        !opted_in
                    },
                },
                live_preview,
                ..saved()
            };
            let report = describe(
                Request {
                    engine,
                    ..Request::default()
                },
                saved,
                "macos",
                |provider| provider.default_model().id,
                |_, _| Install::default(),
            )
            .unwrap();
            assert_eq!(
                report.effective_delivery, expected,
                "{opted_in} {live_preview}"
            );
            // The static answer, which the model cards read, never changes.
            assert_eq!(report.capability.delivery, DeliveryMode::AfterYouStop);
        }
    }
}
