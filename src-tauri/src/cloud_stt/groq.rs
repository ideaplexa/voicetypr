//! Groq cloud STT via the OpenAI-compatible `/openai/v1/audio/transcriptions`.

use super::common::{self, AuthScheme};
use std::path::Path;

const BASE: &str = "https://api.groq.com/openai/v1";

pub(super) async fn validate_key(key: &str) -> Result<(), String> {
    common::get_validate(
        "https://api.groq.com/openai/v1/models",
        AuthScheme::Bearer,
        key,
        "Groq",
    )
    .await
    .map_err(|e| e.message("Groq"))
}

pub(super) async fn transcribe_typed(
    key: &str,
    model: &str,
    audio_path: &Path,
    language: Option<&str>,
    prompt: Option<&str>,
) -> Result<super::CloudTranscript, common::SttError> {
    common::openai_compatible_transcribe(
        BASE,
        key,
        model,
        audio_path,
        language,
        prompt,
        "Groq transcription",
    )
    .await
}
