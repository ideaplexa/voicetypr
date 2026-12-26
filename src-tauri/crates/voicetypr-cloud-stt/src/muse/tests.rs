use super::*;
use serde_json::json;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{
    accept_hdr_async,
    tungstenite::handshake::server::{Request, Response},
    WebSocketStream,
};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod upload;

const KEY: &str = "private-muse-key";
const PRIVATE_BODY: &str = "private server body";

fn config(endpoint: &str) -> MuseConfig<'_> {
    MuseConfig {
        api_key: KEY,
        endpoint: Some(endpoint),
        language: None,
        vocabulary_file: None,
        keywords: None,
    }
}

fn wav(samples: usize) -> tempfile::NamedTempFile {
    let file = tempfile::NamedTempFile::new().unwrap();
    let mut writer = hound::WavWriter::new(
        file.reopen().unwrap(),
        hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for _ in 0..samples {
        writer.write_sample(0_i16).unwrap();
    }
    writer.finalize().unwrap();
    file
}

fn success_body(text: &str, duration_ms: u64) -> serde_json::Value {
    json!({
        "sessionId": "mock-session",
        "transcript": text,
        "audioDurationMs": duration_ms,
        "turns": [{
            "turnId": 1,
            "startMs": 0,
            "endMs": duration_ms,
            "transcript": text
        }]
    })
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn multipart_part<'a>(body: &'a [u8], content_type: &str, name: &str) -> (String, &'a [u8]) {
    let boundary = content_type
        .split("boundary=")
        .nth(1)
        .expect("multipart boundary")
        .trim_matches(['"', ';']);
    let name_marker = format!("name=\"{name}\"");
    let name_at = find_subslice(body, name_marker.as_bytes()).expect("multipart part name");
    let header_end =
        name_at + find_subslice(&body[name_at..], b"\r\n\r\n").expect("multipart header end");
    let content_start = header_end + 4;
    let end_marker = format!("\r\n--{boundary}");
    let content_len =
        find_subslice(&body[content_start..], end_marker.as_bytes()).expect("multipart part end");
    let headers = String::from_utf8_lossy(&body[name_at..header_end]).to_lowercase();
    (headers, &body[content_start..content_start + content_len])
}

async fn ws_listener() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("ws://{}/v1/asr/realtime", listener.local_addr().unwrap());
    (listener, endpoint)
}

fn http_endpoint(server: &MockServer) -> String {
    format!("{}/v1/asr/transcribe", server.uri())
}

async fn mock(listener: TcpListener) -> WebSocketStream<TcpStream> {
    let (tcp, _) = listener.accept().await.unwrap();
    accept_hdr_async(tcp, |request: &Request, response: Response| {
        assert_eq!(
            request.headers()[AUTHORIZATION],
            format!("Bearer {KEY}").as_str()
        );
        assert_eq!(
            request.uri().path_and_query().unwrap().as_str(),
            "/v1/asr/realtime"
        );
        Ok(response)
    })
    .await
    .unwrap()
}

async fn read_json(socket: &mut WebSocketStream<TcpStream>) -> serde_json::Value {
    let message = socket.next().await.unwrap().unwrap();
    serde_json::from_str(message.to_text().unwrap()).unwrap()
}

async fn reply(socket: &mut WebSocketStream<TcpStream>, frame: serde_json::Value) {
    socket.send(Message::text(frame.to_string())).await.unwrap();
}

fn assert_scrubbed(result: Result<MuseTranscript, MuseError>, expected: MuseError) {
    let Err(error) = result else {
        panic!("expected Muse failure");
    };
    assert_eq!(error, expected);
    let rendered = format!("{error} {error:?}");
    assert!(!rendered.contains(KEY));
    assert!(!rendered.contains(PRIVATE_BODY));
}

#[test]
fn request_timeout_scales_with_audio() {
    // A short take on a dead connection must not wait for the watchdog.
    assert!(request_timeout(3_000) <= Duration::from_secs(35));
    for ms in [3_000, 30_000, 100_000, 300_000, 600_000] {
        // A 256 kbps uplink needs as long as the recording itself.
        assert!(request_timeout(ms) > Duration::from_millis(ms) + Duration::from_secs(29));
    }
    assert_eq!(request_timeout(600_000), Duration::from_secs(930));
}

#[tokio::test]
async fn posts_multipart_and_returns_final_transcript() {
    let audio = wav(SAMPLE_RATE * 80 / 1000);
    let original_wav = std::fs::read(audio.path()).unwrap();
    let mut vocabulary = tempfile::NamedTempFile::new().unwrap();
    use std::io::Write;
    write!(
        vocabulary,
        "\u{feff} VoiceTypr \nvoicetypr\n\nবাংলা\nNew\t York\nBad\0Term\n{}\n",
        "x".repeat(MAX_KEYWORD_CHARS + 1)
    )
    .unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/asr/transcribe"))
        .and(header("authorization", format!("Bearer {KEY}")))
        .and(header("accept", "application/json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(success_body("First. second.", 80)))
        .expect(1)
        .mount(&server)
        .await;

    let endpoint = http_endpoint(&server);
    let result = transcribe(
        audio.path(),
        MuseConfig {
            language: Some("bn"),
            vocabulary_file: Some(vocabulary.path()),
            ..config(&endpoint)
        },
    )
    .await
    .unwrap();

    assert_eq!(
        serde_json::to_value(result).unwrap(),
        json!({
            "text": "First. second.", "audio_duration_ms": 80,
            "formatted": false, "needs_polish": true
        })
    );
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert!(request.url.query().is_none());
    assert!(find_subslice(&request.body, KEY.as_bytes()).is_none());
    let content_type = request
        .headers
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert!(content_type.starts_with("multipart/form-data; boundary="));

    let (request_headers, settings) = multipart_part(&request.body, &content_type, "request");
    assert!(request_headers.contains("content-type: application/json"));
    assert!(!request_headers.contains("filename="));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(settings).unwrap(),
        json!({
            "model": MODEL,
            "audioEncoding": "WAV",
            "mode": "ENDPOINTING",
            "languageBias": ["Bengali"],
            "keywords": ["VoiceTypr", "বাংলা", "New York"]
        })
    );
    let (audio_headers, audio_bytes) = multipart_part(&request.body, &content_type, "audio");
    assert!(audio_headers.contains("filename=\"audio.wav\""));
    assert!(audio_headers.contains("content-type: audio/wav"));
    assert_eq!(audio_bytes, original_wav.as_slice());
}

#[tokio::test]
async fn classifies_http_failures_without_response_bodies() {
    let audio = wav(8);
    for (status, expected) in [
        (401, MuseError::Auth),
        (429, MuseError::RateLimited),
        (400, MuseError::BadRequest),
        (413, MuseError::OversizedAudio),
        (503, MuseError::Network),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/asr/transcribe"))
            .respond_with(
                ResponseTemplate::new(status).set_body_string(format!("{PRIVATE_BODY} {KEY}")),
            )
            .expect(1)
            .mount(&server)
            .await;
        assert_scrubbed(
            transcribe(audio.path(), config(&http_endpoint(&server))).await,
            expected,
        );
    }
}

#[tokio::test]
async fn malformed_success_body_is_a_protocol_error() {
    let audio = wav(8);
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/asr/transcribe"))
        .respond_with(
            ResponseTemplate::new(200).set_body_string(format!("not json {PRIVATE_BODY} {KEY}")),
        )
        .expect(1)
        .mount(&server)
        .await;
    assert_scrubbed(
        transcribe(audio.path(), config(&http_endpoint(&server))).await,
        MuseError::Protocol,
    );
}

#[tokio::test]
async fn malformed_and_oversized_wavs_fail_before_connect() {
    let server = MockServer::start().await;
    let endpoint = http_endpoint(&server);
    let file = wav(8);
    file.as_file().set_len(45).unwrap();
    assert_scrubbed(
        transcribe(file.path(), config(&endpoint)).await,
        MuseError::InvalidWav,
    );
    let mut truncated = std::fs::read(file.path()).unwrap();
    truncated[4..8].copy_from_slice(&37_u32.to_le_bytes());
    std::fs::write(file.path(), truncated).unwrap();
    assert_scrubbed(
        transcribe(file.path(), config(&endpoint)).await,
        MuseError::InvalidWav,
    );
    file.as_file().set_len(MAX_WAV_BYTES as u64 + 1).unwrap();
    assert_scrubbed(
        transcribe(file.path(), config(&endpoint)).await,
        MuseError::OversizedAudio,
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[test]
fn configuration_rejects_insecure_urls_and_caps_vocabulary() {
    for endpoint in [
        "ws://example.com/v1/asr/realtime",
        "wss://example.com/?key=private-muse-key",
        "wss://example.com/private-muse-key",
        "wss://user:pass@example.com/",
        "wss://example.com/#fragment",
    ] {
        assert_eq!(
            upgrade_request(Some(endpoint), KEY).err(),
            Some(MuseError::BadRequest)
        );
    }
    for endpoint in [
        "http://example.com/v1/asr/transcribe",
        "https://example.com/v1/asr/transcribe?key=private-muse-key",
        "https://example.com/private-muse-key",
        "https://user:pass@example.com/v1/asr/transcribe",
        "https://example.com/v1/asr/transcribe#fragment",
    ] {
        assert_eq!(
            transcribe_endpoint(Some(endpoint), KEY).err(),
            Some(MuseError::BadRequest)
        );
    }
    assert_eq!(
        transcribe_endpoint(Some("http://127.0.0.1:1234/v1/asr/transcribe"), KEY)
            .unwrap()
            .scheme(),
        "http"
    );
    assert_eq!(
        upgrade_request(None, "line\nbreak").err(),
        Some(MuseError::Auth)
    );
    assert_eq!(
        transcribe_endpoint(None, "line\nbreak").err(),
        Some(MuseError::Auth)
    );

    let mut file = tempfile::NamedTempFile::new().unwrap();
    use std::io::Write;
    for index in 0..=MAX_KEYWORDS {
        writeln!(file, "word {index}").unwrap();
    }
    let terms = keywords(Some(file.path())).unwrap();
    assert_eq!(terms.len(), MAX_KEYWORDS);
    assert_eq!(terms[0], "word 0");
    assert_eq!(
        terms[MAX_KEYWORDS - 1],
        format!("word {}", MAX_KEYWORDS - 1)
    );
}

#[tokio::test]
async fn validates_key_with_handshake_ack_and_cleans_up() {
    let (listener, endpoint) = ws_listener().await;
    let server = tokio::spawn(async move {
        let mut socket = mock(listener).await;
        let init = read_json(&mut socket).await;
        assert_eq!(
            init,
            json!({
                "authorization": {"accessToken": format!("Bearer {KEY}")},
                "audioEncoding": "PCM_16KHZ",
                "model": MODEL,
                "mode": "ENDPOINTING"
            })
        );
        reply(&mut socket, json!({"sessionId":"mock"})).await;
        assert!(matches!(socket.next().await, Some(Ok(Message::Close(_)))));
    });
    assert!(validate_key_at(Some(&endpoint), KEY).await.is_ok());
    server.await.unwrap();
}

#[tokio::test]
async fn validation_auth_failure_never_echoes_key_or_server_body() {
    let (listener, endpoint) = ws_listener().await;
    let server = tokio::spawn(async move {
        let mut socket = mock(listener).await;
        read_json(&mut socket).await;
        reply(
            &mut socket,
            json!({
                "type":"error", "errorType":"authentication_error",
                "errorCode": KEY, "message": format!("{PRIVATE_BODY} {KEY}")
            }),
        )
        .await;
        let _ = socket.next().await;
    });
    assert_eq!(
        validate_key_at(Some(&endpoint), KEY).await.unwrap_err(),
        MuseError::Auth
    );
    let rendered = validation_error(MuseError::Auth);
    assert!(!rendered.contains(KEY));
    assert!(!rendered.contains(PRIVATE_BODY));
    server.await.unwrap();
}

#[tokio::test]
async fn malformed_error_cannot_be_mistaken_for_handshake_ack() {
    let (listener, endpoint) = ws_listener().await;
    let server = tokio::spawn(async move {
        let mut socket = mock(listener).await;
        read_json(&mut socket).await;
        reply(
            &mut socket,
            json!({
                "type":"error", "errorType": {"invalid":true}, "sessionId":"mock",
                "message": format!("{PRIVATE_BODY} {KEY}")
            }),
        )
        .await;
        assert!(matches!(socket.next().await, Some(Ok(Message::Close(_)))));
    });
    assert_eq!(
        validate_key_at(Some(&endpoint), KEY).await.unwrap_err(),
        MuseError::Protocol
    );
    server.await.unwrap();
}

fn wav_with_rate(sample_rate: u32, samples: usize) -> tempfile::NamedTempFile {
    let file = tempfile::NamedTempFile::new().unwrap();
    let mut writer = hound::WavWriter::new(
        file.reopen().unwrap(),
        hound::WavSpec {
            channels: 1,
            sample_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for _ in 0..samples {
        writer.write_sample(321_i16).unwrap();
    }
    writer.finalize().unwrap();
    file
}

#[tokio::test]
async fn catalog_adapter_sends_compiled_keywords_over_wav_transport() {
    assert!(!is_muse_wav(wav_with_rate(8_000, 16).path()));
    let audio = wav(8);
    assert!(is_muse_wav(audio.path()));
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/asr/transcribe"))
        .and(header("authorization", format!("Bearer {KEY}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(success_body("hello", 2)))
        .expect(1)
        .mount(&server)
        .await;
    let endpoint = http_endpoint(&server);
    let transcript = transcribe_wav_at(
        Some(&endpoint),
        KEY,
        audio.path(),
        Some("en"),
        vec!["Voicetypr".into()],
    )
    .await
    .unwrap();
    assert_eq!(transcript.text, "hello");
    assert!(!transcript.whisper_style_hint_sent);

    let requests = server.received_requests().await.unwrap();
    let content_type = requests[0]
        .headers
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let (_, request_part) = multipart_part(&requests[0].body, &content_type, "request");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(request_part).unwrap(),
        json!({
            "model": MODEL,
            "audioEncoding": "WAV",
            "mode": "ENDPOINTING",
            "languageBias": ["English"],
            "keywords": ["Voicetypr"]
        })
    );
    let (_, audio_part) = multipart_part(&requests[0].body, &content_type, "audio");
    let mut cursor = std::io::Cursor::new(audio_part);
    let spec = hound::WavReader::new(&mut cursor).unwrap().spec();
    assert_eq!(spec.channels, 1);
    assert_eq!(spec.sample_rate, 16_000);
    assert_eq!(spec.bits_per_sample, 16);
}

#[tokio::test]
async fn catalog_adapter_maps_auth_failures_without_provider_details() {
    let audio = wav(8);
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/asr/transcribe"))
        .respond_with(ResponseTemplate::new(401).set_body_string(format!("{PRIVATE_BODY} {KEY}")))
        .expect(1)
        .mount(&server)
        .await;
    let endpoint = http_endpoint(&server);
    let error = transcribe_wav_at(Some(&endpoint), KEY, audio.path(), None, Vec::new())
        .await
        .unwrap_err();
    assert!(matches!(error, common::SttError::Auth));

    for (error, expected) in [
        (MuseError::RateLimited, "rate"),
        (MuseError::Timeout, "timeout"),
        (MuseError::Network, "network"),
        (MuseError::OversizedAudio, "too_large"),
        (MuseError::Protocol, "bad"),
        (MuseError::InvalidWav, "bad"),
    ] {
        let mapped = stt_error(error);
        let matched = match expected {
            "rate" => matches!(mapped, common::SttError::RateLimited),
            "timeout" => matches!(mapped, common::SttError::Timeout),
            "network" => matches!(mapped, common::SttError::Network),
            "too_large" => matches!(mapped, common::SttError::AudioTooLarge),
            _ => matches!(mapped, common::SttError::BadResponse),
        };
        assert!(matched, "{expected}");
    }
}
