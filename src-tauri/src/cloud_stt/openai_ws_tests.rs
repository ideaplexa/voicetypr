use super::*;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{
    accept_hdr_async,
    tungstenite::handshake::server::{Request, Response},
};

const KEY: &str = "sk-sentinel-never-leak";
const BODY: &str = "sentinel vendor body";

type Server = WebSocketStream<TcpStream>;
type Partials = Arc<Mutex<Vec<(String, String)>>>;

async fn listener() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("ws://{}/v1/realtime", listener.local_addr().unwrap());
    (listener, endpoint)
}

/// Accept the upgrade and return the socket plus the `session.update`.
#[allow(clippy::result_large_err)]
async fn accept(listener: TcpListener) -> (Server, Value) {
    let (tcp, _) = listener.accept().await.unwrap();
    let mut socket = accept_hdr_async(tcp, |request: &Request, response: Response| {
        assert_eq!(
            request.headers()[AUTHORIZATION],
            format!("Bearer {KEY}").as_str()
        );
        assert!(!request.headers().contains_key("OpenAI-Beta"));
        assert_eq!(
            request.uri().path_and_query().unwrap().as_str(),
            "/v1/realtime?intent=transcription"
        );
        Ok(response)
    })
    .await
    .unwrap();
    let update = read_json(&mut socket).await;
    (socket, update)
}

async fn read_json(socket: &mut Server) -> Value {
    let message = socket.next().await.unwrap().unwrap();
    serde_json::from_str(message.to_text().unwrap()).unwrap()
}

/// Collect appended PCM up to and including the commit.
async fn read_until_commit(socket: &mut Server) -> Vec<Vec<u8>> {
    let mut appends = Vec::new();
    loop {
        let frame = read_json(socket).await;
        match frame["type"].as_str().unwrap() {
            "input_audio_buffer.append" => {
                appends.push(STANDARD.decode(frame["audio"].as_str().unwrap()).unwrap())
            }
            "input_audio_buffer.commit" => return appends,
            other => panic!("unexpected client event: {other}"),
        }
    }
}

async fn reply(socket: &mut Server, frame: Value) {
    socket.send(Message::text(frame.to_string())).await.unwrap();
}

async fn committed(socket: &mut Server, item: &str) {
    reply(
        socket,
        json!({"type":"input_audio_buffer.committed","item_id":item}),
    )
    .await;
}

async fn delta(socket: &mut Server, item: &str, text: &str) {
    reply(
        socket,
        json!({"type":"conversation.item.input_audio_transcription.delta",
            "item_id":item,"delta":text}),
    )
    .await;
}

async fn completed(socket: &mut Server, item: &str, text: &str) {
    reply(
        socket,
        json!({"type":"conversation.item.input_audio_transcription.completed",
            "item_id":item,"transcript":text}),
    )
    .await;
}

/// Hold the server side open until the client disconnects.
async fn drain(socket: &mut Server) {
    while let Some(Ok(_)) = socket.next().await {}
}

fn config(endpoint: &str, sample_rate: u32, channels: u16) -> OpenAiStreamConfig {
    let mut config = OpenAiStreamConfig::new(KEY.to_string(), sample_rate, channels);
    config.endpoint = Some(endpoint.to_string());
    config
}

fn start(config: OpenAiStreamConfig) -> (StreamHandle, Partials) {
    let partials = Partials::default();
    let seen = partials.clone();
    let stream = open(config, move |committed, tentative| {
        seen.lock().unwrap().push((committed, tentative))
    });
    (stream, partials)
}

#[tokio::test]
async fn session_update_omits_auto_language_and_sanitizes_keywords() {
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move { accept(listener).await.1 });
    let mut config = config(&endpoint, 24_000, 1);
    config.languages = vec!["auto".to_string()];
    config.keywords = [" <Voice>\r\ntypr ", "<>\r\n", "  "]
        .map(String::from)
        .to_vec();
    let (_stream, _) = start(config);
    assert_eq!(
        server.await.unwrap(),
        json!({"type":"session.update","session":{"type":"transcription","audio":{"input":{
            "format":{"type":"audio/pcm","rate":24000},
            "transcription":{"model":"gpt-live-transcribe","keywords":["Voicetypr"],"delay":"low"},
            "turn_detection":null
        }}}})
    );
}

#[test]
fn language_field_follows_the_model() {
    let mut config = OpenAiStreamConfig::new(KEY.to_string(), 24_000, 1);
    config.languages = vec!["EN".to_string(), "bn".to_string()];
    config.delay = Some("  ".to_string());
    let transcription = |config: &OpenAiStreamConfig| {
        let body: Value = serde_json::from_str(session_update(config).to_text().unwrap()).unwrap();
        body["session"]["audio"]["input"]["transcription"].clone()
    };
    assert_eq!(
        transcription(&config),
        json!({"model":"gpt-live-transcribe","languages":["en","bn"]})
    );
    config.model = "gpt-realtime-whisper".to_string();
    assert_eq!(
        transcription(&config),
        json!({"model":"gpt-realtime-whisper","language":"en"})
    );
}

#[test]
fn production_url_is_fixed_and_overrides_must_be_loopback() {
    assert_eq!(
        endpoint_url(None).unwrap().as_str(),
        "wss://api.openai.com/v1/realtime?intent=transcription"
    );
    for endpoint in [
        "ws://example.com/v1/realtime",
        "wss://127.0.0.1/v1/realtime",
    ] {
        assert!(endpoint_url(Some(endpoint)).is_err());
    }
}

#[tokio::test]
async fn streams_24khz_mono_appends_commits_and_returns_the_completed_text() {
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move {
        let (mut socket, _) = accept(listener).await;
        let appends = read_until_commit(&mut socket).await;
        // Deltas may precede the acknowledgement.
        delta(&mut socket, "a", "Hel").await;
        delta(&mut socket, "a", "lo").await;
        committed(&mut socket, "a").await;
        completed(&mut socket, "a", " Hello. ").await;
        drain(&mut socket).await;
        appends
    });
    let (stream, partials) = start(config(&endpoint, 48_000, 2));
    // Leading digital zeros never upload.
    stream.send_chunk(&[0; 960]).unwrap();
    // 250 ms of 48 kHz stereo in 10 ms callbacks.
    let chunk: Vec<i16> = [4_000, 2_000].repeat(480);
    for _ in 0..25 {
        stream.send_chunk(&chunk).unwrap();
    }
    assert_eq!(stream.finalize().await.unwrap(), "Hello.");

    let appends = server.await.unwrap();
    assert_eq!(
        appends.iter().map(Vec::len).collect::<Vec<_>>(),
        [4_800, 4_800, 2_400]
    );
    let middle = i16::from_le_bytes([appends[1][100], appends[1][101]]);
    assert!((middle - 3_000).abs() < 30, "downmix lost: {middle}");
    let partials = partials.lock().unwrap();
    let expected =
        [("", "Hel"), ("", "Hello"), ("Hello.", "")].map(|(c, t)| (c.to_string(), t.to_string()));
    assert_eq!(partials.as_slice(), expected);
}

#[tokio::test]
async fn multiple_items_join_in_commit_order_and_committed_text_only_grows() {
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move {
        let (mut socket, _) = accept(listener).await;
        read_until_commit(&mut socket).await;
        committed(&mut socket, "a").await;
        delta(&mut socket, "b", "two").await;
        completed(&mut socket, "a", "one").await;
        // "b" is known but unacknowledged: nothing may resolve yet.
        committed(&mut socket, "b").await;
        committed(&mut socket, "c").await;
        completed(&mut socket, "c", "three").await;
        completed(&mut socket, "b", "two").await;
        drain(&mut socket).await;
    });
    let (stream, partials) = start(config(&endpoint, 24_000, 1));
    stream.send_chunk(&[1; 240]).unwrap();
    assert_eq!(stream.finalize().await.unwrap(), "one two three");
    server.await.unwrap();

    let partials = partials.lock().unwrap();
    assert!(partials.windows(2).all(|w| w[1].0.starts_with(&w[0].0)));
    assert!(partials.contains(&("one".to_string(), " two".to_string())));
    assert_eq!(partials.last().unwrap().0, "one two three");
}

#[tokio::test]
async fn an_item_committed_before_our_commit_cannot_resolve_the_take() {
    let (listener, endpoint) = listener().await;
    let (early_tx, early_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut socket, _) = accept(listener).await;
        read_json(&mut socket).await;
        committed(&mut socket, "early").await;
        completed(&mut socket, "early", "head").await;
        early_tx.send(()).unwrap();
        read_until_commit(&mut socket).await;
        committed(&mut socket, "ours").await;
        completed(&mut socket, "ours", "tail").await;
        drain(&mut socket).await;
    });
    let (stream, partials) = start(config(&endpoint, 24_000, 1));
    stream.send_chunk(&[1; APPEND_SAMPLES]).unwrap();
    early_rx.await.unwrap();
    while !partials.lock().unwrap().iter().any(|p| p.0 == "head") {
        tokio::task::yield_now().await;
    }
    assert_eq!(stream.finalize().await.unwrap(), "head tail");
    server.await.unwrap();
}

#[tokio::test]
async fn a_repeated_early_commit_cannot_stand_in_for_our_acknowledgement() {
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move {
        let (mut socket, _) = accept(listener).await;
        read_json(&mut socket).await;
        committed(&mut socket, "early").await;
        completed(&mut socket, "early", "head").await;
        read_until_commit(&mut socket).await;
        committed(&mut socket, "early").await;
        drain(&mut socket).await;
    });
    let (stream, partials) = start(config(&endpoint, 24_000, 1));
    stream.send_chunk(&[1; APPEND_SAMPLES]).unwrap();
    while !partials.lock().unwrap().iter().any(|p| p.0 == "head") {
        tokio::task::yield_now().await;
    }
    assert!(matches!(
        stream.finalize().await,
        Err(SttError::BadResponse)
    ));
    server.await.unwrap();
}

#[tokio::test]
async fn an_uncommitted_item_blocks_resolution() {
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move {
        let (mut socket, _) = accept(listener).await;
        read_until_commit(&mut socket).await;
        delta(&mut socket, "stray", "more").await;
        committed(&mut socket, "a").await;
        completed(&mut socket, "a", "some").await;
        socket.send(Message::Close(None)).await.unwrap();
        drain(&mut socket).await;
    });
    let (stream, _) = start(config(&endpoint, 24_000, 1));
    stream.send_chunk(&[1; 240]).unwrap();
    assert!(matches!(stream.finalize().await, Err(SttError::Network)));
    server.await.unwrap();
}

fn accept_event(items: &mut Items, event: Value) -> Result<(), SttError> {
    items.accept(serde_json::from_value(event).unwrap(), true)
}

#[test]
fn a_repeated_completion_is_rejected() {
    let mut items = Items::default();
    let event = json!({"type":"conversation.item.input_audio_transcription.completed",
        "item_id":"a","transcript":"one"});
    accept_event(&mut items, event.clone()).unwrap();
    assert!(matches!(
        accept_event(&mut items, event),
        Err(SttError::BadResponse)
    ));
}

#[test]
fn events_without_an_item_id_are_rejected() {
    for kind in [
        "conversation.item.input_audio_transcription.delta",
        "input_audio_buffer.committed",
        "conversation.item.input_audio_transcription.completed",
    ] {
        for id in [Value::Null, json!("")] {
            let event = json!({"type":kind,"item_id":id,"delta":"x","transcript":"x"});
            assert!(
                matches!(
                    accept_event(&mut Items::default(), event),
                    Err(SttError::BadResponse)
                ),
                "{kind} {id}"
            );
        }
    }
}

enum After {
    Frame(Value),
    Close,
    EmptyCompletion,
    Silence,
}

/// Run one take whose server misbehaves after the commit.
async fn fail_after_commit(after: After) -> SttError {
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move {
        let (mut socket, _) = accept(listener).await;
        read_until_commit(&mut socket).await;
        committed(&mut socket, "a").await;
        delta(&mut socket, "a", "partial words").await;
        match after {
            After::Frame(frame) => reply(&mut socket, frame).await,
            After::Close => socket.send(Message::Close(None)).await.unwrap(),
            After::EmptyCompletion => completed(&mut socket, "a", "  ").await,
            After::Silence => {}
        }
        drain(&mut socket).await;
    });
    let (stream, _) = start(config(&endpoint, 24_000, 1));
    stream.send_chunk(&[1; 240]).unwrap();
    let error = stream.finalize().await.unwrap_err();
    server.await.unwrap();
    error
}

#[tokio::test]
async fn server_failures_are_classified_without_leaking_key_or_body() {
    let error = |code: &str| {
        json!({"type":"server_error_kind","code":code,
            "message":format!("{BODY} {KEY}"),"param":KEY})
    };
    let cases = [
        (
            json!({"type":"error","error":error("invalid_api_key")}),
            "Auth",
        ),
        (
            json!({"type":"conversation.item.input_audio_transcription.failed",
                "item_id":"a","error":error("rate_limit_exceeded")}),
            "RateLimited",
        ),
        (
            json!({"type":"error","error":error(&format!("{BODY} {KEY}"))}),
            "BadResponse",
        ),
    ];
    for (frame, expected) in cases {
        let error = fail_after_commit(After::Frame(frame)).await;
        let rendered = format!("{error:?} {}", error.message("OpenAI"));
        assert!(rendered.starts_with(expected), "{rendered}");
        assert!(!rendered.contains(KEY) && !rendered.contains(BODY));
    }
}

#[tokio::test]
async fn close_without_completion_and_empty_completion_fail() {
    assert!(matches!(
        fail_after_commit(After::Close).await,
        SttError::Network
    ));
    assert!(matches!(
        fail_after_commit(After::EmptyCompletion).await,
        SttError::BadResponse
    ));
}

#[tokio::test]
async fn missing_completion_times_out() {
    let started = std::time::Instant::now();
    assert!(matches!(
        fail_after_commit(After::Silence).await,
        SttError::Timeout
    ));
    assert!(started.elapsed() >= Duration::from_secs(3));
}

#[tokio::test]
async fn cancel_drop_and_overflow_disconnect_without_committing() {
    for case in ["cancel", "drop", "overflow"] {
        let (listener, endpoint) = listener().await;
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut socket, _) = accept(listener).await;
            ready_tx.send(()).unwrap();
            timeout(Duration::from_secs(2), async {
                while let Some(Ok(message)) = socket.next().await {
                    assert!(!message.to_text().unwrap_or("").contains("commit"));
                }
            })
            .await
            .expect("socket did not disconnect");
        });
        let (stream, _) = start(config(&endpoint, 24_000, 1));
        ready_rx.await.unwrap();
        match case {
            "cancel" => stream.cancel(),
            "drop" => drop(stream),
            _ => {
                // One sample over the ten-second budget.
                assert!(stream.send_chunk(&vec![1; 240_001]).is_err());
                assert!(matches!(stream.finalize().await, Err(SttError::Network)));
            }
        }
        server.await.unwrap();
    }
}

#[tokio::test]
async fn a_digital_zero_take_sends_no_audio_and_no_commit() {
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move {
        let (mut socket, _) = accept(listener).await;
        assert!(matches!(
            socket.next().await,
            Some(Ok(Message::Close(_))) | None
        ));
    });
    let (stream, _) = start(config(&endpoint, 24_000, 1));
    stream.send_chunk(&[0; 4_800]).unwrap();
    assert!(matches!(stream.finalize().await, Err(SttError::Network)));
    server.await.unwrap();
}
