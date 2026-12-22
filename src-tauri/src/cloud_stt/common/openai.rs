use std::path::Path;

use super::client::{http_client, with_retry};
use super::error::{classify_reqwest_err, parse_text_response, SttError};
use super::submission::check_submission;

/// Byte budget for an OpenAI/Groq transcription prompt (applied by `cap_transcription_prompt`).
pub(crate) const TRANSCRIPTION_PROMPT_MAX_BYTES: usize = 672;

/// OpenAI/Groq only honor the final ~224 tokens of `prompt`, so an oversized
/// dictionary would be truncated from the front by the provider. Cap it here on
/// a separator (~3 chars/token for jargon-dense terms) so whole early terms win.
pub(super) fn cap_transcription_prompt(prompt: &str) -> String {
    const MAX_BYTES: usize = TRANSCRIPTION_PROMPT_MAX_BYTES;
    if prompt.len() <= MAX_BYTES {
        return prompt.to_string();
    }
    let mut end = MAX_BYTES;
    while end > 0 && !prompt.is_char_boundary(end) {
        end -= 1;
    }
    let cut = prompt[..end].rfind([',', ' ']).unwrap_or(end);
    prompt[..cut].trim_end_matches([',', ' ']).to_string()
}

/// Transcribe via an OpenAI-compatible multipart `/audio/transcriptions`
/// endpoint (OpenAI, Groq). `base_url` excludes the trailing path.
pub(in crate::cloud_stt) async fn openai_compatible_transcribe(
    base_url: &str,
    key: &str,
    model: &str,
    audio_path: &Path,
    language: Option<&str>,
    prompt: Option<&str>,
    label: &str,
) -> Result<super::CloudTranscript, SttError> {
    openai_compatible_transcribe_with_keywords(
        base_url,
        key,
        model,
        audio_path,
        language,
        prompt,
        &[],
        label,
    )
    .await
}

/// Transcribe with dedicated `keywords[]` vocabulary parts. They are sent only
/// for OpenAI `gpt-transcribe`; that model uses keyword biasing rather than
/// Whisper's `prompt` contract, so any supplied prompt is withheld there.
#[allow(clippy::too_many_arguments)]
pub(in crate::cloud_stt) async fn openai_compatible_transcribe_with_keywords(
    base_url: &str,
    key: &str,
    model: &str,
    audio_path: &Path,
    language: Option<&str>,
    prompt: Option<&str>,
    keywords: &[String],
    label: &str,
) -> Result<super::CloudTranscript, SttError> {
    use futures_util::stream;
    use reqwest::{
        multipart::{Form, Part},
        Body,
    };
    use tokio::fs::{metadata, File};
    use tokio::io::AsyncReadExt;

    let audio_len = metadata(audio_path)
        .await
        .map_err(|_| SttError::BadResponse)?
        .len();
    let filename = audio_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("audio.wav")
        .to_string();
    let language = language
        .map(str::trim)
        .filter(|lang| !lang.is_empty())
        .map(str::to_string);
    let is_gpt_transcribe = model == "gpt-transcribe";
    let prompt = if is_gpt_transcribe {
        None
    } else {
        prompt
            .map(str::trim)
            .filter(|prompt| !prompt.is_empty())
            .map(cap_transcription_prompt)
    };
    // Inspect the final, budget-capped prompt, not the provider or requested language.
    let whisper_style_hint_sent = prompt
        .as_deref()
        .is_some_and(|prompt| prompt.starts_with(crate::writing::WHISPER_STYLE_HINT));
    let keywords = if is_gpt_transcribe {
        keywords
            .iter()
            .map(|keyword| keyword.trim())
            .filter(|keyword| !keyword.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let client = http_client();
    let url = format!("{}/audio/transcriptions", base_url);

    with_retry(|| {
        let client = client.clone();
        let filename = filename.clone();
        let language = language.clone();
        let prompt = prompt.clone();
        let keywords = keywords.clone();
        let url = url.clone();
        async move {
            let file = File::open(audio_path)
                .await
                .map_err(|_| SttError::BadResponse)?;
            let stream = stream::try_unfold(file, |mut file| async move {
                let mut chunk = vec![0; 64 * 1024];
                let bytes_read = file.read(&mut chunk).await?;
                if bytes_read == 0 {
                    Ok::<Option<(Vec<u8>, File)>, std::io::Error>(None)
                } else {
                    chunk.truncate(bytes_read);
                    Ok(Some((chunk, file)))
                }
            });
            let file_part = Part::stream_with_length(Body::wrap_stream(stream), audio_len)
                .file_name(filename)
                .mime_str("audio/wav")
                .map_err(|_| SttError::BadResponse)?;
            let mut form = Form::new()
                .part("file", file_part)
                .text("model", model.to_string())
                .text("response_format", "json".to_string());
            if let Some(lang) = language {
                // `gpt-transcribe` takes the language as an array field; every
                // other OpenAI-compatible model keeps the singular `language`.
                if model == "gpt-transcribe" {
                    form = form.text("languages[]", lang);
                } else {
                    form = form.text("language", lang);
                }
            }
            if model == "gpt-transcribe" {
                for keyword in keywords {
                    form = form.text("keywords[]", keyword);
                }
            } else if let Some(prompt) = prompt {
                form = form.text("prompt", prompt);
            }

            check_submission()?;
            let resp = client
                .post(&url)
                .bearer_auth(key)
                .multipart(form)
                .send()
                .await
                .map_err(|e| classify_reqwest_err(&e))?;

            let text = parse_text_response(resp, label).await?;
            Ok(super::CloudTranscript {
                whisper_style_hint_sent,
                ..text.into()
            })
        }
    })
    .await
}
