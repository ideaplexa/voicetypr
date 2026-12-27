//! What a writing stage did to a take, or could not do.
use serde::{Deserialize, Serialize};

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
