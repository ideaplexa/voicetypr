use super::ws::{open, MuseStreamConfig};
use crate::cloud_stt::common::SttError;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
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

const KEY: &str = "private-muse-stream-key";

fn config(endpoint: String, sample_rate: u32, channels: u16) -> MuseStreamConfig {
    MuseStreamConfig {
        api_key: KEY.to_string(),
        endpoint: Some(endpoint),
        sample_rate,
        channels,
        language: Some("en".to_string()),
        keywords: vec!["Voicetypr".to_string()],
    }
}

type PartialEvents = Arc<Mutex<Vec<(String, String)>>>;

fn partial_capture() -> (PartialEvents, impl Fn(String, String) + Send + 'static) {
    let partials = Arc::new(Mutex::new(Vec::new()));
    let seen = partials.clone();
    (partials, move |committed, tentative| {
        seen.lock().unwrap().push((committed, tentative))
    })
}

async fn listener() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("ws://{}/v1/asr/realtime", listener.local_addr().unwrap());
    (listener, endpoint)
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

async fn read_json(socket: &mut WebSocketStream<TcpStream>) -> Value {
    let message = socket.next().await.unwrap().unwrap();
    serde_json::from_str(message.to_text().unwrap()).unwrap()
}

async fn reply(socket: &mut WebSocketStream<TcpStream>, frame: Value) {
    socket.send(Message::text(frame.to_string())).await.unwrap();
}

async fn handshake(socket: &mut WebSocketStream<TcpStream>) -> Value {
    let init = read_json(socket).await;
    reply(socket, json!({"sessionId":"stream-test"})).await;
    init
}

async fn close_normally(socket: &mut WebSocketStream<TcpStream>, expect_reply: bool) {
    socket
        .send(Message::Close(Some(CloseFrame {
            code: CloseCode::Normal,
            reason: "".into(),
        })))
        .await
        .unwrap();
    if expect_reply {
        assert!(matches!(socket.next().await, Some(Ok(Message::Close(_)))));
    }
}

fn assert_monotonic(partials: &[(String, String)]) {
    assert!(partials.iter().all(|(_, tentative)| tentative.is_empty()));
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
async fn loopback_streams_16khz_mono_and_returns_exact_final() {
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move {
        let mut socket = mock(listener).await;
        assert_eq!(
            read_json(&mut socket).await,
            json!({
                "authorization": {"accessToken": format!("Bearer {KEY}")},
                "audioEncoding": "PCM_16KHZ",
                "model": crate::cloud_stt::muse::MODEL,
                "mode": "ENDPOINTING",
                "languageBias": ["English"],
                "keywords": ["Voicetypr"]
            })
        );
        reply(&mut socket, json!({"sessionId":"stream-test"})).await;

        let frame = socket.next().await.unwrap().unwrap();
        assert!(frame.is_binary());
        assert_eq!(frame.into_data().len(), 160 * 2);
        reply(&mut socket, json!({"type":"speechStart","turnId":1})).await;
        reply(
            &mut socket,
            json!({"type":"speechComplete","turnId":1,"transcript":"Hello"}),
        )
        .await;

        let frame = socket.next().await.unwrap().unwrap();
        assert!(frame.is_binary());
        assert_eq!(frame.into_data().len(), 160 * 2);
        reply(&mut socket, json!({"type":"speechStart","turnId":2})).await;
        reply(
            &mut socket,
            json!({"type":"speechComplete","turnId":2,"transcript":"world"}),
        )
        .await;

        assert_eq!(read_json(&mut socket).await, json!({"type":"endStream"}));
        close_normally(&mut socket, true).await;
    });

    let (partials, on_partial) = partial_capture();
    let stream = open(config(endpoint, 16_000, 1), on_partial);
    stream.send_chunk(&[321; 160]).unwrap();
    stream.send_chunk(&[322; 160]).unwrap();
    assert_eq!(stream.finalize().await.unwrap(), "Hello world");
    server.await.unwrap();

    let partials = partials.lock().unwrap();
    assert_eq!(
        partials.as_slice(),
        [
            ("Hello".to_string(), String::new()),
            ("Hello world".to_string(), String::new())
        ]
    );
    assert_monotonic(&partials);
}

#[tokio::test]
async fn loopback_streams_48khz_stereo_as_16khz_mono_pcm() {
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move {
        let mut socket = mock(listener).await;
        handshake(&mut socket).await;
        let mut binary_bytes = 0;
        let mut completed = false;
        loop {
            match socket.next().await.unwrap().unwrap() {
                Message::Binary(bytes) => binary_bytes += bytes.len(),
                Message::Text(body) => {
                    assert_eq!(
                        serde_json::from_str::<Value>(&body).unwrap(),
                        json!({"type":"endStream"})
                    );
                    break;
                }
                other => panic!("unexpected frame: {other:?}"),
            }
            if binary_bytes > 0 && !completed {
                completed = true;
                reply(
                    &mut socket,
                    json!({"type":"speechComplete","turnId":1,"transcript":"converted"}),
                )
                .await;
            }
        }
        assert!(binary_bytes > 0);
        close_normally(&mut socket, true).await;
        binary_bytes
    });

    let (partials, on_partial) = partial_capture();
    let stream = open(config(endpoint, 48_000, 2), on_partial);
    // 50 ms at 48 kHz stereo: 2,400 frames (4,800 interleaved samples), sent
    // in capture-like chunks. Muse should receive about 800 mono samples.
    for _ in 0..10 {
        let mut chunk = Vec::with_capacity(480);
        for _ in 0..240 {
            chunk.push(1_200_i16);
            chunk.push(800_i16);
        }
        stream.send_chunk(&chunk).unwrap();
    }
    assert_eq!(stream.finalize().await.unwrap(), "converted");
    let binary_bytes = server.await.unwrap();
    assert!(
        (binary_bytes as i64 - 800 * 2).abs() <= 4,
        "expected about 800 mono samples, got {binary_bytes} bytes"
    );
    let partials = partials.lock().unwrap();
    assert_monotonic(&partials);
}

#[tokio::test]
async fn out_of_order_turns_emit_only_contiguous_append_only_committed_text() {
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move {
        let mut socket = mock(listener).await;
        handshake(&mut socket).await;
        assert!(socket.next().await.unwrap().unwrap().is_binary());
        for turn in [30, 10, 20] {
            reply(&mut socket, json!({"type":"speechStart","turnId":turn})).await;
        }
        reply(
            &mut socket,
            json!({"type":"speechComplete","turnId":10,"transcript":"beta"}),
        )
        .await;
        reply(
            &mut socket,
            json!({"type":"speechComplete","turnId":30,"transcript":"alpha"}),
        )
        .await;
        reply(
            &mut socket,
            json!({"type":"speechComplete","turnId":20,"transcript":"gamma"}),
        )
        .await;
        assert_eq!(read_json(&mut socket).await, json!({"type":"endStream"}));
        close_normally(&mut socket, true).await;
    });

    let (partials, on_partial) = partial_capture();
    let stream = open(config(endpoint, 16_000, 1), on_partial);
    stream.send_chunk(&[1; 160]).unwrap();
    assert_eq!(stream.finalize().await.unwrap(), "alpha beta gamma");
    server.await.unwrap();

    let partials = partials.lock().unwrap();
    assert_eq!(
        partials
            .iter()
            .map(|(committed, _)| committed.as_str())
            .collect::<Vec<_>>(),
        ["alpha beta", "alpha beta gamma"]
    );
    assert_monotonic(&partials);
}

#[tokio::test]
async fn handshake_error_is_classified_without_echoing_secret_material() {
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move {
        let mut socket = mock(listener).await;
        read_json(&mut socket).await;
        reply(
            &mut socket,
            json!({
                "type":"error",
                "errorType":"authentication_error",
                "errorCode":KEY,
                "message":format!("private server body {KEY}")
            }),
        )
        .await;
        let _ = socket.next().await;
    });

    let (_partials, on_partial) = partial_capture();
    let stream = open(config(endpoint, 16_000, 1), on_partial);
    let error = stream.finalize().await.unwrap_err();
    assert!(matches!(error, SttError::Auth));
    let rendered = format!("{error:?}");
    assert!(!rendered.contains(KEY));
    assert!(!rendered.contains("private server body"));
    server.await.unwrap();
}

#[tokio::test]
async fn midstream_server_error_invalidates_the_stream_for_batch_fallback() {
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move {
        let mut socket = mock(listener).await;
        handshake(&mut socket).await;
        assert!(socket.next().await.unwrap().unwrap().is_binary());
        reply(
            &mut socket,
            json!({"type":"error","errorType":"rate_limit_error"}),
        )
        .await;
        let _ = socket.next().await;
    });

    let (_partials, on_partial) = partial_capture();
    let stream = open(config(endpoint, 16_000, 1), on_partial);
    stream.send_chunk(&[1; 160]).unwrap();
    assert!(matches!(
        stream.finalize().await.unwrap_err(),
        SttError::RateLimited
    ));
    server.await.unwrap();
}

#[tokio::test]
async fn malformed_stream_json_is_a_protocol_error() {
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move {
        let mut socket = mock(listener).await;
        handshake(&mut socket).await;
        socket.send(Message::text("{not json")).await.unwrap();
        let _ = socket.next().await;
    });

    let (_partials, on_partial) = partial_capture();
    let stream = open(config(endpoint, 16_000, 1), on_partial);
    stream.send_chunk(&[1; 160]).unwrap();
    assert!(matches!(
        stream.finalize().await.unwrap_err(),
        SttError::BadResponse
    ));
    server.await.unwrap();
}

#[tokio::test]
async fn premature_normal_close_before_end_stream_is_not_authoritative() {
    let (listener, endpoint) = listener().await;
    let (closed_tx, closed_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let mut socket = mock(listener).await;
        handshake(&mut socket).await;
        close_normally(&mut socket, false).await;
        let _ = socket.next().await;
        let _ = closed_tx.send(());
    });

    let (_partials, on_partial) = partial_capture();
    let stream = open(config(endpoint, 16_000, 1), on_partial);
    // Wait until the client has processed the close and dropped its socket;
    // otherwise finalize may win the race and mistake it for a response close.
    tokio::time::timeout(std::time::Duration::from_secs(2), closed_rx)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        stream.finalize().await.unwrap_err(),
        SttError::BadResponse
    ));
    server.await.unwrap();
}

#[tokio::test]
async fn invalid_capture_shape_is_rejected_before_connecting() {
    for (sample_rate, channels) in [(0, 1), (16_000, 0)] {
        let (_partials, on_partial) = partial_capture();
        let stream = open(
            config(
                "ws://127.0.0.1:9/v1/asr/realtime".to_string(),
                sample_rate,
                channels,
            ),
            on_partial,
        );
        assert!(matches!(
            stream.finalize().await.unwrap_err(),
            SttError::BadResponse
        ));
    }
}

#[tokio::test]
async fn cancel_and_drop_abort_the_socket_task() {
    for cancel in [true, false] {
        let (listener, endpoint) = listener().await;
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let mut socket = mock(listener).await;
            handshake(&mut socket).await;
            ready_tx.send(()).unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                while let Some(Ok(_)) = socket.next().await {}
            })
            .await
            .expect("socket did not disconnect");
        });

        let (_partials, on_partial) = partial_capture();
        let stream = open(config(endpoint, 16_000, 1), on_partial);
        ready_rx.await.unwrap();
        if cancel {
            stream.cancel();
        } else {
            drop(stream);
        }
        server.await.unwrap();
    }
}

#[test]
fn mono_input_conversion_passes_through_and_downmixes_expected_shapes() {
    use crate::cloud_stt::pcm16::Mono16Input;
    use std::borrow::Cow;

    let samples = [1_i16, -2, 3, -4];
    let mut pass = Mono16Input::new(16_000, 1).unwrap();
    match pass.push(&samples).unwrap() {
        Cow::Borrowed(borrowed) => assert_eq!(borrowed, samples),
        Cow::Owned(_) => panic!("16 kHz mono must be borrowed pass-through"),
    }
    assert!(pass.finish().unwrap().is_empty());

    let mut stereo = Mono16Input::new(16_000, 2).unwrap();
    let converted = stereo.push(&[1_000, 3_000, -1_000, 1_000]).unwrap();
    assert_eq!(converted.as_ref(), [2_000, 0]);
    assert!(stereo.finish().unwrap().is_empty());

    for (rate, channels) in [(0, 1), (16_000, 0)] {
        assert!(Mono16Input::new(rate, channels).is_err());
    }
}

#[test]
fn mono_input_resamples_44100_across_tiny_chunks_without_tail_loss() {
    use crate::cloud_stt::pcm16::Mono16Input;

    let source = vec![1_000_i16; 4_410];
    let mut input = Mono16Input::new(44_100, 1).unwrap();
    let mut output = Vec::new();
    for chunk in source.chunks(7) {
        let converted = input.push(chunk).unwrap();
        output.extend_from_slice(&converted);
    }
    output.extend_from_slice(&input.finish().unwrap());

    let expected = 1_600;
    assert!(
        (output.len() as i64 - expected).abs() <= 2,
        "expected about {expected} samples, got {}",
        output.len()
    );
    assert!(
        output.iter().any(|sample| sample.abs() > 500),
        "resampled output lost the constant test signal"
    );
}
