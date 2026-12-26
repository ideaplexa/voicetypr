use super::{common, muse, CloudTranscript};
use std::path::Path;

pub(super) fn compile_openai_vocab(
    model: &str,
    vocabulary: &crate::writing::WritingSettings,
    language: Option<&str>,
) -> (Option<String>, Vec<String>) {
    if model == "gpt-transcribe" {
        (
            None,
            crate::writing::compile_openai_keywords(vocabulary, language),
        )
    } else {
        (
            crate::writing::cloud_prompt(
                vocabulary,
                language,
                common::TRANSCRIPTION_PROMPT_MAX_BYTES,
            ),
            Vec::new(),
        )
    }
}

pub(super) async fn prepare_muse_input(
    audio_path: &Path,
    language: Option<&str>,
    vocabulary: Option<&crate::writing::WritingSettings>,
) -> Result<(Vec<String>, Option<crate::recording::file_jobs::TempAudio>), common::SttError> {
    common::check_submission()?;
    let keywords = vocabulary
        .map(|settings| crate::writing::effective_vocabulary_terms(settings, language))
        .unwrap_or_default();
    let normalized = if muse::is_muse_wav(audio_path) {
        None
    } else {
        Some(
            crate::recording::file_jobs::normalize(audio_path.to_path_buf())
                .await
                .map_err(|_| common::SttError::BadResponse)?,
        )
    };
    Ok((keywords, normalized))
}

pub(crate) async fn muse_transcribe_typed_at(
    endpoint: Option<&str>,
    api_key: &str,
    audio_path: &Path,
    language: Option<&str>,
    vocabulary: Option<&crate::writing::WritingSettings>,
) -> Result<CloudTranscript, common::SttError> {
    let (keywords, normalized) = prepare_muse_input(audio_path, language, vocabulary).await?;
    let input = normalized.as_ref().map_or(audio_path, |temp| temp.path());
    muse::transcribe_wav_at(endpoint, api_key, input, language, keywords).await
}
