use serde::{Deserialize, Serialize};

use crate::ai::error::AiProviderError;
use crate::ai::prompts::EnhancementPreset;

#[derive(Debug, Clone)]
pub enum WritingError {
    TranslationFailed {
        target_language: String,
        detail: String,
    },
    OutputLanguageRequiresAi,
    Config(String),
}

impl WritingError {
    pub fn user_message(&self) -> String {
        match self {
            Self::TranslationFailed {
                target_language, ..
            } => format!("Translation to {} failed", target_language),
            Self::OutputLanguageRequiresAi => {
                "Final output language requires AI enhancement or native translation".to_string()
            }
            Self::Config(message) => message.clone(),
        }
    }
}

impl std::fmt::Display for WritingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TranslationFailed { detail, .. } if !detail.is_empty() => {
                write!(f, "{}: {}", self.user_message(), detail)
            }
            _ => f.write_str(&self.user_message()),
        }
    }
}

impl std::error::Error for WritingError {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WritingProfile {
    pub mode: EnhancementPreset,
    pub final_text_language: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WritingOperationKind {
    TranscriptCleanup,
    Replacement,
    Snippet,
    Translation,
    AiCleanup,
    // Spoken punctuation commands; also keeps history from the earlier, removed
    // spoken-command feature deserializable.
    VoiceCommand,
    FinalGuard,
    /// Shared local formatting: capitals, spacing, optional fillers, paragraph breaks.
    FormatTranscript,
    IndicOutput,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedWritingOperation {
    pub kind: WritingOperationKind,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WritingWarning {
    pub code: String,
    pub message: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ContextHint {
    #[serde(default)]
    pub app_name: Option<String>,
    // window_title is potentially sensitive (document names, DM subjects).
    // Captured for classification but NEVER serialized — #[serde(skip)] ensures
    // it never reaches history metadata or any JSON output.
    #[serde(skip)]
    pub window_title: Option<String>,
    // Matched configured project scope names derived from window_title before
    // window_title is dropped. Never serialized to history or shown in Debug.
    #[serde(skip)]
    pub matched_projects: Vec<String>,
    // Verified active-tab host for a browser take. Ephemeral and memory-only:
    // it exists so explicit website rules can match, and serde(skip) keeps it
    // out of History, IPC, logs, analytics, and exports.
    #[serde(skip)]
    pub browser_host: Option<String>,
    #[serde(default)]
    pub process_path: Option<String>,
    #[serde(default)]
    pub category: Option<crate::writing::AppCategory>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub polish_destination: Option<super::super::PolishDestination>,
}

impl std::fmt::Debug for ContextHint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContextHint")
            .field("category", &self.category)
            .field("polish_destination", &self.polish_destination)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct WritingStageTimings {
    pub deterministic_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ai_polish_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub insertion_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiExecutionMetadata {
    pub provider_id: String,
    pub model_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WritingResult {
    #[serde(skip)]
    pub(crate) usage_hits: Vec<String>,
    pub raw_text: String,
    pub final_text: String,
    pub output_language: String,
    pub mode: EnhancementPreset,
    pub ai_applied: bool,
    #[serde(skip)]
    pub undo: Option<crate::insertion::swap_back::UndoPayload>,
    /// Text before a voice command deleted words; History recovery only.
    #[serde(skip)]
    pub pre_edit_text: Option<String>,
    #[serde(default)]
    pub applied_operations: Vec<AppliedWritingOperation>,
    #[serde(default)]
    pub warnings: Vec<WritingWarning>,
    #[serde(default)]
    pub context_hint: Option<ContextHint>,
    #[serde(default)]
    pub stage_timings: WritingStageTimings,
    #[serde(skip)]
    pub polish_enabled: bool,
    #[serde(skip)]
    pub ai_execution: Option<AiExecutionMetadata>,
    #[serde(skip)]
    pub ai_error: Option<AiProviderError>,
    #[serde(skip)]
    pub polish_fallback_reason: Option<String>,
}
