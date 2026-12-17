//! Cloud speech-to-text provider seam.
//!
//! Single source of truth for curated cloud STT providers. Each provider owns
//! its HTTP transcription flow and key-validation in its own submodule; this
//! module exposes a data-driven `CloudProvider` enum used by the model catalog,
//! engine resolution, settings normalization, recognition availability, the
//! tray, and the STT key commands.
//!
//! API keys live in the encrypted secure store under `stt_api_key_<id>`.

mod cohere;
pub(crate) mod common;
mod deepgram;
pub(crate) mod gemini;
mod groq;
mod openai;
mod soniox;
mod soniox_tokens;
mod ws_audio;
pub(crate) mod ws_session;
// Realtime (WebSocket) streaming path — reachable from the recorder tap factory
// in commands::audio (plan 043).
pub(crate) mod deepgram_rt;
pub(crate) mod deepgram_ws;
pub(crate) mod muse;
pub(crate) mod soniox_rt;
pub(crate) mod soniox_ws;
pub(crate) use soniox::{cleanup_stored, storage_counts, SonioxCleanupResult, SonioxStorageCounts};

use crate::transcription::TranscriptionWord;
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
}

/// Transcript returned by a cloud provider, optionally with per-word speaker data.
#[derive(Debug, Clone)]
pub struct CloudTranscript {
    pub text: String,
    pub words: Vec<TranscriptionWord>,
    /// True only when the adapter actually sent the style hint in its prompt.
    pub(crate) whisper_style_hint_sent: bool,
}

impl From<String> for CloudTranscript {
    fn from(text: String) -> Self {
        Self {
            text,
            words: vec![],
            whisper_style_hint_sent: false,
        }
    }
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

const DEEPGRAM_MODELS: &[CloudSttModel] = &[
    CloudSttModel {
        id: "nova-3",
        display_name: "Nova 3",
    },
    CloudSttModel {
        id: "nova-2",
        display_name: "Nova 2",
    },
];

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

/// Saved API model ids that now run as their successor. Soniox retired v5;
/// Cohere recommends Transcribe 2 over its first-generation model, which was
/// the only Cohere entry this app offered (docs.cohere.com/docs/transcribe);
/// Gemini's preview id was renamed for the curated Transcribe 1 release.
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
        }
    }

    /// Pre-warm the connection so the next transcription reuses a hot pool.
    pub async fn warm_up(self) {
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
        }
    }

    /// Validate an API key against the provider (no persistence).
    pub async fn validate_key(self, api_key: &str) -> Result<(), String> {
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
        }
    }

    pub(crate) async fn transcribe_typed(
        self,
        app: &AppHandle,
        api_key: &str,
        model: &str,
        audio_path: &Path,
        language: Option<&str>,
        vocabulary: &crate::writing::WritingSettings,
    ) -> Result<CloudTranscript, common::SttError> {
        match self {
            Self::Soniox => {
                let model = self.resolve_model_id(Some(model));
                let result = Box::pin(soniox::transcribe_typed(
                    app, api_key, model, audio_path, language, vocabulary,
                ))
                .await;
                if result.is_ok() {
                    log::debug!("provider=Soniox transport=rest model={model} finished=true");
                }
                result.map(CloudTranscript::from)
            }
            Self::Openai => {
                Box::pin(openai::transcribe_typed(
                    api_key, model, audio_path, language, vocabulary,
                ))
                .await
            }
            Self::Groq => {
                Box::pin(groq::transcribe_typed(
                    api_key, model, audio_path, language, vocabulary,
                ))
                .await
            }
            Self::Deepgram => Box::pin(deepgram::transcribe_typed(
                app, api_key, model, audio_path, language, vocabulary,
            ))
            .await
            .map(CloudTranscript::from),
            Self::Cohere => Box::pin(cohere::transcribe_typed(
                app, api_key, model, audio_path, language,
            ))
            .await
            .map(CloudTranscript::from),
            Self::Gemini => {
                Box::pin(gemini::transcribe_typed(
                    api_key,
                    model,
                    audio_path,
                    language,
                    Some(vocabulary),
                ))
                .await
            }
            Self::Muse => {
                Box::pin(muse::transcribe_typed(
                    api_key,
                    audio_path,
                    language,
                    Some(vocabulary),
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
    ) -> Result<CloudTranscript, String> {
        let key = crate::secure_store::secure_get(app, self.key_name())?
            .ok_or_else(|| format!("{} API key not set", self.display_name()))?;
        let model = self.execution_model_id(requested_model, || self.selected_model(app).id);
        self.transcribe_typed_diarized(app, &key, model, audio_path, language)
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
    ) -> Result<CloudTranscript, common::SttError> {
        match self {
            Self::Deepgram => {
                Box::pin(deepgram::transcribe_typed_diarized(
                    app, api_key, model, audio_path, language,
                ))
                .await
            }
            Self::Soniox => {
                Box::pin(soniox::transcribe_typed_diarized(
                    app, api_key, model, audio_path, language,
                ))
                .await
            }
            _ => {
                let vocab = crate::writing::vocabulary_scope::load(app, None).unwrap_or_default();
                Box::pin(self.transcribe_typed(app, api_key, model, audio_path, language, &vocab))
                    .await
            }
        }
    }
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
mod tests {
    use super::*;

    #[test]
    fn soniox_v5_selection_resolves_to_v6() {
        let soniox = CloudProvider::Soniox;
        assert_eq!(
            soniox.resolve_model_id(Some("stt-async-v5")),
            "stt-async-v6"
        );
        assert_eq!(
            soniox.resolve_model_id(Some(" stt-async-v5 ")),
            "stt-async-v6"
        );
        assert_eq!(
            soniox.model_by_id("stt-async-v5"),
            soniox.model_by_id("stt-async-v6")
        );
        assert!(CloudProvider::Openai.model_by_id("stt-async-v5").is_none());
    }

    #[test]
    fn a_saved_first_generation_cohere_model_runs_as_transcribe_2() {
        let cohere = CloudProvider::Cohere;
        assert_eq!(cohere.resolve_model_id(None), "cohere-transcribe-2.0");
        for saved in ["cohere-transcribe-03-2026", " cohere-transcribe-03-2026 "] {
            assert_eq!(
                cohere.resolve_model_id(Some(saved)),
                "cohere-transcribe-2.0"
            );
        }
        assert_eq!(
            cohere.resolve_model_id(Some("cohere-transcribe-2.0-nano")),
            "cohere-transcribe-2.0-nano",
            "Nano is a choice of its own, not an alias"
        );
        assert_eq!(
            cohere.execution_model_id("cohere-transcribe-03-2026", || "cohere-transcribe-2.0-nano"),
            "cohere-transcribe-2.0",
            "a request pinned to the old id runs Transcribe 2"
        );
        assert_eq!(
            cohere.execution_model_id(" cohere-transcribe-2.0-nano ", || "cohere-transcribe-2.0"),
            "cohere-transcribe-2.0-nano",
            "a pinned Nano runs Nano, not the saved model"
        );
        assert_eq!(
            cohere.execution_model_id("cohere", || "cohere-transcribe-2.0-nano"),
            "cohere-transcribe-2.0-nano"
        );
        assert_eq!(
            cohere.canonical_model_id("cohere-transcribe-03-2026"),
            "cohere-transcribe-2.0",
            "a pinned old id is reported as the model that ran"
        );
        assert_eq!(cohere.canonical_model_id("cohere"), "cohere");
        assert!(CloudProvider::Deepgram
            .model_by_id("cohere-transcribe-03-2026")
            .is_none());
    }

    #[test]
    fn legacy_gemini_selection_resolves_to_transcribe_1() {
        let gemini = CloudProvider::Gemini;
        assert_eq!(gemini.resolve_model_id(None), "gemini-transcribe-1");
        assert_eq!(
            gemini.resolve_model_id(Some(" gemini-3.5-transcribe ")),
            "gemini-transcribe-1"
        );
        assert_eq!(
            gemini.canonical_model_id("gemini-3.5-transcribe"),
            "gemini-transcribe-1"
        );
        assert!(CloudProvider::Muse
            .model_by_id("gemini-3.5-transcribe")
            .is_none());
    }

    #[tokio::test]
    async fn settings_save_moves_a_saved_cohere_model_to_transcribe_2_and_keeps_nano() {
        let dir = tempfile::tempdir().unwrap();
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        for (saved, expected) in [
            ("cohere-transcribe-03-2026", "cohere-transcribe-2.0"),
            ("cohere-transcribe-2.0-nano", "cohere-transcribe-2.0-nano"),
        ] {
            let path = dir.path().join(format!("settings-{expected}"));
            let store = tauri_plugin_store::StoreBuilder::new(app.handle(), &path)
                .build()
                .unwrap();
            store.set(
                CLOUD_STT_MODELS_BY_PROVIDER_KEY,
                serde_json::json!({
                    "cohere": saved,
                    "soniox": "stt-async-v5",
                    "gemini": "gemini-3.5-transcribe"
                }),
            );
            crate::commands::settings::persist_generic_settings(&store)
                .await
                .unwrap();
            let written: serde_json::Value =
                serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            assert_eq!(
                written[CLOUD_STT_MODELS_BY_PROVIDER_KEY],
                serde_json::json!({
                    "cohere": expected,
                    "soniox": "stt-async-v6",
                    "gemini": "gemini-transcribe-1"
                })
            );
        }
    }

    #[test]
    fn requested_cloud_model_wins_over_the_saved_one() {
        let deepgram = CloudProvider::Deepgram;
        assert_eq!(deepgram.execution_model_id("nova-2", || "nova-3"), "nova-2");
        assert_eq!(
            deepgram.execution_model_id("deepgram", || "nova-2"),
            "nova-2"
        );
    }

    #[tokio::test]
    async fn settings_save_migrates_soniox_even_when_another_provider_is_active() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings");
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let store = tauri_plugin_store::StoreBuilder::new(app.handle(), &path)
            .build()
            .unwrap();
        store.set("current_model", serde_json::json!("openai"));
        store.set("current_model_engine", serde_json::json!("openai"));
        store.set(
            CLOUD_STT_MODELS_BY_PROVIDER_KEY,
            serde_json::json!({
                "soniox": "stt-async-v5", "openai": "gpt-4o-mini-transcribe", "future": "custom"
            }),
        );
        let history_path = dir.path().join("history.json");
        let history = br#"[{"model":"stt-async-v5","text":"historical"}]"#;
        std::fs::write(&history_path, history).unwrap();
        assert_eq!(
            CloudProvider::Soniox.resolve_model_id(
                stored_models_by_provider(&store)
                    .get("soniox")
                    .map(String::as_str)
            ),
            "stt-async-v6"
        );
        // Reading the old selection does not mutate the store.
        assert_eq!(
            store.get(CLOUD_STT_MODELS_BY_PROVIDER_KEY).unwrap()["soniox"],
            "stt-async-v5"
        );
        crate::commands::settings::persist_generic_settings(&store)
            .await
            .unwrap();
        crate::commands::settings::persist_generic_settings(&store)
            .await
            .unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(
            saved[CLOUD_STT_MODELS_BY_PROVIDER_KEY],
            serde_json::json!({
                "soniox": "stt-async-v6", "openai": "gpt-4o-mini-transcribe", "future": "custom"
            })
        );
        assert_eq!(saved["current_model"], "openai");
        assert_eq!(saved["current_model_engine"], "openai");
        assert_eq!(std::fs::read(history_path).unwrap(), history);
    }

    #[test]
    fn from_id_round_trips_all_providers() {
        for provider in CloudProvider::ALL {
            assert_eq!(CloudProvider::from_id(provider.id()), Some(*provider));
        }
    }

    #[test]
    fn from_id_is_case_insensitive_and_trims() {
        assert_eq!(
            CloudProvider::from_id("  Deepgram "),
            Some(CloudProvider::Deepgram)
        );
        assert_eq!(
            CloudProvider::from_id("COHERE"),
            Some(CloudProvider::Cohere)
        );
        assert_eq!(CloudProvider::from_id("whisper"), None);
        assert_eq!(CloudProvider::from_id(""), None);
    }

    #[test]
    fn key_names_are_namespaced_and_unique() {
        let mut seen = std::collections::HashSet::new();
        for provider in CloudProvider::ALL {
            assert_eq!(
                provider.key_name(),
                format!("stt_api_key_{}", provider.id())
            );
            assert!(seen.insert(provider.key_name()), "duplicate key name");
        }
    }

    #[test]
    fn base_origin_covers_each_provider() {
        assert_eq!(
            CloudProvider::Soniox.base_origin(),
            "https://api.soniox.com"
        );
        assert_eq!(
            CloudProvider::Openai.base_origin(),
            "https://api.openai.com"
        );
        assert_eq!(CloudProvider::Groq.base_origin(), "https://api.groq.com");
        assert_eq!(
            CloudProvider::Deepgram.base_origin(),
            "https://api.deepgram.com"
        );
        assert_eq!(
            CloudProvider::Cohere.base_origin(),
            "https://api.cohere.com"
        );
        assert_eq!(
            CloudProvider::Gemini.base_origin(),
            "https://generativelanguage.googleapis.com"
        );
        assert_eq!(CloudProvider::Muse.base_origin(), "https://api.meta.ai");
    }

    #[test]
    fn catalog_first_entry_is_default_for_every_provider() {
        for provider in CloudProvider::ALL {
            let models = provider.available_models();
            assert!(!models.is_empty(), "{} catalog is empty", provider.id());
            assert_eq!(provider.default_model().id, models[0].id);
        }
    }

    #[test]
    fn catalog_contains_only_the_curated_models() {
        assert_eq!(
            CloudProvider::Soniox
                .available_models()
                .iter()
                .map(|m| (m.id, m.display_name))
                .collect::<Vec<_>>(),
            vec![("stt-async-v6", "Soniox v6")]
        );
        assert_eq!(
            CloudProvider::Openai
                .available_models()
                .iter()
                .map(|m| (m.id, m.display_name))
                .collect::<Vec<_>>(),
            vec![("gpt-transcribe", "GPT Transcribe")]
        );
        assert_eq!(
            CloudProvider::Groq
                .available_models()
                .iter()
                .map(|m| (m.id, m.display_name))
                .collect::<Vec<_>>(),
            vec![
                ("whisper-large-v3-turbo", "Whisper Large v3 Turbo"),
                ("whisper-large-v3", "Whisper Large v3"),
            ]
        );
        assert_eq!(
            CloudProvider::Deepgram
                .available_models()
                .iter()
                .map(|m| (m.id, m.display_name))
                .collect::<Vec<_>>(),
            vec![("nova-3", "Nova 3"), ("nova-2", "Nova 2")]
        );
        assert_eq!(
            CloudProvider::Cohere
                .available_models()
                .iter()
                .map(|m| (m.id, m.display_name))
                .collect::<Vec<_>>(),
            vec![
                ("cohere-transcribe-2.0", "Cohere Transcribe 2"),
                ("cohere-transcribe-2.0-nano", "Cohere Transcribe 2 Nano"),
            ]
        );
        assert_eq!(
            CloudProvider::Gemini
                .available_models()
                .iter()
                .map(|m| (m.id, m.display_name))
                .collect::<Vec<_>>(),
            vec![("gemini-transcribe-1", "Gemini Transcribe 1")]
        );
        assert_eq!(
            CloudProvider::Muse
                .available_models()
                .iter()
                .map(|m| (m.id, m.display_name))
                .collect::<Vec<_>>(),
            vec![("muse-voice-transcribe-1.0", "Muse Voice Transcribe 1.0")]
        );
    }

    #[test]
    fn lookup_accepts_only_exact_catalog_ids() {
        assert_eq!(
            CloudProvider::Openai
                .model_by_id("gpt-transcribe")
                .map(|m| m.id),
            Some("gpt-transcribe")
        );
        assert_eq!(
            CloudProvider::Openai.model_by_id("gpt-4o-mini-transcribe"),
            None
        );
        assert_eq!(CloudProvider::Openai.model_by_id("GPT-transcribe"), None);
        assert_eq!(CloudProvider::Openai.model_by_id("gpt-4o-transcribe"), None);
        assert_eq!(
            CloudProvider::Groq.model_by_id("whisper-large-v3"),
            Some(&GROQ_MODELS[1])
        );
        assert_eq!(
            CloudProvider::Deepgram.model_by_id("nova-2").map(|m| m.id),
            Some("nova-2")
        );
        assert_eq!(CloudProvider::Deepgram.model_by_id("nova-3-general"), None);
        assert_eq!(
            CloudProvider::Gemini.model_by_id("gemini-3.5-transcribe"),
            Some(&GEMINI_MODELS[0])
        );
        assert_eq!(
            CloudProvider::Muse
                .model_by_id("muse-voice-transcribe-1.0")
                .map(|m| m.id),
            Some("muse-voice-transcribe-1.0")
        );
    }

    #[test]
    fn resolve_falls_back_to_first_entry_for_missing_or_invalid() {
        let openai = CloudProvider::Openai;
        assert_eq!(openai.resolve_model_id(None), "gpt-transcribe");
        assert_eq!(openai.resolve_model_id(Some("")), "gpt-transcribe");
        assert_eq!(openai.resolve_model_id(Some("   ")), "gpt-transcribe");
        assert_eq!(
            openai.resolve_model_id(Some("gpt-4o-transcribe")),
            "gpt-transcribe"
        );
        assert_eq!(
            openai.resolve_model_id(Some("gpt-4o-mini-transcribe")),
            "gpt-transcribe"
        );
        assert_eq!(
            openai.resolve_model_id(Some("  gpt-4o-mini-transcribe  ")),
            "gpt-transcribe"
        );
        assert_eq!(
            CloudProvider::Groq.resolve_model_id(Some("whisper-large-v3")),
            "whisper-large-v3"
        );
        assert_eq!(
            CloudProvider::Deepgram.resolve_model_id(Some("nova-1")),
            "nova-3"
        );
    }
}
