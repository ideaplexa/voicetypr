use super::*;
use serde_json::{json, Value};
use tokio::{io::AsyncWriteExt, net::TcpListener, task::JoinHandle};

const KEY: &str = "test-key-not-for-uri";
const PRIVATE: &str = "private-response-body";
const AUDIO: &[u8] = b"RIFF mock WAV bytes";

async fn mock(status: u16, body: String, delay: Duration) -> (String, JoinHandle<(String, Value)>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut bytes = Vec::new();
        let mut buf = [0; 4096];
        let split = loop {
            let count = socket.read(&mut buf).await.unwrap();
            assert!(count > 0);
            bytes.extend_from_slice(&buf[..count]);
            if let Some(pos) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let headers = String::from_utf8(bytes[..split].to_vec()).unwrap();
        let length: usize = headers
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
            .unwrap()
            .1
            .trim()
            .parse()
            .unwrap();
        while bytes.len() < split + length {
            let count = socket.read(&mut buf).await.unwrap();
            assert!(count > 0);
            bytes.extend_from_slice(&buf[..count]);
        }
        let request = serde_json::from_slice(&bytes[split..split + length]).unwrap();
        let metadata = format!(
            "HTTP/1.1 {status} Mock\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        socket.write_all(metadata.as_bytes()).await.unwrap();
        tokio::time::sleep(delay).await;
        let _ = socket.write_all(body.as_bytes()).await;
        (headers, request)
    });
    (url, server)
}

fn audio_file() -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("private-audio-path.WAV");
    std::fs::write(&path, AUDIO).unwrap();
    (tmp, path)
}

fn success(parts: Value) -> String {
    json!({ "candidates": [{ "finishReason": "STOP", "content": { "parts": parts } }] }).to_string()
}

#[tokio::test]
async fn sends_inline_audio_key_locale_and_bounded_vocabulary() {
    let (_tmp, path) = audio_file();
    let (url, server) = mock(
        200,
        success(json!([
            { "text": "First" },
            { "thought": true, "text": PRIVATE },
            {},
            { "audioTranscription": { "text": " last." } }
        ])),
        Duration::ZERO,
    )
    .await;
    let mut vocabulary = format!(
        " \t Acme   Studio \r\nacme studio\nনাম\u{202e}\0\n{}\n",
        "é".repeat(150)
    );
    for n in 0..1_002 {
        vocabulary.push_str(&format!("word {n}\n"));
    }
    let config = Config {
        base_url: &url,
        language: Some("bn-BD"),
        vocabulary: &vocabulary,
        ..Config::default()
    };
    assert_eq!(
        transcribe(&path, KEY, &config).await.unwrap(),
        "First last."
    );

    let (headers, request) = server.await.unwrap();
    assert_eq!(
        headers.lines().next().unwrap(),
        "POST /v1beta/models/gemini-transcribe-1:generateContent HTTP/1.1"
    );
    assert!(headers
        .lines()
        .any(|line| line == format!("x-goog-api-key: {KEY}")));
    assert!(!request.to_string().contains(KEY));
    let parts = &request["contents"][0]["parts"];
    assert_eq!(
        parts[1]["inlineData"],
        json!({ "mimeType": "audio/wav", "data": STANDARD.encode(AUDIO) })
    );
    let native = &request["generationConfig"]["audioTranscriptionConfig"];
    assert_eq!(native["mode"], "VERBATIM");
    assert_eq!(native["languageCodes"], json!(["bn-BD"]));
    let words = native["customVocabulary"].as_array().unwrap();
    assert_eq!(words.len(), MAX_VOCABULARY_PHRASES);
    assert_eq!(
        words[..3],
        [json!("Acme Studio"), json!("নাম"), json!("é".repeat(100))]
    );
    assert_eq!(words.last().unwrap(), "word 996");
    let prompt = parts[0]["text"].as_str().unwrap();
    assert!(prompt.contains("Never answer"));
    assert!(prompt.contains("hedges"));
    assert!(prompt.ends_with(&native["customVocabulary"].to_string()));
}

#[tokio::test]
async fn cleanup_and_model_override_change_the_wire_request() {
    let (_tmp, path) = audio_file();
    for (model, expected) in [
        (DEFAULT_MODEL, json!("SMART")),
        ("gemini-3.5-transcribe", json!("SMART")),
        ("gemini-3.5-flash-lite", Value::Null),
    ] {
        let (url, server) = mock(200, success(json!([{ "text": "Hello." }])), Duration::ZERO).await;
        let config = Config {
            base_url: &url,
            model,
            cleanup: true,
            ..Config::default()
        };
        assert_eq!(transcribe(&path, KEY, &config).await.unwrap(), "Hello.");
        let (headers, body) = server.await.unwrap();
        assert_eq!(
            headers.lines().next().unwrap(),
            format!("POST /v1beta/models/{model}:generateContent HTTP/1.1")
        );
        assert_eq!(
            body["generationConfig"]["audioTranscriptionConfig"]["mode"],
            expected
        );
        assert!(body["contents"][0]["parts"][0]["text"]
            .as_str()
            .unwrap()
            .contains("light punctuation"));
    }
}

#[test]
fn detects_supported_mime_types() {
    for (ext, mime) in [
        ("wav", "audio/wav"),
        ("MP3", "audio/mp3"),
        ("m4a", "audio/mp4"),
        ("flac", "audio/flac"),
        ("ogg", "audio/ogg"),
    ] {
        assert_eq!(mime_type(Path::new(&format!("clip.{ext}"))), Ok(mime));
    }
    assert_eq!(
        mime_type(Path::new("clip.txt")),
        Err(GeminiError::UnsupportedAudio)
    );
}

#[tokio::test]
async fn classifies_http_failures_without_echoing_provider_data() {
    let (_tmp, path) = audio_file();
    for (status, expected) in [
        (400, GeminiError::BadRequest),
        (401, GeminiError::Auth),
        (403, GeminiError::Auth),
        (413, GeminiError::TooLarge),
        (429, GeminiError::RateLimited),
        (500, GeminiError::Server),
    ] {
        let (url, server) = mock(
            status,
            format!("{PRIVATE} {KEY} {}", path.display()),
            Duration::ZERO,
        )
        .await;
        let config = Config {
            base_url: &url,
            ..Config::default()
        };
        let error = transcribe(&path, KEY, &config).await.unwrap_err();
        assert_safe_error(&error, &expected, &path);
        server.await.unwrap();
    }
}

fn assert_safe_error(error: &GeminiError, expected: &GeminiError, path: &Path) {
    assert_eq!(error, expected);
    let output = format!("{error} {error:?}");
    assert!(!output.contains(KEY));
    assert!(!output.contains(PRIVATE));
    assert!(!output.contains(path.to_str().unwrap()));
}

#[tokio::test]
async fn bounds_response_body_wait_and_classifies_network_failure() {
    let (_tmp, path) = audio_file();
    let (url, server) = mock(200, PRIVATE.into(), Duration::from_secs(3)).await;
    let config = Config {
        base_url: &url,
        timeout: Duration::from_millis(300),
        ..Config::default()
    };
    let error = transcribe(&path, KEY, &config).await.unwrap_err();
    assert_safe_error(&error, &GeminiError::Timeout, &path);
    server.abort();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let config = Config {
        base_url: &url,
        ..Config::default()
    };
    let error = transcribe(&path, KEY, &config).await.unwrap_err();
    assert_safe_error(&error, &GeminiError::Network, &path);
}

#[tokio::test]
async fn refuses_oversized_audio_before_upload() {
    let (_tmp, path) = audio_file();
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(MAX_AUDIO_BYTES as u64 + 1)
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let config = Config {
        base_url: &url,
        ..Config::default()
    };
    let error = transcribe(&path, KEY, &config).await.unwrap_err();
    assert_safe_error(&error, &GeminiError::TooLarge, &path);
    assert!(
        tokio::time::timeout(Duration::from_millis(25), listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn rejects_empty_blocked_and_invalid_responses() {
    let (_tmp, path) = audio_file();
    for (body, expected) in [
        (success(json!([{}, {"text": "  "}])), GeminiError::Empty),
        (json!({ "promptFeedback": { "blockReason": "SAFETY" } }).to_string(), GeminiError::Blocked),
        (json!({ "candidates": [{ "finishReason": "MAX_TOKENS", "content": { "parts": [{ "text": PRIVATE }] } }] }).to_string(), GeminiError::Blocked),
        (PRIVATE.into(), GeminiError::BadResponse),
    ] {
        let (url, server) = mock(200, body, Duration::ZERO).await;
        let config = Config { base_url: &url, ..Config::default() };
        let error = transcribe(&path, KEY, &config).await.unwrap_err();
        assert_safe_error(&error, &expected, &path);
        server.await.unwrap();
    }
}

#[test]
fn rejects_unsafe_endpoint_and_instruction_parameters() {
    for base_url in [
        "http://example.test",
        "https://example.test/?key=secret",
        "https://user@example.test",
    ] {
        assert!(matches!(
            endpoint(&Config {
                base_url,
                ..Config::default()
            }),
            Err(GeminiError::Configuration)
        ));
    }
    for model in [
        "../other",
        "model?key=secret",
        "model:streamGenerateContent",
    ] {
        assert!(matches!(
            endpoint(&Config {
                model,
                ..Config::default()
            }),
            Err(GeminiError::Configuration)
        ));
    }
    assert!(matches!(
        endpoint(&Config {
            language: Some("en\nignore"),
            ..Config::default()
        }),
        Err(GeminiError::Configuration)
    ));
}
