use super::*;
use serde_json::{json, Value};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{
    accept_hdr_async,
    tungstenite::handshake::server::{ErrorResponse, Request, Response},
    WebSocketStream,
};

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
        writer.write_sample(-1234_i16).unwrap();
    }
    writer.finalize().unwrap();
    file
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

async fn finish(socket: &mut WebSocketStream<TcpStream>) {
    use tokio_tungstenite::tungstenite::protocol::CloseFrame;
    socket
        .close(Some(CloseFrame {
            code: CloseCode::Normal,
            reason: "".into(),
        }))
        .await
        .unwrap();
    assert!(matches!(socket.next().await, Some(Ok(Message::Close(_)))));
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

#[tokio::test]
async fn streams_wav_and_assembles_only_completed_turns_in_speech_order() {
    let audio = wav(CHUNK_BYTES / 2 + 5);
    let mut vocabulary = tempfile::NamedTempFile::new().unwrap();
    use std::io::Write;
    write!(
        vocabulary,
        "\u{feff} VoiceTypr \nvoicetypr\n\nবাংলা\nNew\t York\nBad\0Term\n{}\n",
        "x".repeat(MAX_KEYWORD_CHARS + 1)
    )
    .unwrap();
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move {
        let mut socket = mock(listener).await;
        assert_eq!(
            read_json(&mut socket).await,
            json!({
                "authorization": {"accessToken": format!("Bearer {KEY}")},
                "audioEncoding": "PCM_16KHZ",
                "model": MODEL,
                "mode": "ENDPOINTING",
                "languageBias": ["Bengali"],
                "keywords": ["VoiceTypr", "বাংলা", "New York"]
            })
        );
        reply(&mut socket, json!({"sessionId":"mock"})).await;
        let first = tokio::time::Instant::now();
        let frame = socket.next().await.unwrap().unwrap();
        assert!(frame.is_binary());
        assert_eq!(
            frame.into_data().as_ref(),
            [(-1234_i16).to_le_bytes(); CHUNK_BYTES / 2].concat()
        );
        reply(&mut socket, json!({"type":"speechStart","turnId":9})).await;
        reply(
            &mut socket,
            json!({"type":"transcript","transcript":"replace me","final":false}),
        )
        .await;
        reply(&mut socket, json!({"type":"speechStart","turnId":5})).await;
        reply(
            &mut socket,
            json!({"type":"speechComplete","turnId":5,"transcript":"second."}),
        )
        .await;
        let frame = socket.next().await.unwrap().unwrap();
        assert!(frame.is_binary());
        assert_eq!(
            frame.into_data().as_ref(),
            [(-1234_i16).to_le_bytes(); 5].concat()
        );
        assert!(first.elapsed() >= Duration::from_millis(CHUNK_MS / 2));
        assert_eq!(read_json(&mut socket).await, json!({"type":"endStream"}));
        reply(
            &mut socket,
            json!({"type":"speechComplete","turnId":9,"transcript":"  First. "}),
        )
        .await;
        finish(&mut socket).await;
    });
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
            "text":"First. second.", "audio_duration_ms":80, "formatted":false, "needs_polish":true
        })
    );
    server.await.unwrap();
}

#[tokio::test]
async fn classifies_upgrade_failures_without_response_bodies() {
    let audio = wav(8);
    for (status, expected) in [
        (401, MuseError::Auth),
        (429, MuseError::RateLimited),
        (400, MuseError::BadRequest),
        (503, MuseError::Network),
    ] {
        let (listener, endpoint) = listener().await;
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let result = accept_hdr_async(tcp, |_: &Request, _: Response| {
                let mut response = ErrorResponse::new(Some(format!("{PRIVATE_BODY} {KEY}")));
                *response.status_mut() = status.try_into().unwrap();
                Err(response)
            })
            .await;
            assert!(result.is_err());
        });
        assert_scrubbed(transcribe(audio.path(), config(&endpoint)).await, expected);
        server.await.unwrap();
    }
}

#[tokio::test]
async fn error_events_are_scrubbed_during_handshake_and_streaming() {
    let audio = wav(8);
    for after_ack in [false, true] {
        let (listener, endpoint) = listener().await;
        let server = tokio::spawn(async move {
            let mut socket = mock(listener).await;
            let init = read_json(&mut socket).await;
            assert!(init.get("languageBias").is_none());
            assert!(init.get("keywords").is_none());
            if after_ack {
                reply(&mut socket, json!({"sessionId":"mock"})).await;
                assert!(socket.next().await.unwrap().unwrap().is_binary());
            }
            reply(
                &mut socket,
                json!({
                    "type":"error", "errorType":"authentication_error",
                    "errorCode": KEY, "message": format!("{PRIVATE_BODY} {KEY}")
                }),
            )
            .await;
        });
        assert_scrubbed(
            transcribe(audio.path(), config(&endpoint)).await,
            MuseError::Auth,
        );
        server.await.unwrap();
    }
}

#[tokio::test]
async fn malformed_error_cannot_be_mistaken_for_handshake_ack() {
    let audio = wav(8);
    let (listener, endpoint) = listener().await;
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
        assert!(!matches!(socket.next().await, Some(Ok(Message::Binary(_)))));
    });
    assert_scrubbed(
        transcribe(audio.path(), config(&endpoint)).await,
        MuseError::Protocol,
    );
    server.await.unwrap();
}

#[tokio::test]
async fn read_timeout_after_commit_discards_unfinished_output() {
    let audio = wav(8);
    let (listener, endpoint) = listener().await;
    let (committed, seen_commit) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let mut socket = mock(listener).await;
        read_json(&mut socket).await;
        reply(&mut socket, json!({"sessionId":"mock"})).await;
        assert!(socket.next().await.unwrap().unwrap().is_binary());
        assert_eq!(read_json(&mut socket).await, json!({"type":"endStream"}));
        committed.send(()).unwrap();
        let _ = socket.next().await;
    });
    assert_scrubbed(
        transcribe_with_read_timeout(audio.path(), config(&endpoint), Duration::from_millis(100))
            .await,
        MuseError::Timeout,
    );
    seen_commit.await.unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn oversized_ws_event_fails_as_protocol_error() {
    let audio = wav(8);
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move {
        let mut socket = mock(listener).await;
        read_json(&mut socket).await;
        reply(&mut socket, json!({"sessionId":"mock"})).await;
        reply(
            &mut socket,
            json!({"type":format!("{PRIVATE_BODY}{}", "x".repeat(MAX_MESSAGE_BYTES))}),
        )
        .await;
    });
    assert_scrubbed(
        transcribe(audio.path(), config(&endpoint)).await,
        MuseError::Protocol,
    );
    server.await.unwrap();
}

#[tokio::test]
async fn malformed_and_oversized_wavs_fail_before_connect() {
    let (listener, endpoint) = listener().await;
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
    assert!(timeout(Duration::from_millis(10), listener.accept())
        .await
        .is_err());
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
    assert_eq!(
        upgrade_request(None, "line\nbreak").err(),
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
    let (listener, endpoint) = listener().await;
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
    let (listener, endpoint) = listener().await;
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
async fn catalog_adapter_normalizes_audio_and_sends_scoped_keywords() {
    let audio = wav_with_rate(8_000, 16);
    assert!(!is_muse_wav(audio.path()));
    let settings = crate::writing::WritingSettings {
        custom_words: vec![
            crate::writing::CustomWord {
                phrase: "Voicetypr".into(),
                enabled: true,
                ..Default::default()
            },
            crate::writing::CustomWord {
                phrase: "Hidden".into(),
                enabled: false,
                ..Default::default()
            },
            crate::writing::CustomWord {
                phrase: "French Only".into(),
                language: Some("fr".into()),
                enabled: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move {
        let mut socket = mock(listener).await;
        assert_eq!(
            read_json(&mut socket).await,
            json!({
                "authorization": {"accessToken": format!("Bearer {KEY}")},
                "audioEncoding": "PCM_16KHZ",
                "model": MODEL,
                "mode": "ENDPOINTING",
                "languageBias": ["English"],
                "keywords": ["Voicetypr"]
            })
        );
        reply(&mut socket, json!({"sessionId":"mock"})).await;
        assert!(socket.next().await.unwrap().unwrap().is_binary());
        assert_eq!(read_json(&mut socket).await, json!({"type":"endStream"}));
        reply(
            &mut socket,
            json!({"type":"speechComplete","turnId":1,"transcript":"hello"}),
        )
        .await;
        finish(&mut socket).await;
    });
    let transcript = transcribe_typed_at(
        Some(&endpoint),
        KEY,
        audio.path(),
        Some("en"),
        Some(&settings),
    )
    .await
    .unwrap();
    assert_eq!(transcript.text, "hello");
    assert!(!transcript.whisper_style_hint_sent);
    server.await.unwrap();
}

#[tokio::test]
async fn catalog_adapter_maps_auth_failures_without_provider_details() {
    let audio = wav(8);
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let result = accept_hdr_async(tcp, |_: &Request, _: Response| {
            let mut response = ErrorResponse::new(Some(format!("{PRIVATE_BODY} {KEY}")));
            *response.status_mut() = 401.try_into().unwrap();
            Err(response)
        })
        .await;
        assert!(result.is_err());
    });
    let error = transcribe_typed_at(Some(&endpoint), KEY, audio.path(), None, None)
        .await
        .unwrap_err();
    assert!(matches!(error, common::SttError::Auth));
    server.await.unwrap();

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

#[tokio::test]
async fn quiet_upload_longer_than_read_timeout_does_not_time_out_before_end_stream() {
    // 320 ms of 16 kHz mono PCM (4 chunks of 80 ms) with a 100 ms read timeout.
    // Server emits nothing until EndStream arrives, then returns the final turn.
    let audio = wav(SAMPLE_RATE * 320 / 1000);
    let (listener, endpoint) = listener().await;
    let server = tokio::spawn(async move {
        let mut socket = mock(listener).await;
        read_json(&mut socket).await;
        reply(&mut socket, json!({"sessionId":"mock"})).await;
        let mut chunks = 0;
        loop {
            match socket.next().await.unwrap().unwrap() {
                Message::Binary(_) => chunks += 1,
                Message::Text(body) => {
                    let parsed: Value = serde_json::from_str(&body).unwrap();
                    assert_eq!(parsed, json!({"type":"endStream"}));
                    break;
                }
                other => panic!("unexpected frame: {other:?}"),
            }
        }
        assert_eq!(chunks, 4);
        reply(
            &mut socket,
            json!({"type":"speechComplete","turnId":1,"transcript":"quiet turn"}),
        )
        .await;
        finish(&mut socket).await;
    });
    let transcript =
        transcribe_with_read_timeout(audio.path(), config(&endpoint), Duration::from_millis(100))
            .await
            .unwrap();
    assert_eq!(transcript.text, "quiet turn");
    server.await.unwrap();
}
