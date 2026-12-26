use super::*;
use serde_json::Value;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio_tungstenite::{
    accept_hdr_async,
    tungstenite::handshake::server::{ErrorResponse, Request, Response},
};

const KEY: &str = "gm-sentinel-never-leak";
const BODY: &str = "sentinel vendor body";

type Server = WebSocketStream<TcpStream>;
type Partials = Arc<Mutex<Vec<(String, String)>>>;

async fn listener() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("ws://{}/live", listener.local_addr().unwrap());
    (listener, endpoint)
}

/// Accept the upgrade and return the socket plus the setup frame.
#[allow(clippy::result_large_err)]
async fn accept(listener: TcpListener) -> (Server, Value) {
    let (tcp, _) = listener.accept().await.unwrap();
    let mut socket = accept_hdr_async(tcp, |request: &Request, response: Response| {
        assert_eq!(request.headers()["x-goog-api-key"], KEY);
        assert_eq!(request.uri().path_and_query().unwrap().as_str(), "/live");
        Ok(response)
    })
    .await
    .unwrap();
    let setup = read_json(&mut socket).await;
    (socket, setup)
}

async fn accept_ready(listener: TcpListener) -> Server {
    let (mut socket, _) = accept(listener).await;
    reply(&mut socket, json!({"setupComplete":{}})).await;
    socket
}

async fn read_json(socket: &mut Server) -> Value {
    let message = socket.next().await.unwrap().unwrap();
    serde_json::from_str(message.to_text().unwrap()).unwrap()
}

/// Return the PCM sent between `activityStart` and `activityEnd`, rejecting any
/// other client frame (`audioStreamEnd` included).
async fn read_activity(socket: &mut Server) -> Vec<Vec<u8>> {
    assert_eq!(
        read_json(socket).await,
        json!({"realtimeInput":{"activityStart":{}}})
    );
    let mut chunks = Vec::new();
    loop {
        let frame = read_json(socket).await;
        if frame == json!({"realtimeInput":{"activityEnd":{}}}) {
            return chunks;
        }
        let input = frame["realtimeInput"].as_object().unwrap();
        assert_eq!(input.keys().collect::<Vec<_>>(), ["audio"], "{frame}");
        assert_eq!(input["audio"]["mimeType"], "audio/pcm;rate=16000");
        chunks.push(
            STANDARD
                .decode(input["audio"]["data"].as_str().unwrap())
                .unwrap(),
        );
    }
}

async fn reply(socket: &mut Server, frame: Value) {
    socket.send(Message::text(frame.to_string())).await.unwrap();
}

fn interim(text: &str) -> Value {
    json!({"serverContent":{"interimInputTranscription":{"text":text}}})
}

fn final_text(text: &str) -> Value {
    json!({"serverContent":{"inputTranscription":{"text":text}}})
}

fn turn_complete() -> Value {
    json!({"serverContent":{"turnComplete":true}})
}

/// Hold the server side open until the client disconnects.
async fn drain(socket: &mut Server) {
    while let Some(Ok(_)) = socket.next().await {}
}

fn config(endpoint: &str, sample_rate: u32, channels: u16) -> GeminiStreamConfig {
    let mut config = GeminiStreamConfig::new(KEY.to_string(), sample_rate, channels);
    config.endpoint = Some(endpoint.to_string());
    config.post_complete_grace = Duration::from_millis(300);
    config
}

fn start(config: GeminiStreamConfig) -> (StreamHandle, Partials) {
    let partials = Partials::default();
    let seen = partials.clone();
    let stream = open(config, move |committed, tentative| {
        seen.lock().unwrap().push((committed, tentative))
    });
    (stream, partials)
}

fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    expected
        .iter()
        .map(|(c, t)| (c.to_string(), t.to_string()))
        .collect()
}

#[tokio::test]
async fn setup_is_verbatim_manual_vad_and_nothing_precedes_setup_complete() {
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move {
        let (mut socket, setup) = accept(listener).await;
        // Audio and the finalize are already queued on the client.
        assert!(timeout(Duration::from_millis(200), socket.next())
            .await
            .is_err());
        reply(&mut socket, json!({"setupComplete":{}})).await;
        read_activity(&mut socket).await;
        reply(&mut socket, final_text("ok")).await;
        reply(&mut socket, turn_complete()).await;
        drain(&mut socket).await;
        setup
    });
    let mut config = config(&endpoint, 16_000, 1);
    config.languages = ["auto", " bn-BD ", "en", "EN", "no_such", ""]
        .map(String::from)
        .to_vec();
    config.vocabulary = [" Voice\u{202e}typr ", "voicetypr", "  "]
        .map(String::from)
        .to_vec();
    let (stream, _) = start(config);
    stream.send_chunk(&[1; CHUNK_SAMPLES]).unwrap();
    assert_eq!(stream.finalize().await.unwrap(), "ok");
    assert_eq!(
        server.await.unwrap(),
        json!({"setup":{
            "model":"models/gemini-transcribe-live-1",
            "generationConfig":{"responseModalities":["TEXT"]},
            "realtimeInputConfig":{"automaticActivityDetection":{"disabled":true}},
            "inputAudioTranscription":{
                "mode":"VERBATIM",
                "languageCodes":["bn-BD","en"],
                "customVocabulary":["Voicetypr"]
            }
        }})
    );
}

#[test]
fn setup_omits_empty_hints_and_does_not_double_prefix_the_model() {
    let mut config = GeminiStreamConfig::new(KEY.to_string(), 16_000, 1);
    config.model = "models/other".to_string();
    config.languages = vec!["AUTO".to_string()];
    let body: Value = serde_json::from_str(setup(&config).unwrap().to_text().unwrap()).unwrap();
    assert_eq!(body["setup"]["model"], "models/other");
    assert_eq!(
        body["setup"]["inputAudioTranscription"],
        json!({"mode":"VERBATIM"})
    );
}

#[tokio::test]
async fn invalid_models_fail_before_connecting() {
    let (listener, endpoint) = listener().await;
    for model in ["", "models/", "models/models/x", "a/b", "a?b"] {
        let mut config = config(&endpoint, 16_000, 1);
        config.model = model.to_string();
        let (stream, _) = start(config);
        let error = stream.finalize().await.unwrap_err();
        assert!(
            matches!(error, SttError::BadResponse),
            "{model:?} {error:?}"
        );
    }
    assert!(timeout(Duration::from_millis(100), listener.accept())
        .await
        .is_err());
}

#[test]
fn segments_join_with_exactly_one_space() {
    for (before, next, expected) in [
        ("", " one", "one"),
        ("one", "two", " two"),
        ("one ", " two", "two"),
        ("one", " two", " two"),
        ("one", ".", "."),
    ] {
        assert_eq!(joined(before, next), expected, "{before:?} {next:?}");
    }
}

#[tokio::test]
async fn an_emptied_interim_does_not_fail_a_completed_take() {
    let cleared = json!({"serverContent":{
        "interimInputTranscription":{"text":""},"turnComplete":true}});
    let omitted = json!({"serverContent":{
        "interimInputTranscription":{},"turnComplete":true}});
    for frames in [
        vec![interim("uh"), final_text("hello"), cleared.clone()],
        vec![final_text("hello"), interim("uh"), cleared],
        vec![final_text("hello"), interim("uh"), interim("  "), omitted],
    ] {
        let (listener, endpoint) = listener().await;
        let server = tokio::spawn(async move {
            let mut socket = accept_ready(listener).await;
            read_activity(&mut socket).await;
            for frame in frames {
                reply(&mut socket, frame).await;
            }
            drain(&mut socket).await;
        });
        let (stream, partials) = start(config(&endpoint, 16_000, 1));
        stream.send_chunk(&[1; 160]).unwrap();
        assert_eq!(stream.finalize().await.unwrap(), "hello");
        server.await.unwrap();
        assert_eq!(
            partials.lock().unwrap().last().unwrap(),
            &("hello".to_string(), String::new())
        );
    }
}

/// A tiny pipe the server stops reading, so `activityEnd` stays half written
/// while a completion arrives.
#[tokio::test]
async fn completion_during_the_activity_end_write_does_not_count() {
    use tokio_tungstenite::tungstenite::protocol::Role;

    let (client, server) = tokio::io::duplex(16);
    let client = WebSocketStream::from_raw_socket(client, Role::Client, None).await;
    let mut server = WebSocketStream::from_raw_socket(server, Role::Server, None).await;
    let mut config = GeminiStreamConfig::new(KEY.to_string(), 16_000, 1);
    config.finalize_timeout = Duration::from_millis(400);
    config.post_complete_grace = Duration::from_millis(20);
    let partials = Partials::default();
    let seen = partials.clone();
    let stream = ws_session::spawn(16_000, 1, |audio| async move {
        let converter = MonoPcmInput::new(16_000, 1, 16_000).unwrap();
        run_connected(client, audio, converter, &config, move |c, t| {
            seen.lock().unwrap().push((c, t))
        })
        .await
    });
    stream.send_chunk(&[1; CHUNK_SAMPLES]).unwrap();
    let serve = async {
        for _ in ["activityStart", "audio"] {
            server.next().await.unwrap().unwrap();
        }
        // Let the client block writing `activityEnd`.
        tokio::time::sleep(Duration::from_millis(100)).await;
        for frame in [turn_complete(), final_text("early")] {
            server.send(Message::text(frame.to_string())).await.unwrap();
        }
        while partials.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        let end = server.next().await.unwrap().unwrap();
        assert!(end.to_text().unwrap().contains("activityEnd"));
        while let Some(Ok(_)) = server.next().await {}
    };
    let (result, ()) = tokio::join!(stream.finalize(), async {
        timeout(Duration::from_secs(2), serve).await.unwrap()
    });
    assert!(matches!(result, Err(SttError::Timeout)), "{result:?}");
}

#[tokio::test]
async fn streams_16khz_mono_and_accumulates_text_from_text_and_binary_frames() {
    for binary in [false, true] {
        let (listener, endpoint) = listener().await;
        let server = tokio::spawn(async move {
            let (mut socket, _) = accept(listener).await;
            let frame = |value: Value| {
                if binary {
                    Message::binary(value.to_string().into_bytes())
                } else {
                    Message::text(value.to_string())
                }
            };
            socket
                .send(frame(json!({"setupComplete":{}})))
                .await
                .unwrap();
            let chunks = read_activity(&mut socket).await;
            for value in [
                interim("Hel"),
                final_text(" Hello"),
                json!({"serverContent":{"modelTurn":{"parts":[{"text":"I am a model"}]}}}),
                interim("world"),
                final_text("world"),
                final_text("."),
                json!({"serverContent":{"generationComplete":true}}),
            ] {
                socket.send(Message::Ping(Vec::new().into())).await.unwrap();
                socket.send(frame(value)).await.unwrap();
            }
            drain(&mut socket).await;
            chunks
        });
        let (stream, partials) = start(config(&endpoint, 48_000, 2));
        // Leading digital zeros never upload.
        stream.send_chunk(&[0; 960]).unwrap();
        // 250 ms of 48 kHz stereo in 10 ms callbacks.
        let chunk: Vec<i16> = [4_000, 2_000].repeat(480);
        for _ in 0..25 {
            stream.send_chunk(&chunk).unwrap();
        }
        assert_eq!(stream.finalize().await.unwrap(), "Hello world.");

        let chunks = server.await.unwrap();
        assert_eq!(
            chunks.iter().map(Vec::len).collect::<Vec<_>>(),
            [3_200, 3_200, 1_600]
        );
        let middle = i16::from_le_bytes([chunks[1][100], chunks[1][101]]);
        assert!((middle - 3_000).abs() < 30, "downmix lost: {middle}");
        assert_eq!(
            partials.lock().unwrap().as_slice(),
            pairs(&[
                ("", "Hel"),
                ("Hello", ""),
                ("Hello", " world"),
                ("Hello world", ""),
                ("Hello world.", ""),
            ])
        );
    }
}

#[tokio::test]
async fn text_arriving_after_completion_but_inside_grace_is_kept() {
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move {
        let mut socket = accept_ready(listener).await;
        read_activity(&mut socket).await;
        reply(&mut socket, turn_complete()).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        reply(&mut socket, final_text("late")).await;
        reply(&mut socket, final_text("words")).await;
        // A hang-up after completion keeps the take.
        socket.send(Message::Close(None)).await.unwrap();
        drain(&mut socket).await;
    });
    let (stream, _) = start(config(&endpoint, 16_000, 1));
    stream.send_chunk(&[1; 160]).unwrap();
    assert_eq!(stream.finalize().await.unwrap(), "late words");
    server.await.unwrap();
}

#[tokio::test]
async fn completion_before_activity_end_does_not_resolve_the_take() {
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move {
        let mut socket = accept_ready(listener).await;
        read_json(&mut socket).await; // activityStart
        reply(&mut socket, final_text("early")).await;
        reply(&mut socket, turn_complete()).await;
        // A second finalized frame after `turnComplete` proves the client has
        // already read the premature completion before the test calls finalize,
        // while keeping `tentative` empty so a buggy latch would resolve `Ok`.
        reply(&mut socket, final_text("more")).await;
        while read_json(&mut socket).await["realtimeInput"]
            .get("activityEnd")
            .is_none()
        {}
        drain(&mut socket).await;
    });
    let mut config = config(&endpoint, 16_000, 1);
    config.finalize_timeout = Duration::from_millis(300);
    let (stream, partials) = start(config);
    stream.send_chunk(&[1; 160]).unwrap();
    while !partials
        .lock()
        .unwrap()
        .iter()
        .any(|(committed, _)| committed == "early more")
    {
        tokio::task::yield_now().await;
    }
    assert!(matches!(stream.finalize().await, Err(SttError::Timeout)));
    server.await.unwrap();
}

enum After {
    Frames(Vec<Value>),
    Close,
    Silence,
}

/// Run one take whose server misbehaves after `activityEnd`.
async fn fail_after_end(after: After) -> SttError {
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move {
        let mut socket = accept_ready(listener).await;
        read_activity(&mut socket).await;
        match after {
            // The client may hang up before the last frame is written.
            After::Frames(frames) => {
                for frame in frames {
                    let _ = socket.send(Message::text(frame.to_string())).await;
                }
            }
            After::Close => {
                reply(&mut socket, final_text("partial")).await;
                socket.send(Message::Close(None)).await.unwrap();
            }
            After::Silence => reply(&mut socket, final_text("partial")).await,
        }
        drain(&mut socket).await;
    });
    let mut config = config(&endpoint, 16_000, 1);
    config.finalize_timeout = Duration::from_millis(400);
    let (stream, _) = start(config);
    stream.send_chunk(&[1; 160]).unwrap();
    let error = stream.finalize().await.unwrap_err();
    server.await.unwrap();
    error
}

#[tokio::test]
async fn stall_and_premature_close_fail() {
    let started = std::time::Instant::now();
    assert!(matches!(
        fail_after_end(After::Silence).await,
        SttError::Timeout
    ));
    // This module's deadline fired, not the 3 s handle cap.
    assert!(started.elapsed() < Duration::from_millis(2_500));
    assert!(matches!(
        fail_after_end(After::Close).await,
        SttError::Network
    ));
}

#[tokio::test]
async fn empty_truncated_oversize_and_malformed_results_fail() {
    let half = "a".repeat(600 * 1024);
    for frames in [
        vec![turn_complete()],
        vec![final_text("one"), interim("two"), turn_complete()],
        vec![final_text(&half), final_text(&half), turn_complete()],
        vec![json!([BODY])],
    ] {
        assert!(matches!(
            fail_after_end(After::Frames(frames)).await,
            SttError::BadResponse
        ));
    }
}

#[tokio::test]
async fn server_errors_are_classified_without_leaking_key_or_body() {
    for (code, expected) in [(403, "Auth"), (429, "RateLimited"), (400, "BadResponse")] {
        let frame = json!({"error":{"code":code,"message":format!("{BODY} {KEY}")}});
        let error = fail_after_end(After::Frames(vec![frame])).await;
        let rendered = format!("{error:?} {}", error.message("Gemini"));
        assert!(rendered.starts_with(expected), "{rendered}");
        assert!(!rendered.contains(KEY) && !rendered.contains(BODY));
    }
}

#[tokio::test]
#[allow(clippy::result_large_err)]
async fn rejected_upgrades_are_auth_errors() {
    for status in [401u16, 403] {
        let (listener, endpoint) = listener().await;
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let _ = accept_hdr_async(tcp, |_: &Request, _: Response| {
                let mut refusal = ErrorResponse::new(Some(format!("{BODY} {KEY}")));
                *refusal.status_mut() = status.try_into().unwrap();
                Err(refusal)
            })
            .await;
        });
        let (stream, _) = start(config(&endpoint, 16_000, 1));
        server.await.unwrap();
        let error = stream.finalize().await.unwrap_err();
        assert!(matches!(error, SttError::Auth), "{error:?}");
    }
}

#[tokio::test]
async fn bad_keys_and_capture_shapes_fail_before_connecting() {
    let (listener, endpoint) = listener().await;
    for (key, rate) in [("", 16_000), ("  ", 16_000), ("a\nb", 16_000), (KEY, 0)] {
        let mut config = config(&endpoint, rate, 1);
        config.api_key = key.to_string();
        let (stream, _) = start(config);
        let error = stream.finalize().await.unwrap_err();
        match rate {
            0 => assert!(matches!(error, SttError::BadResponse), "{error:?}"),
            _ => assert!(matches!(error, SttError::Auth), "{key:?} {error:?}"),
        }
    }
    assert!(timeout(Duration::from_millis(100), listener.accept())
        .await
        .is_err());
}

#[test]
fn production_url_carries_no_key_and_overrides_must_be_loopback() {
    let url = endpoint_url(None).unwrap();
    assert_eq!(url.as_str(), ENDPOINT);
    assert_eq!(url.query(), None);
    for endpoint in [
        "ws://example.com/live",
        "wss://127.0.0.1/live",
        "http://127.0.0.1/live",
        "ws://127.0.0.1/live?key=x",
        "ws://user@127.0.0.1/live",
        "ws://:pass@127.0.0.1/live",
        "ws://127.0.0.1/live#part",
    ] {
        assert!(endpoint_url(Some(endpoint)).is_err());
    }
}

#[test]
fn config_holding_the_key_is_not_debug() {
    // Ambiguous, so it stops compiling, if the config ever implements `Debug`.
    trait AmbiguousIfDebug<A> {
        fn check() {}
    }
    impl<T> AmbiguousIfDebug<()> for T {}
    impl<T: std::fmt::Debug> AmbiguousIfDebug<u8> for T {}
    <GeminiStreamConfig as AmbiguousIfDebug<_>>::check();
}

#[tokio::test]
async fn cancel_and_drop_disconnect_without_ending_the_activity() {
    for cancel in [true, false] {
        let (listener, endpoint) = listener().await;
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let mut socket = accept_ready(listener).await;
            ready_tx.send(()).unwrap();
            timeout(Duration::from_secs(2), async {
                while let Some(Ok(message)) = socket.next().await {
                    assert!(!message.to_text().unwrap_or("").contains("activityEnd"));
                }
            })
            .await
            .expect("socket did not disconnect");
        });
        let (stream, _) = start(config(&endpoint, 16_000, 1));
        stream.send_chunk(&[1; 160]).unwrap();
        ready_rx.await.unwrap();
        if cancel {
            stream.cancel();
        } else {
            drop(stream);
        }
        server.await.unwrap();
    }
}

#[tokio::test]
async fn a_digital_zero_take_sends_no_activity_and_fails_at_once() {
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move {
        let mut socket = accept_ready(listener).await;
        assert!(matches!(
            socket.next().await,
            Some(Ok(Message::Close(_))) | None
        ));
    });
    let (stream, _) = start(config(&endpoint, 16_000, 1));
    stream.send_chunk(&[0; 1_600]).unwrap();
    assert!(matches!(
        stream.finalize().await,
        Err(SttError::BadResponse)
    ));
    server.await.unwrap();
}
