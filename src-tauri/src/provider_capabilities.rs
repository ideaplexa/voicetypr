//! Single source of truth for transcription engine behavior flags.
//!
//! This module is for transcription engine capabilities only. It is not UI metadata, a model
//! catalog, or formatting-LLM provider data. Context byte limits intentionally live in
//! `writing.rs`'s `ProviderContextTarget`, not here.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderEngine {
    Whisper,
    Parakeet,
    Soniox,
    Openai,
    Groq,
    Deepgram,
    Cohere,
    Remote,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderCapabilities {
    pub shareable_remote: bool,
    pub supports_initial_prompt: bool,
    pub supports_structured_terms: bool,
    pub supports_vocabulary_terms: bool,
    pub supports_translate_task: bool,
}

impl ProviderEngine {
    pub fn from_engine_str(engine: &str) -> Option<Self> {
        match engine.trim().to_ascii_lowercase().as_str() {
            "whisper" => Some(Self::Whisper),
            "parakeet" => Some(Self::Parakeet),
            "soniox" => Some(Self::Soniox),
            "openai" => Some(Self::Openai),
            "groq" => Some(Self::Groq),
            "deepgram" => Some(Self::Deepgram),
            "cohere" => Some(Self::Cohere),
            "remote" => Some(Self::Remote),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Whisper => "whisper",
            Self::Parakeet => "parakeet",
            Self::Soniox => "soniox",
            Self::Openai => "openai",
            Self::Groq => "groq",
            Self::Deepgram => "deepgram",
            Self::Cohere => "cohere",
            Self::Remote => "remote",
        }
    }

    pub fn capabilities(self) -> ProviderCapabilities {
        match self {
            Self::Whisper => ProviderCapabilities {
                shareable_remote: true,
                supports_initial_prompt: true,
                supports_structured_terms: false,
                supports_vocabulary_terms: false,
                supports_translate_task: true,
            },
            Self::Parakeet => ProviderCapabilities {
                shareable_remote: true,
                supports_initial_prompt: false,
                supports_structured_terms: false,
                supports_vocabulary_terms: false,
                supports_translate_task: false,
            },
            Self::Soniox => ProviderCapabilities {
                shareable_remote: false,
                supports_initial_prompt: false,
                supports_structured_terms: true,
                supports_vocabulary_terms: false,
                supports_translate_task: false,
            },
            Self::Openai => ProviderCapabilities {
                shareable_remote: false,
                supports_initial_prompt: true,
                supports_structured_terms: false,
                supports_vocabulary_terms: false,
                supports_translate_task: false,
            },
            Self::Groq => ProviderCapabilities {
                shareable_remote: false,
                supports_initial_prompt: true,
                supports_structured_terms: false,
                supports_vocabulary_terms: false,
                supports_translate_task: false,
            },
            Self::Deepgram => ProviderCapabilities {
                shareable_remote: false,
                supports_initial_prompt: false,
                supports_structured_terms: false,
                supports_vocabulary_terms: true,
                supports_translate_task: false,
            },
            Self::Cohere => ProviderCapabilities {
                shareable_remote: false,
                supports_initial_prompt: false,
                supports_structured_terms: false,
                supports_vocabulary_terms: false,
                supports_translate_task: false,
            },
            Self::Remote => ProviderCapabilities {
                shareable_remote: false,
                supports_initial_prompt: false,
                supports_structured_terms: false,
                supports_vocabulary_terms: false,
                supports_translate_task: true,
            },
        }
    }
}

pub fn capabilities_for_engine(engine: &str) -> Option<ProviderCapabilities> {
    ProviderEngine::from_engine_str(engine).map(|engine| engine.capabilities())
}

/// The Parakeet runtime that decodes a take. Whether the user's vocabulary
/// biases recognition depends on the runtime and the spoken language, not on
/// the engine or the OS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParakeetBackend {
    /// FluidAudio Core ML sidecar on macOS.
    Sidecar,
    /// ONNX Runtime through parakeet-rs on Windows.
    Ort,
    /// Voicetypr's own runtime (rust-speech-cpu), whose TDT decode loop is ours.
    Own,
}

/// Shallow-fusion settings for one language, measured on that language's
/// hard-word sets (VOIC-47).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BiasSettings {
    pub token_bonus: f32,
    pub acoustic_floor: f32,
}

/// Languages whose held-out harm stays within 0.15 points of WER at 20, 100
/// and 500 absent entries (VOIC-47). Settings were chosen on dev sets; de and
/// it pass on their held-out sets but no dev setting passed the gate, so theirs
/// is the dev setting with the smallest worst-case harm. A language missing
/// here is not biased.
const OWN_BIAS_LANGUAGES: &[(&str, BiasSettings)] = &[
    ("en", bias(4.0)),
    ("de", bias(2.0)),
    ("es", bias(4.0)),
    ("fr", bias(2.0)),
    ("it", bias(2.0)),
    ("pt", bias(4.0)),
    ("nl", bias(4.0)),
    ("pl", bias(2.0)),
];

const fn bias(token_bonus: f32) -> BiasSettings {
    BiasSettings {
        token_bonus,
        acoustic_floor: -4.0,
    }
}

/// Bias settings when this runtime applies a vocabulary list to a take in
/// `language`; `None` means the list does not reach recognition.
pub fn parakeet_vocabulary_bias(
    backend: ParakeetBackend,
    language: Option<&str>,
) -> Option<BiasSettings> {
    if backend != ParakeetBackend::Own {
        return None;
    }
    let language = language?.trim().to_ascii_lowercase();
    let base = language.split(['-', '_']).next()?;
    OWN_BIAS_LANGUAGES
        .iter()
        .find(|(code, _)| *code == base)
        .map(|(_, settings)| *settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_engine_str_round_trips_known_ids() {
        let engines = [
            ProviderEngine::Whisper,
            ProviderEngine::Parakeet,
            ProviderEngine::Soniox,
            ProviderEngine::Openai,
            ProviderEngine::Groq,
            ProviderEngine::Deepgram,
            ProviderEngine::Cohere,
            ProviderEngine::Remote,
        ];

        for engine in engines {
            assert_eq!(
                ProviderEngine::from_engine_str(engine.as_str()),
                Some(engine)
            );
        }
    }

    #[test]
    fn from_engine_str_is_case_insensitive_and_trims() {
        assert_eq!(
            ProviderEngine::from_engine_str("Whisper"),
            Some(ProviderEngine::Whisper)
        );
        assert_eq!(
            ProviderEngine::from_engine_str(" soniox "),
            Some(ProviderEngine::Soniox)
        );
    }

    #[test]
    fn from_engine_str_returns_none_for_unknown() {
        assert_eq!(ProviderEngine::from_engine_str(""), None);
        assert_eq!(ProviderEngine::from_engine_str("foo"), None);
    }

    #[test]
    fn parakeet_capability_follows_backend_not_os() {
        assert!(
            !ProviderEngine::Parakeet
                .capabilities()
                .supports_vocabulary_terms
        );
        for backend in [ParakeetBackend::Sidecar, ParakeetBackend::Ort] {
            for language in [Some("en"), Some("de"), None] {
                assert_eq!(parakeet_vocabulary_bias(backend, language), None);
            }
        }
        let english = Some(BiasSettings {
            token_bonus: 4.0,
            acoustic_floor: -4.0,
        });
        for language in ["en", "EN", "en-US", " en_gb "] {
            assert_eq!(
                parakeet_vocabulary_bias(ParakeetBackend::Own, Some(language)),
                english
            );
        }
        for (language, token_bonus) in [
            ("de", 2.0),
            ("es", 4.0),
            ("fr", 2.0),
            ("it", 2.0),
            ("pt", 4.0),
            ("nl", 4.0),
            ("pl", 2.0),
        ] {
            assert_eq!(
                parakeet_vocabulary_bias(ParakeetBackend::Own, Some(language)),
                Some(BiasSettings {
                    token_bonus,
                    acoustic_floor: -4.0,
                })
            );
        }
        for language in [
            None,
            Some(""),
            Some("auto"),
            Some("ja"),
            Some("ru"),
            Some("eng"),
        ] {
            assert_eq!(
                parakeet_vocabulary_bias(ParakeetBackend::Own, language),
                None
            );
        }
    }

    #[test]
    fn capabilities_match_static_truth_table() {
        assert_eq!(
            ProviderEngine::Whisper.capabilities(),
            ProviderCapabilities {
                shareable_remote: true,
                supports_initial_prompt: true,
                supports_structured_terms: false,
                supports_vocabulary_terms: false,
                supports_translate_task: true,
            }
        );
        assert_eq!(
            ProviderEngine::Parakeet.capabilities(),
            ProviderCapabilities {
                shareable_remote: true,
                supports_initial_prompt: false,
                supports_structured_terms: false,
                supports_vocabulary_terms: false,
                supports_translate_task: false,
            }
        );
        assert_eq!(
            ProviderEngine::Soniox.capabilities(),
            ProviderCapabilities {
                shareable_remote: false,
                supports_initial_prompt: false,
                supports_structured_terms: true,
                supports_vocabulary_terms: false,
                supports_translate_task: false,
            }
        );
        assert_eq!(
            ProviderEngine::Openai.capabilities(),
            ProviderCapabilities {
                shareable_remote: false,
                supports_initial_prompt: true,
                supports_structured_terms: false,
                supports_vocabulary_terms: false,
                supports_translate_task: false,
            }
        );
        assert_eq!(
            ProviderEngine::Groq.capabilities(),
            ProviderCapabilities {
                shareable_remote: false,
                supports_initial_prompt: true,
                supports_structured_terms: false,
                supports_vocabulary_terms: false,
                supports_translate_task: false,
            }
        );
        assert_eq!(
            ProviderEngine::Deepgram.capabilities(),
            ProviderCapabilities {
                shareable_remote: false,
                supports_initial_prompt: false,
                supports_structured_terms: false,
                supports_vocabulary_terms: true,
                supports_translate_task: false,
            }
        );
        assert_eq!(
            ProviderEngine::Cohere.capabilities(),
            ProviderCapabilities {
                shareable_remote: false,
                supports_initial_prompt: false,
                supports_structured_terms: false,
                supports_vocabulary_terms: false,
                supports_translate_task: false,
            }
        );
        assert_eq!(
            ProviderEngine::Remote.capabilities(),
            ProviderCapabilities {
                shareable_remote: false,
                supports_initial_prompt: false,
                supports_structured_terms: false,
                supports_vocabulary_terms: false,
                supports_translate_task: true,
            }
        );
    }

    #[test]
    fn capability_invariants_are_pinned() {
        let engines = [
            ProviderEngine::Whisper,
            ProviderEngine::Parakeet,
            ProviderEngine::Soniox,
            ProviderEngine::Openai,
            ProviderEngine::Groq,
            ProviderEngine::Deepgram,
            ProviderEngine::Cohere,
            ProviderEngine::Remote,
        ];

        let initial_prompt_engines: Vec<_> = engines
            .iter()
            .copied()
            .filter(|engine| engine.capabilities().supports_initial_prompt)
            .collect();
        assert_eq!(
            initial_prompt_engines,
            vec![
                ProviderEngine::Whisper,
                ProviderEngine::Openai,
                ProviderEngine::Groq
            ]
        );

        let structured_terms_engines: Vec<_> = engines
            .iter()
            .copied()
            .filter(|engine| engine.capabilities().supports_structured_terms)
            .collect();
        assert_eq!(structured_terms_engines, vec![ProviderEngine::Soniox]);

        let shareable_remote_engines: Vec<_> = engines
            .iter()
            .copied()
            .filter(|engine| engine.capabilities().shareable_remote)
            .collect();
        assert_eq!(
            shareable_remote_engines,
            vec![ProviderEngine::Whisper, ProviderEngine::Parakeet]
        );

        let vocabulary_terms_engines: Vec<_> = engines
            .iter()
            .copied()
            .filter(|engine| engine.capabilities().supports_vocabulary_terms)
            .collect();
        assert_eq!(vocabulary_terms_engines, vec![ProviderEngine::Deepgram]);

        let translate_task_engines: Vec<_> = engines
            .iter()
            .copied()
            .filter(|engine| engine.capabilities().supports_translate_task)
            .collect();
        assert_eq!(
            translate_task_engines,
            vec![ProviderEngine::Whisper, ProviderEngine::Remote]
        );
    }
}
