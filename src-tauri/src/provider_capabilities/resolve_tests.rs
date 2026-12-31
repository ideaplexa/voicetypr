use super::*;
use crate::cloud_stt::CloudProvider;
use DeliveryMode::{AfterYouStop, LivePreview, LiveTurns, LiveWords};
use ProviderEngine as E;
use VocabularyStrategy as V;

fn english(engine: E, model: &str) -> (DeliveryMode, VocabularyStrategy, bool, PrivacyFact) {
    let r = resolve(engine, model, Some("en"), "macos", None);
    (r.delivery, r.vocabulary, r.native_cleanup, r.privacy)
}

#[test]
fn resolves_delivery_vocabulary_cleanup_and_privacy_per_model() {
    use PrivacyFact::{ModelImprovementOptOut, Unknown, UploadDeleteAttempted};
    #[rustfmt::skip]
    let cases = [
        (E::Soniox, "stt-async-v6", (LiveWords, V::Structured, false, UploadDeleteAttempted)),
        (E::Deepgram, "nova-3", (LiveWords, V::Terms, false, ModelImprovementOptOut)),
        (E::Deepgram, "nova-2", (LiveWords, V::None, false, ModelImprovementOptOut)),
        (E::AssemblyAi, "assemblyai-stt-3-7", (LiveWords, V::Terms, false, UploadDeleteAttempted)),
        (E::Muse, "muse-voice-transcribe-1.0", (LiveTurns, V::Terms, false, Unknown)),
        (E::Openai, "gpt-transcribe", (AfterYouStop, V::Terms, false, Unknown)),
        (E::Openai, "whisper-1", (AfterYouStop, V::Prompt, false, Unknown)),
        (E::Groq, "whisper-large-v3", (AfterYouStop, V::Prompt, false, Unknown)),
        (E::Cohere, "cohere-transcribe-2.0", (AfterYouStop, V::None, false, Unknown)),
        (E::Gemini, "gemini-transcribe-1", (AfterYouStop, V::Terms, true, Unknown)),
        (E::Whisper, "base.en", (LivePreview, V::Prompt, false, Unknown)),
        (E::Parakeet, "parakeet-tdt-0.6b-v3", (LivePreview, V::None, false, Unknown)),
        (E::Parakeet, "cohere-transcribe-2.0-nano", (LivePreview, V::None, false, Unknown)),
        (E::Remote, "any", (LivePreview, V::None, false, Unknown)),
    ];
    for (engine, model, expected) in cases {
        assert_eq!(english(engine, model), expected, "{engine:?} {model}");
    }
}

#[test]
fn language_platform_and_runtime_narrow_the_answer() {
    let assemblyai =
        |language| resolve(E::AssemblyAi, "assemblyai-stt-3-7", language, "macos", None);
    assert_eq!(assemblyai(Some("auto")).delivery, LiveWords);
    assert_eq!(assemblyai(Some("th")).delivery, AfterYouStop);

    let windows = resolve(
        E::Parakeet,
        "parakeet-tdt-0.6b-v3",
        Some("en"),
        "windows",
        None,
    );
    assert_eq!(windows.delivery, LivePreview);

    for (os, arch, cpu, admitted) in [
        ("windows", "x86_64", Ok(()), true),
        ("windows", "x86_64", Err("no AVX2"), false),
        ("windows", "aarch64", Ok(()), false),
        ("macos", "aarch64", Err("never asked"), true),
    ] {
        assert_eq!(
            parakeet_preview_admitted(os, arch, || cpu),
            admitted,
            "{os} {arch}"
        );
    }

    for model in ["parakeet-ultra", "parakeet-tdt-0.6b-v3"] {
        for backend in [ParakeetBackend::Sidecar, ParakeetBackend::Ort] {
            assert_eq!(
                vocabulary(E::Parakeet, model, Some("de"), Some(backend)),
                if backend == ParakeetBackend::Sidecar && model != "parakeet-ultra" {
                    V::None
                } else {
                    V::AcousticBias
                }
            );
            assert_eq!(vocabulary(E::Parakeet, model, Some("de"), None), V::None);
            assert_eq!(
                vocabulary(
                    E::Parakeet,
                    "parakeet-unified-640ms",
                    Some("de"),
                    Some(backend)
                ),
                V::None
            );
        }
    }
    let own = |language| {
        resolve(
            E::Parakeet,
            "parakeet-tdt-0.6b-v3",
            Some(language),
            "windows",
            Some(ParakeetBackend::Own),
        )
        .vocabulary
    };
    assert_eq!(own("en"), V::AcousticBias);
    assert_eq!(own("ja"), V::None);
}

#[test]
fn effective_stream_capabilities_apply_every_model_language_and_opt_in_rule() {
    use crate::transcription::stream::EngineStreamCapabilities as S;
    let cases = [
        (
            E::Openai,
            "gpt-transcribe",
            "en",
            "macos",
            false,
            S::FINAL_ONLY,
        ),
        (
            E::Openai,
            "gpt-transcribe",
            "en",
            "windows",
            true,
            S::MANUAL_LIVE,
        ),
        (E::AssemblyAi, "", "en", "macos", false, S::ASSEMBLYAI),
        (E::AssemblyAi, "", "en-US", "windows", false, S::ASSEMBLYAI),
        (E::AssemblyAi, "", "", "macos", false, S::ASSEMBLYAI),
        (E::AssemblyAi, "", "auto", "macos", false, S::ASSEMBLYAI),
        (E::AssemblyAi, "", "bn", "macos", false, S::FINAL_ONLY),
        (E::AssemblyAi, "", "th", "windows", false, S::FINAL_ONLY),
        (
            E::Parakeet,
            "parakeet-tdt-0.6b-v3",
            "en",
            "macos",
            false,
            S::PARAKEET,
        ),
        (
            E::Parakeet,
            "parakeet-tdt-0.6b-v3",
            "en",
            "windows",
            false,
            S::PARAKEET,
        ),
        (
            E::Parakeet,
            "parakeet-ultra",
            "en",
            "windows",
            false,
            S::PARAKEET,
        ),
        (
            E::Parakeet,
            "parakeet-unified-640ms",
            "en",
            "windows",
            false,
            S::FINAL_ONLY,
        ),
        (
            E::Parakeet,
            "cohere-transcribe-2-nano-8bit",
            "en",
            "macos",
            false,
            S::COHERE_NANO_PREVIEW,
        ),
        (
            E::Parakeet,
            "cohere-transcribe-2-nano-full",
            "en",
            "macos",
            false,
            S::COHERE_NANO_PREVIEW,
        ),
        (
            E::Parakeet,
            "cohere-transcribe-2-nano-8bit",
            "en",
            "windows",
            false,
            S::FINAL_ONLY,
        ),
        (
            E::Parakeet,
            "cohere-transcribe-2-8bit",
            "en",
            "macos",
            false,
            S::FINAL_ONLY,
        ),
        (
            E::Parakeet,
            "cohere-transcribe-2-full",
            "en",
            "macos",
            false,
            S::FINAL_ONLY,
        ),
        (E::Deepgram, "nova-3", "en", "macos", false, S::DEEPGRAM),
        (E::Soniox, "stt-async-v6", "bn", "macos", false, S::SONIOX),
        (
            E::Muse,
            "muse-voice-transcribe-1.0",
            "en",
            "macos",
            false,
            S::MUSE,
        ),
        (
            E::Gemini,
            "gemini-transcribe-1",
            "en",
            "macos",
            true,
            S::MANUAL_LIVE,
        ),
        (E::Gemini, "", "auto", "windows", false, S::FINAL_ONLY),
    ];
    for (engine, model, language, os, opted_in, expected) in cases {
        assert_eq!(
            effective_stream_capabilities(
                engine,
                model,
                language,
                os,
                super::LiveOptIns {
                    openai: opted_in && engine == E::Openai,
                    gemini: opted_in && engine == E::Gemini
                }
            ),
            expected,
            "{engine:?} {model} {language} {os} {opted_in}"
        );
    }
    // The static answer never follows the opt-in.
    assert_eq!(S::for_platform(E::Openai, "macos"), S::FINAL_ONLY);
}

/// The model cards read this file, so their labels cannot drift from the
/// resolver.
#[test]
fn frontend_delivery_table_matches_the_resolver() {
    let table: std::collections::BTreeMap<String, DeliveryModeName> = serde_json::from_str(
        include_str!("../../../src/components/sections/models/cloudDelivery.json"),
    )
    .unwrap();
    assert_eq!(table.len(), CloudProvider::ALL.len());
    for provider in CloudProvider::ALL {
        let engine = E::from_engine_str(provider.id()).unwrap();
        for model in provider.available_models() {
            let delivery = resolve(engine, model.id, Some("en"), "macos", None).delivery;
            assert_eq!(
                serde_json::to_value(delivery).unwrap(),
                table[provider.id()].0,
                "{} {}",
                provider.id(),
                model.id
            );
        }
    }
}

#[derive(serde::Deserialize)]
struct DeliveryModeName(serde_json::Value);
