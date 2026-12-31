//! What one `(provider, model, language)` choice really does: when text arrives,
//! how saved words reach recognition, whether the provider can clean up speech
//! and which privacy behaviour Voicetypr itself enforces.
//!
//! This is the static answer. A running take can still narrow it: a Parakeet
//! model without a streaming decode, a LAN peer that cannot stream, or a saved
//! option that needs the upload path (Deepgram paragraphs).

use super::{parakeet_vocabulary_bias, LiveOptIns, ParakeetBackend, ProviderEngine};
use crate::transcription::stream::EngineStreamCapabilities;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryMode {
    /// The provider streams words, including a tentative tail, as you speak.
    LiveWords,
    /// The provider streams completed turns only; no tentative words.
    LiveTurns,
    /// On-device or host preview while recording; the text is made after stop.
    LivePreview,
    AfterYouStop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VocabularyStrategy {
    None,
    /// Saved words go into a free-text prompt.
    Prompt,
    /// Saved words go as a term or keyword list.
    Terms,
    /// Saved words go in a structured context object.
    Structured,
    /// Saved words bias the decoder itself.
    AcousticBias,
}

/// Only what Voicetypr's own requests enforce. None of these means the provider
/// keeps nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PrivacyFact {
    /// Every request opts out of model improvement (Deepgram `mip_opt_out`).
    ModelImprovementOptOut,
    /// After an upload flow, Voicetypr sends an explicit `DELETE` for what it
    /// stored: the transcript (AssemblyAI), or the file and the async
    /// transcription record, with a cleanup backlog for leftovers (Soniox).
    /// An attempt, not a guarantee. Realtime streaming uploads no file.
    UploadDeleteAttempted,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct ResolvedCapability {
    pub delivery: DeliveryMode,
    pub vocabulary: VocabularyStrategy,
    /// The provider offers its own speech cleanup that the user can opt into.
    pub native_cleanup: bool,
    pub privacy: PrivacyFact,
}

/// `parakeet_backend` is the runtime decoding a local Parakeet take, if known.
pub fn resolve(
    engine: ProviderEngine,
    model: &str,
    language: Option<&str>,
    os: &str,
    parakeet_backend: Option<ParakeetBackend>,
) -> ResolvedCapability {
    ResolvedCapability {
        delivery: delivery(engine, model, language, os),
        vocabulary: vocabulary(engine, model, language, parakeet_backend),
        native_cleanup: engine == ProviderEngine::Gemini
            && crate::cloud_stt::gemini::has_native_cleanup(model),
        privacy: match engine {
            ProviderEngine::Deepgram => PrivacyFact::ModelImprovementOptOut,
            ProviderEngine::AssemblyAi | ProviderEngine::Soniox => {
                PrivacyFact::UploadDeleteAttempted
            }
            _ => PrivacyFact::Unknown,
        },
    }
}

/// Whether this engine, model, language and opt-in can activate live words
/// right now. The one place those rules live. Install state and LAN peer support
/// are runtime facts the caller still checks.
pub fn effective_stream_capabilities(
    engine: ProviderEngine,
    model: &str,
    language: &str,
    os: &str,
    opt_ins: LiveOptIns,
) -> EngineStreamCapabilities {
    let stream = EngineStreamCapabilities::for_platform(engine, os);
    match engine {
        ProviderEngine::Parakeet if stream.supports_streaming => {
            // Windows previews only what its ONNX runtime decodes.
            if !crate::parakeet::models::model_supports_live_preview(model)
                || os == "windows" && crate::parakeet::onnx::download::model(model).is_none()
            {
                EngineStreamCapabilities::FINAL_ONLY
            } else if crate::parakeet::models::is_cohere_nano_model(model) {
                EngineStreamCapabilities::COHERE_NANO_PREVIEW
            } else {
                stream
            }
        }
        ProviderEngine::AssemblyAi
            if !crate::cloud_stt::assemblyai::uses_streaming_language_detection(language)
                && !crate::cloud_stt::assemblyai::supports_streaming_language(language) =>
        {
            EngineStreamCapabilities::FINAL_ONLY
        }
        // Both live protocols provide committed and tentative words with manual VAD.
        _ if opt_ins.allows(engine) => EngineStreamCapabilities::MANUAL_LIVE,
        _ => stream,
    }
}

/// Whether this machine can run a local Parakeet preview. The Windows ONNX
/// runtime needs x64 and an admitted CPU; `require_cpu` is asked only there.
pub fn parakeet_preview_admitted(
    os: &str,
    arch: &str,
    require_cpu: impl FnOnce() -> Result<(), &'static str>,
) -> bool {
    os != "windows" || arch == "x86_64" && require_cpu().is_ok()
}

fn delivery(engine: ProviderEngine, model: &str, language: Option<&str>, os: &str) -> DeliveryMode {
    // The static answer: live opt-ins are applied by the caller, which also
    // knows whether Real-time words is on.
    let stream = effective_stream_capabilities(
        engine,
        model,
        language.unwrap_or_default(),
        os,
        LiveOptIns::default(),
    );

    match engine {
        _ if !stream.supports_streaming => DeliveryMode::AfterYouStop,
        ProviderEngine::Whisper | ProviderEngine::Parakeet | ProviderEngine::Remote => {
            DeliveryMode::LivePreview
        }
        _ if !stream.supports_tentative_tail => DeliveryMode::LiveTurns,
        _ => DeliveryMode::LiveWords,
    }
}

fn vocabulary(
    engine: ProviderEngine,
    model: &str,
    language: Option<&str>,
    parakeet_backend: Option<ParakeetBackend>,
) -> VocabularyStrategy {
    let capabilities = engine.capabilities();
    match engine {
        ProviderEngine::Parakeet => {
            let biased = crate::parakeet::models::is_v3_family(model)
                && parakeet_backend.is_some_and(|backend| {
                    backend == ParakeetBackend::Sidecar
                        || parakeet_vocabulary_bias(backend, language).is_some()
                });
            if biased {
                VocabularyStrategy::AcousticBias
            } else {
                VocabularyStrategy::None
            }
        }
        // `gpt-transcribe` takes keyword parts instead of a prompt.
        ProviderEngine::Openai if model == "gpt-transcribe" => VocabularyStrategy::Terms,
        // Only Nova-3 accepts keyterms.
        ProviderEngine::Deepgram if !crate::cloud_stt::is_deepgram_nova3(model) => {
            VocabularyStrategy::None
        }
        _ if capabilities.supports_structured_terms => VocabularyStrategy::Structured,
        _ if capabilities.supports_vocabulary_terms => VocabularyStrategy::Terms,
        _ if capabilities.supports_initial_prompt => VocabularyStrategy::Prompt,
        _ => VocabularyStrategy::None,
    }
}

#[cfg(test)]
#[path = "resolve_tests.rs"]
mod tests;
