//! Cloud speech-to-text provider seam.
//!
//! Single source of truth for curated cloud STT providers. Each provider owns
//! its HTTP transcription flow and key-validation in its own submodule; this
//! module exposes a data-driven `CloudProvider` enum used by the model catalog,
//! engine resolution, settings normalization, recognition availability, the
//! tray, and the STT key commands.
//!
//! API keys live in the encrypted secure store under `stt_api_key_<id>`.

mod adapters;
mod soniox_app;
pub(crate) mod ws_handoff;

pub(crate) use deepgram::is_nova3 as is_deepgram_nova3;
pub(crate) use soniox_app::{
    cleanup_stored, storage_counts, SonioxCleanupResult, SonioxStorageCounts,
};
pub use voicetypr_cloud_stt::CloudTranscript;
pub(crate) use voicetypr_cloud_stt::{
    assemblyai, cohere, common, deepgram, deepgram_ws, gemini, gemini_ws, groq, muse, openai,
    openai_ws, soniox, soniox_ws, ws_session,
};

use std::collections::HashMap;
use std::path::Path;
use tauri::AppHandle;
use tauri_plugin_store::StoreExt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudProvider {
    Soniox,
    Openai,
    Groq,
    Deepgram,
    Cohere,
    Gemini,
    Muse,
    AssemblyAi,
}

/// Settings-store key for the per-provider selected API model map.
pub const CLOUD_STT_MODELS_BY_PROVIDER_KEY: &str = "cloud_stt_models_by_provider";

/// Curated cloud STT model exposed to the UI and used at request time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct CloudSttModel {
    pub id: &'static str,
    pub display_name: &'static str,
}

const SONIOX_MODELS: &[CloudSttModel] = &[CloudSttModel {
    id: "stt-async-v6",
    display_name: "Soniox v6",
}];

const OPENAI_MODELS: &[CloudSttModel] = &[CloudSttModel {
    id: "gpt-transcribe",
    display_name: "GPT Transcribe",
}];

const GROQ_MODELS: &[CloudSttModel] = &[
    CloudSttModel {
        id: "whisper-large-v3-turbo",
        display_name: "Whisper Large v3 Turbo",
    },
    CloudSttModel {
        id: "whisper-large-v3",
        display_name: "Whisper Large v3",
    },
];

const DEEPGRAM_MODELS: &[CloudSttModel] = &[CloudSttModel {
    id: "nova-3",
    display_name: "Nova 3",
}];

const COHERE_MODELS: &[CloudSttModel] = &[
    CloudSttModel {
        id: "cohere-transcribe-2.0",
        display_name: "Cohere Transcribe 2",
    },
    CloudSttModel {
        id: "cohere-transcribe-2.0-nano",
        display_name: "Cohere Transcribe 2 Nano",
    },
];

const GEMINI_MODELS: &[CloudSttModel] = &[CloudSttModel {
    id: "gemini-transcribe-1",
    display_name: "Gemini Transcribe 1",
}];

const MUSE_MODELS: &[CloudSttModel] = &[CloudSttModel {
    id: "muse-voice-transcribe-1.0",
    display_name: "Muse Voice Transcribe 1.0",
}];

const ASSEMBLYAI_MODELS: &[CloudSttModel] = &[CloudSttModel {
    id: "assemblyai-stt-3-7",
    display_name: "AssemblyAI 3.7",
}];

/// Saved API model ids that now run as their successor. Soniox retired v5;
/// Cohere recommends Transcribe 2 over its first-generation model, which was
/// the only Cohere entry this app offered (docs.cohere.com/docs/transcribe);
/// Gemini's preview id was renamed for the curated Transcribe 1 release;
/// AssemblyAI superseded Universal-3 Pro and Universal-2 with AssemblyAI 3.7;
/// Deepgram Nova 3 covers every language Nova 2 does in the app's table.
const MODEL_SUCCESSORS: &[(CloudProvider, &str, &str)] = &[
    (CloudProvider::Soniox, "stt-async-v5", "stt-async-v6"),
    (
        CloudProvider::Cohere,
        "cohere-transcribe-03-2026",
        "cohere-transcribe-2.0",
    ),
    (
        CloudProvider::Gemini,
        "gemini-3.5-transcribe",
        "gemini-transcribe-1",
    ),
    (
        CloudProvider::AssemblyAi,
        "universal-3-pro",
        "assemblyai-stt-3-7",
    ),
    (CloudProvider::Deepgram, "nova-2", "nova-3"),
    (
        CloudProvider::AssemblyAi,
        "universal-2",
        "assemblyai-stt-3-7",
    ),
];

impl CloudProvider {
    /// Catalog order: all curated providers.
    pub const ALL: &'static [CloudProvider] = &[
        Self::Soniox,
        Self::Openai,
        Self::Groq,
        Self::Deepgram,
        Self::Cohere,
        Self::Gemini,
        Self::Muse,
        Self::AssemblyAi,
    ];

    /// Canonical engine/model id used across settings, catalog, and the wire.
    pub fn id(self) -> &'static str {
        match self {
            Self::Soniox => "soniox",
            Self::Openai => "openai",
            Self::Groq => "groq",
            Self::Deepgram => "deepgram",
            Self::Cohere => "cohere",
            Self::Gemini => "gemini",
            Self::Muse => "muse",
            Self::AssemblyAi => "assemblyai",
        }
    }

    /// Resolve a provider from an engine/model id (trimmed, case-insensitive).
    pub fn from_id(value: &str) -> Option<Self> {
        match value.trim().to_lowercase().as_str() {
            "soniox" => Some(Self::Soniox),
            "openai" => Some(Self::Openai),
            "groq" => Some(Self::Groq),
            "deepgram" => Some(Self::Deepgram),
            "cohere" => Some(Self::Cohere),
            "gemini" => Some(Self::Gemini),
            "muse" => Some(Self::Muse),
            "assemblyai" => Some(Self::AssemblyAi),
            _ => None,
        }
    }

    /// Human-readable provider name (no suffix).
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Soniox => "Soniox",
            Self::Openai => "OpenAI",
            Self::Groq => "Groq",
            Self::Deepgram => "Deepgram",
            Self::Cohere => "Cohere",
            Self::Gemini => "Gemini",
            Self::Muse => "Meta Muse",
            Self::AssemblyAi => "AssemblyAI",
        }
    }

    /// Curated API models for this provider. First entry is the default.
    pub fn available_models(self) -> &'static [CloudSttModel] {
        match self {
            Self::Soniox => SONIOX_MODELS,
            Self::Openai => OPENAI_MODELS,
            Self::Groq => GROQ_MODELS,
            Self::Deepgram => DEEPGRAM_MODELS,
            Self::Cohere => COHERE_MODELS,
            Self::Gemini => GEMINI_MODELS,
            Self::Muse => MUSE_MODELS,
            Self::AssemblyAi => ASSEMBLYAI_MODELS,
        }
    }

    /// First catalog entry; used when nothing is stored or the stored id is invalid.
    pub fn default_model(self) -> &'static CloudSttModel {
        &self.available_models()[0]
    }

    /// The catalog id a superseded saved id now runs as.
    fn successor(self, model_id: &str) -> Option<&'static str> {
        MODEL_SUCCESSORS
            .iter()
            .find(|(provider, old, _)| *provider == self && *old == model_id)
            .map(|(_, _, new)| *new)
    }

    /// Catalog lookup, accepting a superseded id as an alias of its successor.
    /// Returning the canonical entry also makes stale settings saves write it.
    pub fn model_by_id(self, model_id: &str) -> Option<&'static CloudSttModel> {
        let model_id = model_id.trim();
        let model_id = self.successor(model_id).unwrap_or(model_id);
        self.available_models()
            .iter()
            .find(|model| model.id == model_id)
    }

    /// Accept only catalog ids; missing or invalid legacy values fall back to the default.
    pub fn resolve_model_id(self, stored: Option<&str>) -> &'static str {
        stored
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .and_then(|id| self.model_by_id(id))
            .map(|model| model.id)
            .unwrap_or_else(|| self.default_model().id)
    }

    /// A concrete API model is pinned. Provider aliases still follow Settings.
    pub(crate) fn execution_model_id(
        self,
        requested: &str,
        selected: impl FnOnce() -> &'static str,
    ) -> &'static str {
        self.model_by_id(requested).map_or_else(selected, |m| m.id)
    }

    /// Soniox has one API model. Report its executed id, not the caller's
    /// provider shorthand or superseded alias; other providers report the
    /// catalog id a pinned model runs as, and keep their shorthand otherwise.
    pub fn canonical_model_id(self, requested: &str) -> &str {
        if self == Self::Soniox {
            self.resolve_model_id(Some(requested))
        } else {
            self.model_by_id(requested)
                .map_or(requested, |model| model.id)
        }
    }

    /// Selected API model for this provider from `cloud_stt_models_by_provider`.
    pub fn selected_model<R: tauri::Runtime>(self, app: &AppHandle<R>) -> &'static CloudSttModel {
        let stored = read_stored_cloud_stt_model_id(app, self.id());
        self.model_by_id(self.resolve_model_id(stored.as_deref()))
            .unwrap_or_else(|| self.default_model())
    }

    /// Display label for menus/history, e.g. `Soniox (Cloud)`.
    pub fn cloud_label(self) -> String {
        format!("{} (Cloud)", self.display_name())
    }

    /// Secure-store key under which this provider's API key is persisted.
    pub fn key_name(self) -> &'static str {
        match self {
            Self::Soniox => "stt_api_key_soniox",
            Self::Openai => "stt_api_key_openai",
            Self::Groq => "stt_api_key_groq",
            Self::Deepgram => "stt_api_key_deepgram",
            Self::Cohere => "stt_api_key_cohere",
            Self::Gemini => "stt_api_key_gemini",
            Self::Muse => "stt_api_key_muse",
            Self::AssemblyAi => "stt_api_key_assemblyai",
        }
    }

    /// HTTPS origin whose connection transcription will reuse.
    pub fn base_origin(self) -> &'static str {
        match self {
            Self::Soniox => "https://api.soniox.com",
            Self::Openai => "https://api.openai.com",
            Self::Groq => "https://api.groq.com",
            Self::Deepgram => "https://api.deepgram.com",
            Self::Cohere => "https://api.cohere.com",
            Self::Gemini => "https://generativelanguage.googleapis.com",
            Self::Muse => "https://api.meta.ai",
            Self::AssemblyAi => assemblyai::DEFAULT_BASE_URL,
        }
    }

    /// Pre-warm the connection so the next transcription reuses a hot pool.
    pub async fn warm_up(self) {
        if crate::enterprise_policy::current().blocks_cloud_stt() {
            return;
        }
        common::warm_origin(self.base_origin()).await;
    }

    /// Catalog speed hint (0-9, higher = faster).
    pub fn speed_score(self) -> u8 {
        match self {
            Self::Soniox => 8,
            Self::Openai => 7,
            Self::Groq => 9,
            Self::Deepgram => 9,
            Self::Cohere => 6,
            Self::Gemini => 7,
            Self::Muse => 5,
            Self::AssemblyAi => 7,
        }
    }

    /// Catalog accuracy hint (0-9, higher = better).
    pub fn accuracy_score(self) -> u8 {
        match self {
            Self::Soniox => 9,
            Self::Openai => 9,
            Self::Groq => 8,
            Self::Deepgram => 8,
            Self::Cohere => 8,
            Self::Gemini => 9,
            Self::Muse => 8,
            Self::AssemblyAi => 8,
        }
    }

    /// Validate an API key against the provider (no persistence).
    pub async fn validate_key(self, api_key: &str) -> Result<(), String> {
        if crate::enterprise_policy::current().blocks_cloud_stt() {
            return Err(crate::enterprise_policy::CLOUD_STT_BLOCKED.to_string());
        }
        let key = api_key.trim();
        if key.is_empty() {
            return Err("API key cannot be empty".to_string());
        }
        match self {
            Self::Soniox => Box::pin(soniox::validate_key(key)).await,
            Self::Openai => Box::pin(openai::validate_key(key)).await,
            Self::Groq => Box::pin(groq::validate_key(key)).await,
            Self::Deepgram => Box::pin(deepgram::validate_key(key)).await,
            Self::Cohere => Box::pin(cohere::validate_key(key)).await,
            Self::Gemini => Box::pin(gemini::validate_key(key)).await,
            Self::Muse => Box::pin(muse::validate_key(key)).await,
            Self::AssemblyAi => Box::pin(assemblyai::validate_key(key)).await,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn transcribe_typed(
        self,
        app: &AppHandle,
        api_key: &str,
        model: &str,
        audio_path: &Path,
        language: Option<&str>,
        spoken_languages: &[String],
        vocabulary: &crate::writing::WritingSettings,
    ) -> Result<CloudTranscript, common::SttError> {
        ensure_cloud_allowed()?;
        match self {
            Self::Soniox => {
                let model = self.resolve_model_id(Some(model));
                let result = Box::pin(soniox_app::transcribe_typed(
                    app,
                    api_key,
                    model,
                    audio_path,
                    language,
                    spoken_languages,
                    vocabulary,
                ))
                .await;
                if result.is_ok() {
                    log::debug!("provider=Soniox transport=rest model={model} finished=true");
                }
                result.map(CloudTranscript::from)
            }
            Self::Openai => {
                let (prompt, keywords) =
                    adapters::compile_openai_vocab(model, vocabulary, language);
                Box::pin(openai::transcribe_typed(
                    api_key,
                    model,
                    audio_path,
                    language,
                    prompt.as_deref(),
                    &keywords,
                ))
                .await
            }
            Self::Groq => {
                let prompt = crate::writing::cloud_prompt(
                    vocabulary,
                    language,
                    common::TRANSCRIPTION_PROMPT_MAX_BYTES,
                );
                Box::pin(groq::transcribe_typed(
                    api_key,
                    model,
                    audio_path,
                    language,
                    prompt.as_deref(),
                ))
                .await
            }
            Self::Deepgram => {
                let keyterms = crate::writing::compile_deepgram_keyterms(vocabulary, language);
                let paragraphs = crate::commands::settings::read_transcript_paragraphs(app);
                Box::pin(deepgram::transcribe_typed(
                    api_key, model, audio_path, language, &keyterms, paragraphs,
                ))
                .await
                .map(CloudTranscript::from)
            }
            Self::Cohere => Box::pin(cohere::transcribe_typed(
                api_key, model, audio_path, language,
            ))
            .await
            .map(CloudTranscript::from),
            Self::Gemini => {
                let vocab =
                    crate::writing::effective_vocabulary_terms(vocabulary, language).join("\n");
                Box::pin(gemini::transcribe_typed(
                    api_key,
                    model,
                    audio_path,
                    language,
                    spoken_languages,
                    &vocab,
                    crate::commands::settings::read_gemini_native_cleanup(app),
                ))
                .await
            }
            Self::Muse => {
                Box::pin(adapters::muse_transcribe_typed_at(
                    None,
                    api_key,
                    audio_path,
                    language,
                    Some(vocabulary),
                ))
                .await
            }
            Self::AssemblyAi => {
                let keyterms =
                    crate::writing::compile_assemblyai_rest_keyterms(vocabulary, language, model);
                Box::pin(assemblyai::transcribe_typed(
                    api_key, model, audio_path, language, &keyterms,
                ))
                .await
            }
        }
    }

    /// Transcribe `audio_path` with diarization using the stored API key.
    ///
    /// Providers that support diarization (Deepgram, Soniox) fill `words`; others
    /// return an empty `words` vec and the plain transcript text.
    pub async fn transcribe_diarized(
        self,
        app: &AppHandle,
        requested_model: &str,
        audio_path: &Path,
        language: Option<&str>,
        spoken_languages: &[String],
    ) -> Result<CloudTranscript, String> {
        let key = crate::secure_store::secure_get(app, self.key_name())?
            .ok_or_else(|| format!("{} API key not set", self.display_name()))?;
        let model = self.execution_model_id(requested_model, || self.selected_model(app).id);
        self.transcribe_typed_diarized(app, &key, model, audio_path, language, spoken_languages)
            .await
            .map_err(|e| e.message(self.display_name()))
    }

    pub(crate) async fn transcribe_typed_diarized(
        self,
        app: &AppHandle,
        api_key: &str,
        model: &'static str,
        audio_path: &Path,
        language: Option<&str>,
        spoken_languages: &[String],
    ) -> Result<CloudTranscript, common::SttError> {
        ensure_cloud_allowed()?;
        match self {
            Self::Deepgram => {
                let keyterms = crate::writing::compile_deepgram_keyterms(
                    &crate::writing::vocabulary_scope::load(app, None).unwrap_or_default(),
                    language,
                );
                Box::pin(deepgram::transcribe_typed_diarized(
                    api_key, model, audio_path, language, &keyterms,
                ))
                .await
            }
            Self::Soniox => {
                Box::pin(soniox_app::transcribe_typed_diarized(
                    app,
                    api_key,
                    model,
                    audio_path,
                    language,
                    spoken_languages,
                ))
                .await
            }
            Self::AssemblyAi => {
                let vocab = crate::writing::vocabulary_scope::load(app, None).unwrap_or_default();
                let keyterms =
                    crate::writing::compile_assemblyai_rest_keyterms(&vocab, language, model);
                Box::pin(assemblyai::transcribe_diarized_typed(
                    api_key, model, audio_path, language, &keyterms,
                ))
                .await
            }
            _ => {
                let vocab = crate::writing::vocabulary_scope::load(app, None).unwrap_or_default();
                Box::pin(self.transcribe_typed(
                    app,
                    api_key,
                    model,
                    audio_path,
                    language,
                    spoken_languages,
                    &vocab,
                ))
                .await
            }
        }
    }
}

fn ensure_cloud_allowed() -> Result<(), common::SttError> {
    if crate::enterprise_policy::current().blocks_cloud_stt() {
        return Err(common::SttError::PolicyBlocked);
    }
    Ok(())
}

pub(crate) fn stored_models_by_provider<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
) -> HashMap<String, String> {
    store
        .get(CLOUD_STT_MODELS_BY_PROVIDER_KEY)
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default()
}

fn read_stored_cloud_stt_model_id<R: tauri::Runtime>(
    app: &AppHandle<R>,
    provider_id: &str,
) -> Option<String> {
    let store = app.store("settings").ok()?;
    stored_models_by_provider(&store).get(provider_id).cloned()
}

/// The superseded-model migration as store operations, so a transactional
/// settings save can stage and roll it back with the rest of its changes.
pub(crate) fn superseded_model_changes<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
) -> Vec<(&'static str, Option<serde_json::Value>)> {
    let Some(mut models) = store.get(CLOUD_STT_MODELS_BY_PROVIDER_KEY) else {
        return Vec::new();
    };
    let mut changed = false;
    for (provider, old, new) in MODEL_SUCCESSORS {
        if models
            .get(provider.id())
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            == Some(*old)
        {
            models[provider.id()] = serde_json::json!(new);
            changed = true;
        }
    }
    changed
        .then_some((CLOUD_STT_MODELS_BY_PROVIDER_KEY, Some(models)))
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests;
