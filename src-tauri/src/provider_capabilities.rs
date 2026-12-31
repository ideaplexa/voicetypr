//! Single source of truth for transcription engine behavior flags.
//!
//! This module is for transcription engine capabilities only. It is not UI metadata, a model
//! catalog, or formatting-LLM provider data. Context byte limits intentionally live in
//! `writing.rs`'s `ProviderContextTarget`, not here.

pub(crate) mod command;
mod resolve;
pub use resolve::{
    effective_stream_capabilities, parakeet_preview_admitted, resolve, DeliveryMode, PrivacyFact,
    ResolvedCapability, VocabularyStrategy,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderEngine {
    TinyAsr,
    Whisper,
    Parakeet,
    Soniox,
    Openai,
    Groq,
    Deepgram,
    Cohere,
    Gemini,
    Muse,
    AssemblyAi,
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

/// Device-local consent for each separately billed live model.
#[derive(Clone, Copy, Default)]
pub struct LiveOptIns {
    pub openai: bool,
    pub gemini: bool,
}

impl LiveOptIns {
    pub fn allows(self, engine: ProviderEngine) -> bool {
        match engine {
            ProviderEngine::Openai => self.openai,
            ProviderEngine::Gemini => self.gemini,
            _ => false,
        }
    }
}

impl ProviderEngine {
    pub fn from_engine_str(engine: &str) -> Option<Self> {
        match engine.trim().to_ascii_lowercase().as_str() {
            "tinyasr" => Some(Self::TinyAsr),
            "whisper" => Some(Self::Whisper),
            "parakeet" => Some(Self::Parakeet),
            "soniox" => Some(Self::Soniox),
            "openai" => Some(Self::Openai),
            "groq" => Some(Self::Groq),
            "deepgram" => Some(Self::Deepgram),
            "cohere" => Some(Self::Cohere),
            "gemini" => Some(Self::Gemini),
            "muse" => Some(Self::Muse),
            "assemblyai" => Some(Self::AssemblyAi),
            "remote" => Some(Self::Remote),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::TinyAsr => "tinyasr",
            Self::Whisper => "whisper",
            Self::Parakeet => "parakeet",
            Self::Soniox => "soniox",
            Self::Openai => "openai",
            Self::Groq => "groq",
            Self::Deepgram => "deepgram",
            Self::Cohere => "cohere",
            Self::Gemini => "gemini",
            Self::Muse => "muse",
            Self::AssemblyAi => "assemblyai",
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
            Self::TinyAsr | Self::Deepgram => ProviderCapabilities {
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
            Self::Gemini => ProviderCapabilities {
                shareable_remote: false,
                supports_initial_prompt: false,
                supports_structured_terms: false,
                supports_vocabulary_terms: true,
                supports_translate_task: false,
            },
            Self::Muse => ProviderCapabilities {
                shareable_remote: false,
                supports_initial_prompt: false,
                supports_structured_terms: false,
                supports_vocabulary_terms: true,
                supports_translate_task: false,
            },
            Self::AssemblyAi => ProviderCapabilities {
                shareable_remote: false,
                supports_initial_prompt: false,
                supports_structured_terms: false,
                supports_vocabulary_terms: true,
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
    /// Most saved words one take biases toward in this language.
    pub max_words: usize,
}

/// Languages and list sizes where biasing is on (VOIC-47). A size is enabled
/// only when, with 20/100/500 absent entries, all three hold for all-word harm
/// in WER points: the held-out upper 95% bound is at most 0.15, it stays at
/// most 0.15 with any single clip removed, and the dev point estimate is at
/// most 0.15. The cap is the largest passing size and is lifted only on a
/// larger held-out set. Numbers below are (held-out upper, one-out upper, dev)
/// at the cap, then at the first failing size. Bonus and floor were chosen on
/// dev; for de and it no dev setting passed the old gate, so theirs is the dev
/// setting with the smallest worst-case harm. A language missing here is not
/// biased.
const OWN_BIAS_LANGUAGES: &[(&str, BiasSettings)] = &[
    // 500: (0.040, 0.041, 0.076); 1,000 held-out clips.
    ("en", bias(4.0, 500)),
    // 500: (0.028, 0.028, 0.087).
    ("de", bias(2.0, 500)),
    // 100: (0.000, 0.000, 0.028); 500 fails: (0.125, 0.1503, 0.000).
    ("es", bias(4.0, 100)),
    // 500: (0.094, 0.095, 0.026).
    ("fr", bias(2.0, 500)),
    // 100: (0.000, 0.000, 0.000); 500 fails: (0.115, 0.116, 0.156).
    ("it", bias(2.0, 100)),
    // 500: (0.075, 0.075, 0.057).
    ("pt", bias(4.0, 500)),
    // 500: (0.000, 0.000, 0.000).
    ("nl", bias(4.0, 500)),
    // 500: (0.050, 0.051, 0.000).
    ("pl", bias(2.0, 500)),
];

const fn bias(token_bonus: f32, max_words: usize) -> BiasSettings {
    BiasSettings {
        token_bonus,
        acoustic_floor: -4.0,
        max_words,
    }
}

pub(crate) const ULTRA_PERSONAL_CAP: usize = 25;

pub(crate) fn parakeet_bias_enabled<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> bool {
    use tauri_plugin_store::StoreExt;
    app.store("settings")
        .ok()
        .is_some_and(|store| crate::commands::settings::load_parakeet_vocabulary_bias(&store))
}

/// The backend is absent when the Labs opt-in is off.
pub(crate) fn parakeet_bias_limit(
    model: &str,
    backend: Option<ParakeetBackend>,
    language: Option<&str>,
) -> usize {
    if !crate::parakeet::models::is_v3_family(model) {
        return 0;
    }
    match backend {
        Some(ParakeetBackend::Sidecar) if model == "parakeet-ultra" => ULTRA_PERSONAL_CAP,
        Some(backend) => parakeet_vocabulary_bias(backend, language).map_or(0, |s| s.max_words),
        None => 0,
    }
}

/// Calibrated Rust decoder settings. FluidAudio manages its own weights.
pub fn parakeet_vocabulary_bias(
    backend: ParakeetBackend,
    language: Option<&str>,
) -> Option<BiasSettings> {
    if backend == ParakeetBackend::Sidecar {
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
            ProviderEngine::Gemini,
            ProviderEngine::Muse,
            ProviderEngine::AssemblyAi,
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
        // FluidAudio manages its own per-token weights.
        for language in [Some("en"), Some("de"), None] {
            assert_eq!(
                parakeet_vocabulary_bias(ParakeetBackend::Sidecar, language),
                None
            );
            assert_eq!(
                parakeet_vocabulary_bias(ParakeetBackend::Ort, language),
                parakeet_vocabulary_bias(ParakeetBackend::Own, language)
            );
        }
        let english = Some(BiasSettings {
            token_bonus: 4.0,
            acoustic_floor: -4.0,
            max_words: 500,
        });
        for language in ["en", "EN", "en-US", " en_gb "] {
            assert_eq!(
                parakeet_vocabulary_bias(ParakeetBackend::Own, Some(language)),
                english
            );
        }
        for (language, token_bonus, max_words) in [
            ("de", 2.0, 500),
            ("es", 4.0, 100),
            ("fr", 2.0, 500),
            ("it", 2.0, 100),
            ("pt", 4.0, 500),
            ("nl", 4.0, 500),
            ("pl", 2.0, 500),
        ] {
            assert_eq!(
                parakeet_vocabulary_bias(ParakeetBackend::Own, Some(language)),
                Some(BiasSettings {
                    token_bonus,
                    acoustic_floor: -4.0,
                    max_words,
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
    fn own_bias_language_caps_match_dictionary_pack_budgets() {
        for language in ["en", "de", "fr", "pt", "nl", "pl", "es", "it"] {
            let settings = parakeet_vocabulary_bias(ParakeetBackend::Own, Some(language)).unwrap();
            assert_eq!(
                settings.max_words,
                transcript_text::packs::vocabulary_budget(Some(language)),
                "{language}"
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
        for engine in [
            ProviderEngine::Gemini,
            ProviderEngine::Muse,
            ProviderEngine::AssemblyAi,
        ] {
            assert_eq!(
                engine.capabilities(),
                ProviderCapabilities {
                    shareable_remote: false,
                    supports_initial_prompt: false,
                    supports_structured_terms: false,
                    supports_vocabulary_terms: true,
                    supports_translate_task: false,
                }
            );
        }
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
            ProviderEngine::Gemini,
            ProviderEngine::Muse,
            ProviderEngine::AssemblyAi,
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
        assert_eq!(
            vocabulary_terms_engines,
            vec![
                ProviderEngine::Deepgram,
                ProviderEngine::Gemini,
                ProviderEngine::Muse,
                ProviderEngine::AssemblyAi,
            ]
        );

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
