use super::rest::{transcribe_at, validate_key_at};
use super::ws::{open, rt_model, ws_url, AssemblyAiStreamConfig};
use super::{
    ASSEMBLYAI_37_RT_AGENT_MODEL, ASSEMBLYAI_37_RT_MODEL, DEFAULT_MODEL, STREAMING_LANGUAGES,
    UNIVERSAL_2_MODEL,
};
use crate::common::SttError;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{
    accept_hdr_async,
    tungstenite::{
        handshake::server::{Request, Response},
        http::header::AUTHORIZATION,
        protocol::{frame::coding::CloseCode, CloseFrame},
        Message,
    },
    WebSocketStream,
};
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: &str = "private-assemblyai-test-key";
const AUDIO: &[u8] = b"RIFF private audio bytes";

fn audio_file() -> tempfile::NamedTempFile {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    file.write_all(AUDIO).unwrap();
    file
}

async fn mount_upload_and_create(server: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/v2/upload"))
        .and(header("authorization", KEY))
        .and(header("content-type", "application/octet-stream"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "upload_url": "https://upload.example/private-upload-url"
        })))
        .expect(1)
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v2/transcript"))
        .and(header("authorization", KEY))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "transcript-1", "status": "queued"
        })))
        .expect(1)
        .mount(server)
        .await;
}

fn completed_body() -> Value {
    json!({
        "id": "transcript-1",
        "status": "completed",
        "text": "Hello world.",
        "words": [
            {"text":"Hello","start":10,"end":210,"speaker":"A","confidence":0.91},
            {"text":"world.","start":220,"end":610,"speaker":"B","confidence":0.92}
        ]
    })
}

#[test]
fn rest_polling_budget_covers_the_full_executor_budget() {
    assert!(
        super::rest::POLL_TIMEOUT >= crate::common::REQUEST_TIMEOUT
            && super::rest::POLL_TIMEOUT.as_secs() >= 180
    );
}

mod rest_cleanup_tests;
use rest_cleanup_tests::wait_for_request_count;

#[tokio::test]
async fn rest_flow_uploads_submits_polls_diarizes_and_deletes() {
    let server = MockServer::start().await;
    mount_upload_and_create(&server).await;
    let polls = Arc::new(AtomicUsize::new(0));
    let poll_count = polls.clone();
    Mock::given(method("GET"))
        .and(path("/v2/transcript/transcript-1"))
        .and(header("authorization", KEY))
        .respond_with(move |_: &wiremock::Request| {
            let body = match poll_count.fetch_add(1, Ordering::SeqCst) {
                0 => json!({"id":"transcript-1","status":"queued"}),
                1 => json!({"id":"transcript-1","status":"processing"}),
                _ => completed_body(),
            };
            ResponseTemplate::new(200).set_body_json(body)
        })
        .expect(3)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v2/transcript/transcript-1"))
        .and(header("authorization", KEY))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    let audio = audio_file();
    let keyterms = vec!["Voicetypr".to_string(), "AssemblyAI".to_string()];
    let transcript = transcribe_at(
        &server.uri(),
        KEY,
        DEFAULT_MODEL,
        audio.path(),
        Some("en"),
        &keyterms,
        true,
    )
    .await
    .unwrap();

    assert_eq!(transcript.text, "Hello world.");
    assert!(!transcript.whisper_style_hint_sent);
    assert_eq!(transcript.words.len(), 2);
    assert_eq!(transcript.words[0].start_ms, Some(10));
    assert_eq!(transcript.words[0].end_ms, Some(210));
    assert_eq!(transcript.words[0].speaker_id.as_deref(), Some("Speaker A"));
    assert_eq!(transcript.words[1].speaker_id.as_deref(), Some("Speaker B"));
    assert_eq!(transcript.words[1].confidence, Some(0.92));

    wait_for_request_count(&server, 6).await;
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 6);
    assert_eq!(requests[0].body, AUDIO);
    let create: Value = serde_json::from_slice(&requests[1].body).unwrap();
    assert_eq!(
        create["audio_url"],
        "https://upload.example/private-upload-url"
    );
    assert_eq!(
        create["speech_models"],
        json!([DEFAULT_MODEL, UNIVERSAL_2_MODEL])
    );
    assert_eq!(create["language_code"], "en");
    assert!(create.get("language_detection").is_none());
    assert_eq!(create["keyterms_prompt"], json!(keyterms));
    assert_eq!(create["speaker_labels"], true);
    assert_eq!(create["disfluencies"], true);
    assert!(!create.to_string().contains(KEY));
    server.verify().await;
}

#[tokio::test]
async fn universal_2_requests_only_universal_2_and_language_detection() {
    let server = MockServer::start().await;
    mount_upload_and_create(&server).await;
    Mock::given(method("GET"))
        .and(path("/v2/transcript/transcript-1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(completed_body()))
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v2/transcript/transcript-1"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    let audio = audio_file();
    transcribe_at(
        &server.uri(),
        KEY,
        UNIVERSAL_2_MODEL,
        audio.path(),
        None,
        &[],
        false,
    )
    .await
    .unwrap();

    wait_for_request_count(&server, 4).await;
    let requests = server.received_requests().await.unwrap();
    let create: Value = serde_json::from_slice(&requests[1].body).unwrap();
    assert_eq!(create["speech_models"], json!([UNIVERSAL_2_MODEL]));
    assert_eq!(create["language_detection"], true);
    assert!(create.get("language_code").is_none());
    assert!(create.get("keyterms_prompt").is_none());
    assert!(create.get("speaker_labels").is_none());
    assert_eq!(create["disfluencies"], true);
    server.verify().await;
}

#[tokio::test]
async fn validation_maps_auth_and_rate_limit_cleanly() {
    for (status, auth) in [(401, true), (403, true), (429, false)] {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v2/transcript"))
            .and(query_param("limit", "1"))
            .and(header("authorization", KEY))
            .respond_with(ResponseTemplate::new(status).set_body_string("private failure body"))
            .expect(if status == 429 { 2 } else { 1 })
            .mount(&server)
            .await;
        let error = validate_key_at(&server.uri(), KEY).await.unwrap_err();
        if auth {
            assert!(matches!(error, SttError::Auth), "{status}: {error:?}");
        } else {
            assert!(
                matches!(error, SttError::RateLimited),
                "{status}: {error:?}"
            );
        }
        server.verify().await;
    }
}

#[tokio::test]
async fn transcript_job_error_fails_and_still_deletes_the_record() {
    let server = MockServer::start().await;
    mount_upload_and_create(&server).await;
    Mock::given(method("GET"))
        .and(path("/v2/transcript/transcript-1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id":"transcript-1", "status":"error", "error":"private provider detail"
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v2/transcript/transcript-1"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    let audio = audio_file();
    let error = transcribe_at(
        &server.uri(),
        KEY,
        DEFAULT_MODEL,
        audio.path(),
        Some("en"),
        &[],
        false,
    )
    .await
    .unwrap_err();
    assert!(matches!(error, SttError::Server));
    wait_for_request_count(&server, 4).await;
    server.verify().await;
}

#[test]
fn realtime_model_language_and_endpoint_rules_match_the_streaming_contract() {
    assert_eq!(STREAMING_LANGUAGES.len(), 32);
    assert_eq!(rt_model(DEFAULT_MODEL), ASSEMBLYAI_37_RT_AGENT_MODEL);
    assert_eq!(rt_model(UNIVERSAL_2_MODEL), ASSEMBLYAI_37_RT_MODEL);
    let url = ws_url(None, DEFAULT_MODEL, KEY, Some(" en-US ")).unwrap();
    let pairs: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(pairs.get("sample_rate").map(String::as_str), Some("16000"));
    assert_eq!(pairs.get("encoding").map(String::as_str), Some("pcm_s16le"));
    assert!(!pairs.contains_key("format_turns"));
    assert_eq!(
        pairs.get("speech_model").map(String::as_str),
        Some(ASSEMBLYAI_37_RT_AGENT_MODEL)
    );
    assert_eq!(
        pairs.get("language_codes").map(String::as_str),
        Some(r#"["en"]"#)
    );
    assert!(!url.as_str().contains(KEY));
    for (language, supported) in [
        ("en", true),
        ("yue", true),
        ("zh-Hans", true),
        ("nn", true),
        ("bn", false),
        ("pl", false),
        ("uk", false),
        ("id", false),
        ("cs", false),
        ("el", false),
    ] {
        assert_eq!(
            super::supports_streaming_language(language),
            supported,
            "{language}"
        );
    }
    assert!(ws_url(None, DEFAULT_MODEL, KEY, Some("bn")).is_err());
    for language in ["", "auto", "multilingual"] {
        assert!(
            ws_url(None, DEFAULT_MODEL, KEY, Some(language))
                .unwrap()
                .query_pairs()
                .all(|(key, _)| key != "language_codes"),
            "{language} must use native language detection"
        );
    }
    assert!(ws_url(Some("ws://example.com/v3/ws"), DEFAULT_MODEL, KEY, None).is_err());
    assert!(ws_url(Some("wss://example.com/v3/ws"), DEFAULT_MODEL, KEY, None).is_ok());
}

type PartialEvents = Arc<Mutex<Vec<(String, String)>>>;

fn partial_capture() -> (PartialEvents, impl Fn(String, String) + Send + 'static) {
    let partials = Arc::new(Mutex::new(Vec::new()));
    let seen = partials.clone();
    (partials, move |committed, tentative| {
        seen.lock().unwrap().push((committed, tentative))
    })
}

fn stream_config(endpoint: String, sample_rate: u32, channels: u16) -> AssemblyAiStreamConfig {
    AssemblyAiStreamConfig {
        api_key: KEY.to_string(),
        endpoint: Some(endpoint),
        model: DEFAULT_MODEL.to_string(),
        sample_rate,
        channels,
        language: None,
        keyterms: vec![],
    }
}

async fn listener() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("ws://{}/v3/ws", listener.local_addr().unwrap());
    (listener, endpoint)
}

async fn mock_ws(listener: TcpListener) -> WebSocketStream<TcpStream> {
    let (tcp, _) = listener.accept().await.unwrap();
    accept_hdr_async(tcp, |request: &Request, response: Response| {
        assert_eq!(request.headers()[AUTHORIZATION].to_str().unwrap(), KEY);
        let url = reqwest::Url::parse(&format!(
            "ws://localhost{}",
            request.uri().path_and_query().unwrap()
        ))
        .unwrap();
        let pairs: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(pairs.get("sample_rate").map(String::as_str), Some("16000"));
        assert_eq!(pairs.get("encoding").map(String::as_str), Some("pcm_s16le"));
        assert!(!pairs.contains_key("format_turns"));
        assert!(!pairs.contains_key("language_codes"));
        assert_eq!(
            pairs.get("speech_model").map(String::as_str),
            Some(ASSEMBLYAI_37_RT_AGENT_MODEL)
        );
        assert!(!request.uri().to_string().contains(KEY));
        Ok(response)
    })
    .await
    .unwrap()
}

async fn reply(socket: &mut WebSocketStream<TcpStream>, frame: Value) {
    socket.send(Message::text(frame.to_string())).await.unwrap();
}

fn turn(order: u64, transcript: &str, end: bool, formatted: bool) -> Value {
    json!({
        "type":"Turn",
        "turn_order":order,
        "transcript":transcript,
        "end_of_turn":end,
        "turn_is_formatted":formatted
    })
}

async fn send_begin(socket: &mut WebSocketStream<TcpStream>) {
    reply(
        socket,
        json!({"type":"Begin","id":"session","expires_at":1,"configuration":{"model":ASSEMBLYAI_37_RT_AGENT_MODEL}}),
    )
    .await;
}

#[tokio::test]
async fn loopback_resamples_frames_commits_monotonically_and_returns_exact_final() {
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move {
        let mut socket = mock_ws(listener).await;
        send_begin(&mut socket).await;
        let mut binary_sizes = Vec::new();
        let mut sent_turns = false;
        loop {
            match socket.next().await.unwrap().unwrap() {
                Message::Binary(bytes) => {
                    binary_sizes.push(bytes.len());
                    if !sent_turns {
                        sent_turns = true;
                        reply(&mut socket, turn(0, "Hel", false, false)).await;
                        reply(&mut socket, turn(0, "Hello", true, false)).await;
                        reply(&mut socket, turn(0, "Hello.", true, true)).await;
                        reply(&mut socket, turn(1, "wor", false, false)).await;
                        reply(&mut socket, turn(1, "world", true, false)).await;
                        reply(&mut socket, turn(1, "world.", true, true)).await;
                    }
                }
                Message::Text(body) => {
                    assert_eq!(
                        serde_json::from_str::<Value>(&body).unwrap(),
                        json!({"type":"Terminate"})
                    );
                    reply(
                        &mut socket,
                        json!({"type":"Termination","audio_duration_seconds":1,"session_duration_seconds":1}),
                    )
                    .await;
                    return binary_sizes;
                }
                other => panic!("unexpected frame: {other:?}"),
            }
        }
    });

    let (partials, on_partial) = partial_capture();
    let stream = open(stream_config(endpoint, 48_000, 2), on_partial);
    // Ten 50 ms capture-shaped chunks: 48 kHz stereo in, 16 kHz mono out.
    for _ in 0..10 {
        let mut chunk = Vec::with_capacity(4_800);
        for _ in 0..2_400 {
            chunk.push(1_200_i16);
            chunk.push(800_i16);
        }
        stream.send_chunk(&chunk).unwrap();
    }
    assert_eq!(stream.finalize().await.unwrap(), "Hello. world.");
    let binary_sizes = server.await.unwrap();
    assert!(binary_sizes.len() >= 5, "sizes: {binary_sizes:?}");
    for full in &binary_sizes[..binary_sizes.len() - 1] {
        assert_eq!(*full, 3_200, "non-final frames are exactly 100 ms");
    }
    let tail = *binary_sizes.last().unwrap();
    assert!((1_600..=3_200).contains(&tail), "tail size {tail}");
    assert_eq!(tail % 2, 0);

    let partials = partials.lock().unwrap();
    assert!(partials
        .iter()
        .any(|(committed, tentative)| committed.is_empty() && tentative == "Hello"));
    assert!(partials
        .iter()
        .any(|(committed, tentative)| committed == "Hello." && tentative.is_empty()));
    for window in partials.windows(2) {
        assert!(
            window[1].0.starts_with(&window[0].0),
            "committed rewound: {:?} -> {:?}",
            window[0].0,
            window[1].0
        );
    }
}

#[tokio::test]
async fn sub_fifty_millisecond_tail_is_padded_to_the_minimum_frame() {
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move {
        let mut socket = mock_ws(listener).await;
        send_begin(&mut socket).await;
        let frame = socket.next().await.unwrap().unwrap();
        assert!(frame.is_binary());
        assert_eq!(frame.into_data().len(), 1_600);
        let end = socket.next().await.unwrap().unwrap();
        assert_eq!(end.to_text().unwrap(), r#"{"type":"Terminate"}"#);
        reply(
            &mut socket,
            json!({"type":"Termination","audio_duration_seconds":0,"session_duration_seconds":0}),
        )
        .await;
    });

    let (_partials, on_partial) = partial_capture();
    let stream = open(stream_config(endpoint, 16_000, 1), on_partial);
    stream.send_chunk(&[1; 100]).unwrap();
    assert_eq!(stream.finalize().await.unwrap(), "");
    server.await.unwrap();
}

#[tokio::test]
async fn premature_close_invalidates_the_stream_for_rest_fallback() {
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move {
        let mut socket = mock_ws(listener).await;
        send_begin(&mut socket).await;
        socket
            .send(Message::Close(Some(CloseFrame {
                code: CloseCode::Normal,
                reason: "".into(),
            })))
            .await
            .unwrap();
        let _ = socket.next().await;
    });

    let (_partials, on_partial) = partial_capture();
    let stream = open(stream_config(endpoint, 16_000, 1), on_partial);
    assert!(matches!(
        stream.finalize().await.unwrap_err(),
        SttError::Network | SttError::BadResponse
    ));
    server.await.unwrap();
}

#[tokio::test]
async fn server_error_invalidates_the_stream_without_echoing_private_detail() {
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move {
        let mut socket = mock_ws(listener).await;
        send_begin(&mut socket).await;
        reply(
            &mut socket,
            json!({"type":"Error","error_code":3009,"error":format!("private detail {KEY}")}),
        )
        .await;
        let _ = socket.next().await;
    });

    let (_partials, on_partial) = partial_capture();
    let stream = open(stream_config(endpoint, 16_000, 1), on_partial);
    stream.send_chunk(&[1; 160]).unwrap();
    let error = stream.finalize().await.unwrap_err();
    assert!(matches!(error, SttError::RateLimited));
    let rendered = format!("{error:?}");
    assert!(!rendered.contains(KEY));
    assert!(!rendered.contains("private detail"));
    server.await.unwrap();
}

#[tokio::test]
async fn keyterms_update_configuration_precedes_audio_and_language_uses_one_code() {
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut socket = accept_hdr_async(tcp, |request: &Request, response: Response| {
            assert_eq!(request.headers()[AUTHORIZATION].to_str().unwrap(), KEY);
            let url = reqwest::Url::parse(&format!(
                "ws://localhost{}",
                request.uri().path_and_query().unwrap()
            ))
            .unwrap();
            let pairs: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
            assert_eq!(
                pairs.get("speech_model").map(String::as_str),
                Some(ASSEMBLYAI_37_RT_AGENT_MODEL)
            );
            assert_eq!(
                pairs.get("language_codes").map(String::as_str),
                Some(r#"["es"]"#)
            );
            assert!(!pairs.contains_key("format_turns"));
            assert!(!request.uri().to_string().contains(KEY));
            assert!(!request.uri().to_string().contains("Voicetypr"));
            Ok(response)
        })
        .await
        .unwrap();
        send_begin(&mut socket).await;

        let update = socket.next().await.unwrap().unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(update.to_text().unwrap()).unwrap(),
            json!({"type":"UpdateConfiguration","keyterms_prompt":["Voicetypr","AssemblyAI"]})
        );
        let audio = socket.next().await.unwrap().unwrap();
        assert!(audio.is_binary());
        assert_eq!(audio.into_data().len(), 1_600);
        let end = socket.next().await.unwrap().unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(end.to_text().unwrap()).unwrap(),
            json!({"type":"Terminate"})
        );
        reply(
            &mut socket,
            json!({"type":"Termination","audio_duration_seconds":0,"session_duration_seconds":0}),
        )
        .await;
    });

    let (_partials, on_partial) = partial_capture();
    let mut config = stream_config(endpoint, 16_000, 1);
    config.language = Some("es-ES".to_string());
    config.keyterms = vec!["Voicetypr".to_string(), "AssemblyAI".to_string()];
    let stream = open(config, on_partial);
    stream.send_chunk(&[1; 160]).unwrap();
    assert_eq!(stream.finalize().await.unwrap(), "");
    server.await.unwrap();
}

#[tokio::test]
async fn begin_with_an_unexpected_applied_model_fails_closed() {
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move {
        let mut socket = mock_ws(listener).await;
        reply(
            &mut socket,
            json!({"type":"Begin","id":"session","expires_at":1,"configuration":{"model":ASSEMBLYAI_37_RT_MODEL}}),
        )
        .await;
        let _ = socket.next().await;
    });

    let (_partials, on_partial) = partial_capture();
    let stream = open(stream_config(endpoint, 16_000, 1), on_partial);
    assert!(matches!(
        stream.finalize().await.unwrap_err(),
        SttError::ModelUnavailable
    ));
    server.await.unwrap();
}

#[test]
fn close_and_error_codes_classify_1008_by_message_and_1011_as_server() {
    assert!(matches!(
        super::ws::classify_assemblyai_error(1008, Some("Too many concurrent sessions")),
        SttError::RateLimited
    ));
    assert!(matches!(
        super::ws::classify_assemblyai_error(1008, Some("invalid API key")),
        SttError::Auth
    ));
    assert!(matches!(
        super::ws::classify_assemblyai_error(1008, None),
        SttError::Auth
    ));
    assert!(matches!(
        super::ws::classify_assemblyai_error(1011, None),
        SttError::Server
    ));
}

#[tokio::test]
async fn close_1008_reason_is_inspected_in_memory_without_echoing_it() {
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move {
        let mut socket = mock_ws(listener).await;
        send_begin(&mut socket).await;
        socket
            .send(Message::Close(Some(CloseFrame {
                code: CloseCode::Policy,
                reason: format!("private detail: too many concurrent sessions {KEY}").into(),
            })))
            .await
            .unwrap();
        let _ = socket.next().await;
    });

    let (_partials, on_partial) = partial_capture();
    let stream = open(stream_config(endpoint, 16_000, 1), on_partial);
    stream.send_chunk(&[1; 160]).unwrap();
    let error = stream.finalize().await.unwrap_err();
    assert!(matches!(error, SttError::RateLimited));
    let rendered = format!("{error:?}");
    assert!(!rendered.contains(KEY));
    assert!(!rendered.contains("private detail"));
    server.await.unwrap();
}

#[test]
fn transcript_id_validation_rejects_traversal_and_query_injection() {
    assert!(super::rest::is_valid_transcript_id("tr_1234-abcd"));
    for bad in [
        "",
        "../other",
        "abc/def",
        "abc?foo=1",
        "abc#frag",
        "abc def",
        &"a".repeat(129),
    ] {
        assert!(!super::rest::is_valid_transcript_id(bad), "{bad:?}");
    }
}

#[test]
fn ws_helpers_handle_null_error_bracketed_ipv6_and_out_of_order_turns() {
    assert!(!super::ws::is_error_message(
        &json!({"type":"Turn","error":null})
    ));
    assert!(super::ws::is_error_message(
        &json!({"type":"Turn","error":"failed"})
    ));
    assert!(super::ws::is_error_message(&json!({"type":"Error"})));
    assert!(super::is_loopback_host("[::1]"));
    assert!(super::is_loopback_host("127.0.0.1"));
    assert!(!super::is_loopback_host("api.assemblyai.com"));

    let mut preview = super::ws::PreviewState::default();
    preview.turn(2, "newer", true, false);
    preview.turn(1, "stale", true, false);
    preview.turn(1, "stale interim", false, false);
    assert_eq!(preview.tentative(), "newer");
}
