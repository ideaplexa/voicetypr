//! OpenAI cloud STT via the OpenAI-compatible `/v1/audio/transcriptions`.

use super::common::{self, AuthScheme};
use std::path::Path;

const BASE: &str = "https://api.openai.com/v1";

pub(super) async fn validate_key(key: &str) -> Result<(), String> {
    common::get_validate(
        "https://api.openai.com/v1/models",
        AuthScheme::Bearer,
        key,
        "OpenAI",
    )
    .await
    .map_err(|e| e.message("OpenAI"))
}

pub(super) async fn transcribe_typed(
    key: &str,
    model: &str,
    audio_path: &Path,
    language: Option<&str>,
    prompt: Option<&str>,
    keywords: &[String],
) -> Result<super::CloudTranscript, common::SttError> {
    transcribe_typed_at(BASE, key, model, audio_path, language, prompt, keywords).await
}

async fn transcribe_typed_at(
    base_url: &str,
    key: &str,
    model: &str,
    audio_path: &Path,
    language: Option<&str>,
    prompt: Option<&str>,
    keywords: &[String],
) -> Result<super::CloudTranscript, common::SttError> {
    common::openai_compatible_transcribe_with_keywords(
        base_url,
        key,
        model,
        audio_path,
        language,
        prompt,
        keywords,
        "OpenAI transcription",
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::transcribe_typed_at;
    use std::io::Write;
    use tempfile::NamedTempFile;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn openai_adapter_sends_compiled_gpt_transcribe_keywords_without_prompt() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/audio/transcriptions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "text": "ok"
            })))
            .expect(1)
            .mount(&server)
            .await;
        let mut audio = NamedTempFile::new().unwrap();
        audio.write_all(b"wav").unwrap();
        let keywords = vec!["Voicetypr".to_string(), "voice typer".to_string()];

        let transcript = transcribe_typed_at(
            &server.uri(),
            "k",
            "gpt-transcribe",
            audio.path(),
            Some("en"),
            None,
            &keywords,
        )
        .await
        .unwrap();

        assert!(!transcript.whisper_style_hint_sent);
        let requests = server.received_requests().await.unwrap();
        let body = String::from_utf8_lossy(&requests[0].body);
        assert!(body.contains("name=\"model\"\r\n\r\ngpt-transcribe"));
        assert!(body.contains("name=\"languages[]\"\r\n\r\nen"));
        let canonical = body.find("name=\"keywords[]\"\r\n\r\nVoicetypr").unwrap();
        let spoken = body.find("name=\"keywords[]\"\r\n\r\nvoice typer").unwrap();
        assert!(canonical < spoken);
        assert!(!body.contains("name=\"prompt\""));
        assert!(!body.contains(crate::writing::WHISPER_STYLE_HINT));
    }
}
