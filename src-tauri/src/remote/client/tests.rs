use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use reqwest::StatusCode;
use voicetypr_core::remote_protocol::{RemoteDeliveryMode, DELIVERY_HEADER};

use super::error::{classify_reqwest_error, RemoteClientError, RemoteEndpoint};
use super::http::{parse_json_value, read_capped_bytes, redact_body};
use super::requests::{context_header_value, transcribe_audio};
use super::timeout::{calculate_timeout_ms, timeout_ms_for_wav_file, wav_duration_ms};
use super::types::{RemoteServerConnection, TranscriptionRequest, TranscriptionSource};
use crate::remote::server::TranscribeResponse;

fn write_wav(path: &std::path::Path, sample_rate: u32, channels: u16, secs: f32) {
    let spec = hound::WavSpec {
        channels,
        sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    let frames = (secs * sample_rate as f32) as usize;
    for _ in 0..frames {
        for _ in 0..channels {
            writer.write_sample(0i16).unwrap();
        }
    }
    writer.finalize().unwrap();
}

#[test]
fn stereo_wav_duration_is_not_divided_by_channels_twice() {
    let file = tempfile::NamedTempFile::new().unwrap();
    write_wav(file.path(), 16_000, 2, 1.0);
    let duration = wav_duration_ms(file.path().to_str().unwrap()).unwrap();
    assert_eq!(duration, 1000);
}

#[test]
fn a_recording_that_cannot_be_read_is_never_named_in_the_log() {
    let missing = "/Users/jane/Library/Application Support/Voicetypr/recordings/private-take.wav";
    let dir = tempfile::tempdir().unwrap();
    let garbled = dir.path().join("private-take.wav");
    std::fs::write(&garbled, b"not a wav").unwrap();
    for path in [missing, garbled.to_str().unwrap()] {
        let reason = wav_duration_ms(path).unwrap_err();
        assert!(
            reason.starts_with("Could not inspect audio duration"),
            "{reason}"
        );
        assert!(
            !reason.contains("private-take") && !reason.contains("jane"),
            "{reason}"
        );
        assert_eq!(
            timeout_ms_for_wav_file(path, TranscriptionSource::Upload),
            calculate_timeout_ms(0, TranscriptionSource::Upload)
        );
    }
}

#[test]
fn a_malformed_peer_response_never_quotes_its_text_in_the_error() {
    #[derive(Debug, serde::Deserialize)]
    #[allow(dead_code)]
    struct Reply {
        duration_ms: u64,
    }
    for body in [
        &br#"{"duration_ms":"meet me at the clinic at nine"}"#[..],
        &br#"{"duration_ms": 1, "text": "meet me at the clinic"#[..],
    ] {
        let error = parse_json_value::<Reply>(RemoteEndpoint::Transcribe, body).unwrap_err();
        for logged in [error.to_string(), format!("{error:?}")] {
            assert!(!logged.contains("clinic"), "{logged}");
        }
    }
}

#[tokio::test]
async fn a_peer_url_never_reaches_the_error_text() {
    let error = reqwest::Client::new()
        .get("http://127.0.0.1:1/meet-me-at-the-clinic")
        .send()
        .await
        .unwrap_err();
    let error = classify_reqwest_error(RemoteEndpoint::Status, error, 1_000);
    for logged in [error.to_string(), format!("{error:?}")] {
        assert!(!logged.contains("clinic"), "{logged}");
    }
}

#[test]
fn test_connection_urls() {
    let conn = RemoteServerConnection::new("localhost".to_string(), 47842, None);
    assert!(conn.status_url().contains("/api/v1/status"));
    assert!(conn.transcribe_url().contains("/api/v1/transcribe"));
}

#[test]
fn transcription_request_defaults_to_audio_only() {
    let request = TranscriptionRequest::new(vec![1, 2, 3], TranscriptionSource::Upload);

    assert_eq!(request.audio_data, vec![1, 2, 3]);
    assert_eq!(request.source, TranscriptionSource::Upload);
    assert!(request.spoken_language.is_none());
    assert!(request.transcription_task.is_none());
    assert!(request.context.is_none());
}

#[test]
fn transcription_request_context_header_is_optional() {
    let request = TranscriptionRequest::new(vec![1], TranscriptionSource::LiveRecording)
        .with_context(Some("project terms".to_string()));

    assert_eq!(request.context.as_deref(), Some("project terms"));
    assert_eq!(
        context_header_value(&request),
        Some(BASE64.encode("project terms".as_bytes()))
    );

    let empty_context = TranscriptionRequest::new(vec![1], TranscriptionSource::LiveRecording)
        .with_context(Some(String::new()));
    assert_eq!(context_header_value(&empty_context), None);

    let no_context =
        TranscriptionRequest::new(vec![1], TranscriptionSource::LiveRecording).with_context(None);
    assert_eq!(context_header_value(&no_context), None);
}

#[test]
fn transcription_request_carries_language_and_task_headers() {
    let request = TranscriptionRequest::new(vec![1], TranscriptionSource::LiveRecording)
        .with_language_and_task(
            Some("en".to_string()),
            Some("translate_to_english".to_string()),
        );

    assert_eq!(request.spoken_language.as_deref(), Some("en"));
    assert_eq!(
        request.transcription_task.as_deref(),
        Some("translate_to_english")
    );
}

#[test]
fn redact_body_never_exposes_raw_content() {
    let secret = "super secret dictated transcript";
    let marker = redact_body(secret.as_bytes());

    assert!(
        !marker.contains(secret),
        "raw content leaked into marker: {marker}"
    );
    assert!(
        marker.contains(&secret.len().to_string()),
        "byte length missing: {marker}"
    );
    assert!(
        marker.contains("sha256/"),
        "hash fingerprint missing: {marker}"
    );
    // Deterministic for identical input.
    assert_eq!(redact_body(secret.as_bytes()), marker);
    // Distinct content yields a distinct fingerprint.
    assert_ne!(redact_body(b"totally different content"), marker);
}

#[test]
fn parse_json_value_redacts_response_schema_body() {
    // Valid JSON that does NOT match the expected schema: the server returned
    // a transcription-shaped body we cannot deserialize. Previously the whole
    // body (which may hold dictated text) was captured verbatim into the
    // error and leaked via server_error_body(); it must now be redacted.
    #[derive(Debug, serde::Deserialize)]
    #[allow(dead_code)]
    struct TranscribeShape {
        text: String,
    }

    let secret = "the quick brown fox";
    let body = format!(r#"{{"not_text":"{secret}"}}"#); // valid JSON, missing `text`
    let err = parse_json_value::<TranscribeShape>(RemoteEndpoint::Transcribe, body.as_bytes())
        .expect_err("schema mismatch should error");

    let leaked = err.server_error_body().unwrap_or_default();
    assert!(!leaked.contains(secret), "raw transcript leaked: {leaked}");
    assert!(
        leaked.starts_with("<redacted"),
        "expected redacted marker: {leaked}"
    );
}

#[test]
fn parse_json_value_redacts_response_decode_body() {
    let secret = "not-valid-json-body-with-credentials";
    let err = parse_json_value::<serde_json::Value>(RemoteEndpoint::Transcribe, secret.as_bytes())
        .expect_err("invalid JSON should error");

    let leaked = err.server_error_body().unwrap_or_default();
    assert!(!leaked.contains(secret), "raw body leaked: {leaked}");
    assert!(
        leaked.starts_with("<redacted"),
        "expected redacted marker: {leaked}"
    );
}

#[tokio::test]
async fn read_capped_bytes_rejects_response_above_limit() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/transcribe"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![b'x'; 64]))
        .mount(&server)
        .await;

    let response = reqwest::Client::new()
        .post(format!("{}/api/v1/transcribe", server.uri()))
        .send()
        .await
        .expect("mock request should succeed");

    let err = read_capped_bytes(response, RemoteEndpoint::Transcribe, 8, 1_000)
        .await
        .expect_err("oversized response must be rejected before buffering");
    assert_eq!(err.status_code(), Some(StatusCode::PAYLOAD_TOO_LARGE));
}

#[tokio::test]
async fn read_capped_bytes_returns_body_within_limit() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let payload = br#"{"text":"hello"}"#.to_vec();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/transcribe"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(payload.clone()))
        .mount(&server)
        .await;

    let response = reqwest::Client::new()
        .post(format!("{}/api/v1/transcribe", server.uri()))
        .send()
        .await
        .expect("mock request should succeed");

    let body = read_capped_bytes(response, RemoteEndpoint::Transcribe, 1024, 1_000)
        .await
        .expect("body within cap should be returned");
    assert_eq!(body, payload);
}

/// A consented legacy (plaintext) host whose transcribe endpoint replies with `response`.
async fn transcribe_against(
    delivery: Option<RemoteDeliveryMode>,
    response: wiremock::ResponseTemplate,
) -> (
    Result<TranscribeResponse, RemoteClientError>,
    wiremock::Request,
) {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/status"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "protocol_version": 2 })),
        )
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/transcribe"))
        .respond_with(response)
        .mount(&server)
        .await;

    let address = server.address();
    let mut connection =
        RemoteServerConnection::new(address.ip().to_string(), address.port(), None);
    connection.plaintext_allowed = true;
    let request =
        TranscriptionRequest::new(vec![1], TranscriptionSource::Upload).with_delivery(delivery);
    let result = transcribe_audio(&connection, request, 5_000).await;
    let sent = server
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .find(|request| request.url.path() == "/api/v1/transcribe")
        .expect("transcribe request should be sent");
    (result, sent)
}

fn transcript_reply(delivered: Option<bool>) -> wiremock::ResponseTemplate {
    let mut body = serde_json::json!({ "text": "hello", "duration_ms": 1, "model": "base" });
    if let Some(delivered) = delivered {
        body["delivered"] = delivered.into();
    }
    wiremock::ResponseTemplate::new(200).set_body_json(body)
}

#[tokio::test]
async fn return_text_delivery_sends_no_header() {
    for delivery in [None, Some(RemoteDeliveryMode::ReturnText)] {
        let (result, sent) = transcribe_against(delivery, transcript_reply(None)).await;
        assert_eq!(result.unwrap().delivered, None);
        assert!(!sent.headers.contains_key(DELIVERY_HEADER));
    }
}

#[tokio::test]
async fn paste_delivery_sends_header_and_surfaces_the_host_result() {
    for delivered in [true, false] {
        let (result, sent) = transcribe_against(
            Some(RemoteDeliveryMode::PasteAtCursor),
            transcript_reply(Some(delivered)),
        )
        .await;
        assert_eq!(result.unwrap().delivered, Some(delivered));
        assert_eq!(sent.headers[DELIVERY_HEADER], "paste_at_cursor");
    }
}

#[tokio::test]
async fn delivery_refusals_are_typed_errors() {
    let refusal = |status: u16, code: &str| {
        wiremock::ResponseTemplate::new(status).set_body_json(serde_json::json!({ "error": code }))
    };
    let paste = Some(RemoteDeliveryMode::PasteAtCursor);

    let (result, _) = transcribe_against(paste, refusal(403, "remote_paste_disabled")).await;
    assert!(matches!(
        result,
        Err(RemoteClientError::RemotePasteDisabled { .. })
    ));

    let (result, _) = transcribe_against(paste, refusal(400, "invalid_delivery_mode")).await;
    assert!(matches!(
        result,
        Err(RemoteClientError::InvalidDeliveryMode { .. })
    ));
}

#[tokio::test]
async fn status_and_model_control_reject_oversized_responses() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let oversized = vec![b'a'; 1024 * 1024 + 64];

    // 1. Oversized /api/v1/status response rejected by test_connection.
    let status_server = MockServer::start().await;
    // Unauthenticated transport probe sees 401 (password-protected legacy server),
    // then the authenticated status request receives an oversized body.
    Mock::given(method("GET"))
        .and(path("/api/v1/status"))
        .and(wiremock::matchers::header("X-Voicetypr-Key", "secret"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(oversized.clone()))
        .mount(&status_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/status"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&status_server)
        .await;

    let mut status_conn = RemoteServerConnection::new(
        status_server.address().ip().to_string(),
        status_server.address().port(),
        Some("secret".to_string()),
    );
    status_conn.plaintext_allowed = true;
    let err = super::requests::test_connection(&status_conn)
        .await
        .expect_err("oversized status response must be rejected");
    assert_eq!(err.status_code(), Some(StatusCode::PAYLOAD_TOO_LARGE));

    // 2. Oversized GET and PATCH /api/v1/control/models responses rejected.
    let control_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/status"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "protocol_version": 2 })),
        )
        .mount(&control_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/control/models"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(oversized.clone()))
        .mount(&control_server)
        .await;
    Mock::given(method("PATCH"))
        .and(path("/api/v1/control/models"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(oversized))
        .mount(&control_server)
        .await;

    let mut control_conn = RemoteServerConnection::new(
        control_server.address().ip().to_string(),
        control_server.address().port(),
        Some("secret".to_string()),
    );
    control_conn.plaintext_allowed = true;

    let get_err = super::requests::get_model_control(&control_conn)
        .await
        .expect_err("oversized get_model_control response must be rejected");
    assert_eq!(get_err.status_code(), Some(StatusCode::PAYLOAD_TOO_LARGE));

    let patch_err = super::requests::update_model_control(
        &control_conn,
        crate::remote::server::RemoteModelControlUpdate {
            model: "base.en".to_string(),
            engine: "whisper".to_string(),
        },
    )
    .await
    .expect_err("oversized update_model_control response must be rejected");
    assert_eq!(patch_err.status_code(), Some(StatusCode::PAYLOAD_TOO_LARGE));
}
