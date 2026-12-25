use super::{openai_compatible_transcribe, openai_compatible_transcribe_with_keywords, SttError};
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tempfile::NamedTempFile;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

#[test]
fn transcription_prompt_capped_to_token_budget_on_term_boundary() {
    // Short prompts pass through untouched.
    let short = "Preferred spellings: shadcn/ui, Tauri.";
    assert_eq!(super::cap_transcription_prompt(short), short);

    // A large dictionary is capped (OpenAI/Groq honor only the final ~224
    // tokens) on a separator, so whole leading terms survive with no
    // mid-token cut.
    let many: Vec<String> = (0..300).map(|i| format!("term{i}")).collect();
    let long = format!("Preferred spellings: {}.", many.join(", "));
    let capped = super::cap_transcription_prompt(&long);
    assert!(capped.len() <= 672, "capped len was {}", capped.len());
    assert!(!capped.ends_with(',') && !capped.ends_with(' '));
    assert!(long.starts_with(&capped));
}

fn audio_file() -> NamedTempFile {
    let mut file = NamedTempFile::new().unwrap();
    file.write_all(b"wav").unwrap();
    file
}

#[tokio::test]
async fn beta5_4c_openai_groq_hint_provenance_matches_sent_prompt() {
    use crate::writing::WHISPER_STYLE_HINT;
    let cases = [
        (Some("en"), Some(WHISPER_STYLE_HINT.to_string()), true),
        (
            Some("en-US"),
            Some(format!("{WHISPER_STYLE_HINT} Terms: Tauri.")),
            true,
        ),
        (Some("es"), Some("Terms: Tauri.".to_string()), false),
        (None, None, false),
    ];
    for (model, label) in [
        ("gpt-transcribe", "OpenAI transcription"),
        ("whisper-large-v3-turbo", "Groq transcription"),
    ] {
        for (language, prompt, expected_hint) in &cases {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/audio/transcriptions"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(serde_json::json!({ "text": "hello" })),
                )
                .expect(1)
                .mount(&server)
                .await;
            let audio = audio_file();
            let transcript = openai_compatible_transcribe(
                &server.uri(),
                "k",
                model,
                audio.path(),
                *language,
                prompt.as_deref(),
                label,
            )
            .await
            .unwrap();
            let expected_hint = *expected_hint && model != "gpt-transcribe";
            assert_eq!(transcript.text, "hello");
            assert_eq!(transcript.whisper_style_hint_sent, expected_hint);
            let requests = server.received_requests().await.unwrap();
            let body = String::from_utf8_lossy(&requests[0].body);
            assert_eq!(body.contains(WHISPER_STYLE_HINT), expected_hint);
        }
    }
}

#[tokio::test]
async fn submission_guard_blocks_initial_and_retry_requests() {
    use std::sync::atomic::AtomicBool;

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/audio/transcriptions"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&server)
        .await;
    let audio = audio_file();

    let err = super::guard_submissions(
        || false,
        openai_compatible_transcribe(
            &server.uri(),
            "k",
            "whisper-large-v3-turbo",
            audio.path(),
            Some("en"),
            None,
            "Groq transcription",
        ),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, SttError::SourceChanged));
    assert_eq!(server.received_requests().await.unwrap().len(), 0);

    // First attempt permitted (returns 500), then guard flips false before retry:
    // retry must be refused with SourceChanged and zero second HTTP request.
    let retry_server = MockServer::start().await;
    let allow = Arc::new(AtomicBool::new(true));
    let flip = allow.clone();
    Mock::given(method("POST"))
        .and(path("/audio/transcriptions"))
        .respond_with(move |_req: &Request| {
            flip.store(false, Ordering::SeqCst);
            ResponseTemplate::new(500)
        })
        .expect(1)
        .mount(&retry_server)
        .await;

    let err = super::guard_submissions(
        move || allow.load(Ordering::SeqCst),
        openai_compatible_transcribe(
            &retry_server.uri(),
            "k",
            "whisper-large-v3-turbo",
            audio.path(),
            Some("en"),
            None,
            "Groq transcription",
        ),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, SttError::SourceChanged));
    assert_eq!(retry_server.received_requests().await.unwrap().len(), 1);
}

async fn mount_sequence(server: &MockServer, responses: Vec<ResponseTemplate>) {
    let counter = Arc::new(AtomicUsize::new(0));
    let responses = Arc::new(responses);
    Mock::given(method("POST"))
        .and(path("/audio/transcriptions"))
        .respond_with(move |_request: &Request| {
            let index = counter.fetch_add(1, Ordering::SeqCst);
            responses
                .get(index)
                .cloned()
                .unwrap_or_else(|| responses.last().unwrap().clone())
        })
        .expect(2)
        .mount(server)
        .await;
}

#[tokio::test]
async fn openai_compatible_transcribe_posts_multipart_and_parses_text() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/audio/transcriptions"))
        .and(header("authorization", "Bearer k"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "text": "hello"
        })))
        .expect(1)
        .mount(&server)
        .await;
    let audio = audio_file();

    let text = openai_compatible_transcribe(
        &server.uri(),
        "k",
        "gpt-4o-transcribe",
        audio.path(),
        None,
        None,
        "OpenAI transcription",
    )
    .await
    .unwrap();

    assert_eq!(text.text, "hello");
    assert!(!text.whisper_style_hint_sent);
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    let content_length = request
        .headers
        .get("content-length")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    assert!(!content_length.is_empty());
    let content_type = request
        .headers
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    assert!(content_type.starts_with("multipart/form-data; boundary="));
    let body = String::from_utf8_lossy(&request.body);
    assert!(body.contains("name=\"model\""));
    assert!(body.contains("gpt-4o-transcribe"));
}

#[tokio::test]
async fn openai_compatible_transcribe_gpt_transcribe_sends_languages_array_not_singular() {
    // `gpt-transcribe` expects the language as `languages[]`; the singular
    // `language` field would be rejected by the API.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/audio/transcriptions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "text": "ok"
        })))
        .expect(1)
        .mount(&server)
        .await;
    let audio = audio_file();

    openai_compatible_transcribe(
        &server.uri(),
        "k",
        "gpt-transcribe",
        audio.path(),
        Some("en"),
        None,
        "OpenAI transcription",
    )
    .await
    .unwrap();

    let requests = server.received_requests().await.unwrap();
    let body = String::from_utf8_lossy(&requests[0].body);
    assert!(body.contains("name=\"languages[]\""));
    assert!(body.contains("\r\n\r\nen\r\n"));
    assert!(!body.contains("name=\"language\""));
    // The selected model must be propagated, not a hardcoded default.
    assert!(body.contains("name=\"model\""));
    assert!(body.contains("gpt-transcribe"));
}

#[tokio::test]
async fn openai_compatible_transcribe_keeps_singular_language_for_other_models() {
    // Every other model (OpenAI mini, Groq whisper) keeps `language`.
    for model in ["gpt-4o-mini-transcribe", "whisper-large-v3-turbo"] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/audio/transcriptions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "text": "ok"
            })))
            .expect(1)
            .mount(&server)
            .await;
        let audio = audio_file();

        openai_compatible_transcribe(
            &server.uri(),
            "k",
            model,
            audio.path(),
            Some("en"),
            None,
            "transcription",
        )
        .await
        .unwrap();

        let requests = server.received_requests().await.unwrap();
        let body = String::from_utf8_lossy(&requests[0].body);
        assert!(body.contains("name=\"language\""), "model {model}");
        assert!(!body.contains("name=\"languages[]\""), "model {model}");
        assert!(body.contains(model), "model {model} not propagated");
    }
}

fn multipart_text_field_position(body: &str, name: &str, value: &str) -> Option<usize> {
    body.find(&format!("name=\"{name}\"\r\n\r\n{value}\r\n"))
}

#[tokio::test]
async fn gpt_transcribe_sends_repeatable_keywords_and_never_a_whisper_prompt() {
    use crate::writing::WHISPER_STYLE_HINT;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/audio/transcriptions"))
        .and(header("authorization", "Bearer k"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "text": "ok"
        })))
        .expect(1)
        .mount(&server)
        .await;
    let audio = audio_file();
    let keywords = vec![
        "PersonalTerm".to_string(),
        "personal spoken".to_string(),
        "PackTerm".to_string(),
    ];

    let transcript = openai_compatible_transcribe_with_keywords(
        &server.uri(),
        "k",
        "gpt-transcribe",
        audio.path(),
        Some("en"),
        Some(WHISPER_STYLE_HINT),
        &keywords,
        "OpenAI transcription",
    )
    .await
    .unwrap();

    assert!(!transcript.whisper_style_hint_sent);
    let request = &server.received_requests().await.unwrap()[0];
    let body = String::from_utf8_lossy(&request.body);
    assert!(multipart_text_field_position(&body, "model", "gpt-transcribe").is_some());
    assert!(multipart_text_field_position(&body, "languages[]", "en").is_some());
    assert_eq!(body.matches("name=\"keywords[]\"").count(), 3);
    let personal = multipart_text_field_position(&body, "keywords[]", "PersonalTerm").unwrap();
    let spoken = multipart_text_field_position(&body, "keywords[]", "personal spoken").unwrap();
    let pack = multipart_text_field_position(&body, "keywords[]", "PackTerm").unwrap();
    assert!(personal < spoken && spoken < pack);
    assert!(!body.contains("name=\"prompt\""));
    assert!(!body.contains(WHISPER_STYLE_HINT));
}

#[tokio::test]
async fn gpt_transcribe_omits_keywords_parts_when_vocabulary_is_empty() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/audio/transcriptions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "text": "ok"
        })))
        .expect(1)
        .mount(&server)
        .await;
    let audio = audio_file();

    openai_compatible_transcribe_with_keywords(
        &server.uri(),
        "k",
        "gpt-transcribe",
        audio.path(),
        Some("en"),
        None,
        &[],
        "OpenAI transcription",
    )
    .await
    .unwrap();

    let request = &server.received_requests().await.unwrap()[0];
    let body = String::from_utf8_lossy(&request.body);
    assert!(!body.contains("name=\"keywords[]\""));
    assert!(!body.contains("name=\"prompt\""));
}

#[tokio::test]
async fn openai_compatible_transcribe_includes_prompt_field_when_provided() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/audio/transcriptions"))
        .and(header("authorization", "Bearer k"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "text": "ok"
        })))
        .expect(1)
        .mount(&server)
        .await;
    let audio = audio_file();
    let prompt = "Preferred spellings: Voicetypr, Tauri.";

    let text = openai_compatible_transcribe(
        &server.uri(),
        "k",
        "gpt-4o-transcribe",
        audio.path(),
        None,
        Some(prompt),
        "OpenAI transcription",
    )
    .await
    .unwrap();

    assert_eq!(text.text, "ok");
    assert!(!text.whisper_style_hint_sent);
    let request = &server.received_requests().await.unwrap()[0];
    let body = String::from_utf8_lossy(&request.body);
    assert!(body.contains("name=\"prompt\""));
    assert!(body.contains("Preferred spellings: Voicetypr, Tauri."));
}

#[tokio::test]
async fn openai_compatible_transcribe_omits_prompt_field_when_empty_or_none() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/audio/transcriptions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "text": "ok"
        })))
        .expect(2)
        .mount(&server)
        .await;
    let audio = audio_file();

    // Empty/whitespace prompt must not produce a `prompt` part.
    openai_compatible_transcribe(
        &server.uri(),
        "k",
        "gpt-4o-transcribe",
        audio.path(),
        None,
        Some("   "),
        "OpenAI transcription",
    )
    .await
    .unwrap();
    // `None` prompt must not produce a `prompt` part either.
    openai_compatible_transcribe(
        &server.uri(),
        "k",
        "gpt-4o-transcribe",
        audio.path(),
        None,
        None,
        "OpenAI transcription",
    )
    .await
    .unwrap();

    for request in server.received_requests().await.unwrap() {
        let body = String::from_utf8_lossy(&request.body);
        assert!(!body.contains("name=\"prompt\""));
    }
}

#[tokio::test]
async fn openai_compatible_transcribe_retries_500_once_then_succeeds() {
    let server = MockServer::start().await;
    mount_sequence(
        &server,
        vec![
            ResponseTemplate::new(500).set_body_string("temporary"),
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "text": "hello"
            })),
        ],
    )
    .await;
    let audio = audio_file();

    let text = openai_compatible_transcribe(
        &server.uri(),
        "k",
        "gpt-4o-transcribe",
        audio.path(),
        None,
        None,
        "OpenAI transcription",
    )
    .await
    .unwrap();

    let requests = server.received_requests().await.unwrap();
    assert_eq!(text.text, "hello");
    assert_eq!(requests.len(), 2);
    for request in requests {
        assert!(request.headers.get("content-length").is_some());
    }
}

#[tokio::test]
async fn openai_compatible_transcribe_reopens_audio_file_for_retry() {
    let server = MockServer::start().await;
    let audio = audio_file();
    let audio_path = audio.path().to_path_buf();
    let responses_seen = Arc::new(AtomicUsize::new(0));
    Mock::given(method("POST"))
        .and(path("/audio/transcriptions"))
        .respond_with(move |_request: &Request| {
            if responses_seen.fetch_add(1, Ordering::SeqCst) == 0 {
                std::fs::write(&audio_path, b"two").unwrap();
                ResponseTemplate::new(500).set_body_string("temporary")
            } else {
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "text": "hello"
                }))
            }
        })
        .expect(2)
        .mount(&server)
        .await;

    let text = openai_compatible_transcribe(
        &server.uri(),
        "k",
        "gpt-4o-transcribe",
        audio.path(),
        None,
        None,
        "OpenAI transcription",
    )
    .await
    .unwrap();

    let requests = server.received_requests().await.unwrap();
    let second_body = String::from_utf8_lossy(&requests[1].body);
    assert_eq!(text.text, "hello");
    assert!(second_body.contains("two"));
}

#[tokio::test]
async fn openai_compatible_transcribe_retries_500_once_then_returns_server_without_body() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/audio/transcriptions"))
        .respond_with(ResponseTemplate::new(500).set_body_string("unique-provider-body"))
        .expect(2)
        .mount(&server)
        .await;
    let audio = audio_file();

    let error = openai_compatible_transcribe(
        &server.uri(),
        "k",
        "gpt-4o-transcribe",
        audio.path(),
        None,
        None,
        "OpenAI transcription",
    )
    .await
    .unwrap_err();

    assert!(matches!(error, SttError::Server));
    let message = error.message("OpenAI");
    assert!(!message.contains("unique-provider-body"));
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn openai_compatible_transcribe_does_not_retry_auth_errors() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/audio/transcriptions"))
        .respond_with(ResponseTemplate::new(401).set_body_string("bad key"))
        .expect(1)
        .mount(&server)
        .await;
    let audio = audio_file();

    let error = openai_compatible_transcribe(
        &server.uri(),
        "k",
        "gpt-4o-transcribe",
        audio.path(),
        None,
        None,
        "OpenAI transcription",
    )
    .await
    .unwrap_err();

    assert!(matches!(error, SttError::Auth));
    assert_eq!(error.message("OpenAI"), "Invalid OpenAI API key");
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}
