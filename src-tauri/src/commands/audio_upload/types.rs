use crate::transcription::error::{TranscriptionError, TranscriptionErrorCode};
use crate::transcription::TranscriptionWord;

#[derive(Debug, Clone, serde::Serialize)]
pub struct UploadDiarizationSegment {
    pub speaker_id: String,
    pub start_ms: u64,
    pub end_ms: u64,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct UploadTranscription {
    pub text: String,
    pub words: Option<Vec<TranscriptionWord>>,
    pub metadata: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Default)]
pub struct CliTranscriptionOptions {
    pub writing_settings: Option<crate::writing::WritingSettings>,
    pub apply_writing: bool,
    pub force_ai_off: bool,
    pub engine_vocabulary: bool,
}

impl CliTranscriptionOptions {
    pub(super) fn pipeline_overrides(&self) -> crate::writing::WritingPipelineOverrides {
        crate::writing::WritingPipelineOverrides {
            settings: self.writing_settings.clone(),
            force_ai_off: self.force_ai_off,
        }
    }
}

/// Group diarized words into speaker-attributed paragraphs.
///
/// Words with the same `speaker_id` are joined into a single paragraph prefixed
/// with `"Speaker N: "`. Words without a `speaker_id` continue the current run.
/// Paragraphs are separated by `"\n\n"`.
///
/// Token spacing is handled by [`join_tokens`]: Deepgram bare words get a space
/// inserted between them; Soniox tokens that already carry leading whitespace or
/// start with punctuation are appended as-is.
pub(crate) fn group_words_into_speaker_text(words: &[TranscriptionWord]) -> String {
    if words.is_empty() {
        return String::new();
    }

    let mut paragraphs: Vec<(Option<String>, Vec<String>)> = Vec::new();
    let mut current_speaker: Option<String> = None;
    let mut current_words: Vec<String> = Vec::new();

    for word in words {
        match &word.speaker_id {
            Some(spk) => {
                if Some(spk) != current_speaker.as_ref() && !current_words.is_empty() {
                    paragraphs.push((current_speaker.clone(), std::mem::take(&mut current_words)));
                    current_speaker = Some(spk.clone());
                } else if current_words.is_empty() {
                    current_speaker = Some(spk.clone());
                }
            }
            None => {
                // No speaker tag — treat as continuation of the current run.
            }
        }
        current_words.push(word.text.clone());
    }
    if !current_words.is_empty() {
        paragraphs.push((current_speaker, current_words));
    }

    paragraphs
        .into_iter()
        .map(|(speaker, tokens)| {
            let prefix = match speaker {
                Some(s) => format!("{s}: "),
                None => String::new(),
            };
            format!("{}{}", prefix, join_tokens(&tokens))
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Join transcript tokens with spacing awareness.
///
/// - First token: leading whitespace stripped (handles Soniox leading spaces).
/// - Subsequent tokens: appended as-is if the token starts with whitespace or
///   a punctuation character; otherwise a single space is prepended.
///
/// This keeps Deepgram bare words (`"Hello"`, `"world"`) space-joined while
/// rendering Soniox pre-spaced tokens (`"How"`, `" are"`, `" you"`, `"?"`)
/// correctly without double spaces or stray spaces before punctuation.
pub(super) fn join_tokens(tokens: &[String]) -> String {
    const PUNCT: &[char] = &[
        '.', ',', '!', '?', ';', ':', ')', ']', '}', '\'', '"', '\u{2026}',
    ];
    let mut out = String::new();
    for (i, token) in tokens.iter().enumerate() {
        if i == 0 {
            out.push_str(token.trim_start());
        } else if token.starts_with(|c: char| c.is_whitespace()) || token.starts_with(PUNCT) {
            out.push_str(token);
        } else {
            out.push(' ');
            out.push_str(token);
        }
    }
    out
}

pub(super) fn upload_error_to_string(error: TranscriptionError) -> String {
    if error.code == TranscriptionErrorCode::Timeout {
        return error.user_message;
    }
    error.detail.unwrap_or(error.user_message)
}
