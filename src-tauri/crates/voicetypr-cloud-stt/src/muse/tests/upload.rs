//! Deadlines, dropped connections and size limits of the finished-recording upload.
use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn read_http_request(tcp: &mut TcpStream) {
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 8192];
    loop {
        let read = tcp.read(&mut chunk).await.unwrap();
        assert!(read > 0, "client closed before finishing its upload");
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(headers_end) = find_subslice(&buffer, b"\r\n\r\n") {
            let headers = String::from_utf8_lossy(&buffer[..headers_end]);
            let content_length = headers
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .and_then(|value| value.trim().parse::<usize>().ok())
                })
                .expect("content-length");
            if buffer.len() >= headers_end + 4 + content_length {
                return;
            }
        }
    }
}

#[tokio::test]
async fn connection_dropped_mid_response_is_network() {
    let audio = wav(8);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/asr/transcribe",
        listener.local_addr().unwrap()
    );
    let server = tokio::spawn(async move {
        let (mut tcp, _) = listener.accept().await.unwrap();
        read_http_request(&mut tcp).await;
        tcp.write_all(
            b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 200\r\n\r\n{\"sessionId\":\"mock\"",
        )
        .await
        .unwrap();
    });
    assert_scrubbed(
        transcribe(audio.path(), config(&endpoint)).await,
        MuseError::Network,
    );
    server.await.unwrap();
}

#[tokio::test]
async fn server_that_never_answers_ends_with_timeout() {
    let audio = wav(8);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/asr/transcribe",
        listener.local_addr().unwrap()
    );
    let (received_tx, received) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut tcp, _) = listener.accept().await.unwrap();
        read_http_request(&mut tcp).await;
        received_tx.send(()).unwrap();
        std::future::pending::<()>().await;
    });
    // The stall limit is shorter than the deadline: a finished upload must not
    // count as stalled while the server works.
    let outcome = timeout(
        Duration::from_secs(20),
        transcribe_with_deadlines(
            audio.path(),
            config(&endpoint),
            Deadlines {
                total: |_| Duration::from_secs(2),
                stall: Duration::from_millis(500),
            },
        ),
    )
    .await
    .expect("request must finish under the injected deadline");
    assert_scrubbed(outcome, MuseError::Timeout);
    received
        .await
        .expect("the full upload arrived before the timeout");
    server.abort();
}

#[tokio::test]
async fn upload_that_stops_moving_fails_before_the_total_deadline() {
    // Far larger than loopback socket buffers, so the unread upload must block.
    let audio = wav(SAMPLE_RATE * 599);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/asr/transcribe",
        listener.local_addr().unwrap()
    );
    let server = tokio::spawn(async move {
        let _unread = listener.accept().await.unwrap();
        std::future::pending::<()>().await;
    });
    let outcome = timeout(
        Duration::from_secs(60),
        transcribe_with_deadlines(
            audio.path(),
            config(&endpoint),
            Deadlines {
                total: |_| Duration::from_secs(600),
                stall: Duration::from_secs(1),
            },
        ),
    )
    .await
    .expect("a stalled upload must not wait for the total deadline");
    assert_scrubbed(outcome, MuseError::Timeout);
    server.abort();
}

#[tokio::test]
async fn file_metadata_is_not_uploaded() {
    let audio = wav(8);
    let clean = std::fs::read(audio.path()).unwrap();
    let mut tagged = clean.clone();
    tagged.extend_from_slice(b"LIST\x10\0\0\0INFOIART\x04\0\0\0name");
    let riff_len = (tagged.len() as u32 - 8).to_le_bytes();
    tagged[4..8].copy_from_slice(&riff_len);
    std::fs::write(audio.path(), &tagged).unwrap();

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(success_body("hello", 1)))
        .expect(1)
        .mount(&server)
        .await;
    transcribe(audio.path(), config(&http_endpoint(&server)))
        .await
        .unwrap();
    let request = &server.received_requests().await.unwrap()[0];
    let content_type = request.headers["content-type"].to_str().unwrap();
    let (_, uploaded) = multipart_part(&request.body, content_type, "audio");
    assert_eq!(uploaded, clean.as_slice());
}

#[tokio::test]
async fn oversized_response_is_rejected() {
    let audio = wav(8);
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "transcript": "ok", "padding": "x".repeat(MAX_RESPONSE_BYTES)
        })))
        .expect(1)
        .mount(&server)
        .await;
    assert_scrubbed(
        transcribe(audio.path(), config(&http_endpoint(&server))).await,
        MuseError::Protocol,
    );
}

#[tokio::test]
async fn needs_only_the_transcript_and_trims_it() {
    let audio = wav(SAMPLE_RATE);
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"transcript": " hello \n"})))
        .expect(1)
        .mount(&server)
        .await;
    let result = transcribe(audio.path(), config(&http_endpoint(&server)))
        .await
        .unwrap();
    assert_eq!(result.text, "hello");
    assert_eq!(result.audio_duration_ms, 1_000);
}

#[tokio::test]
async fn non_success_response_does_not_buffer_stalled_or_oversized_error_body() {
    let audio = wav(8);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/asr/transcribe",
        listener.local_addr().unwrap()
    );
    let server = tokio::spawn(async move {
        let (mut tcp, _) = listener.accept().await.unwrap();
        read_http_request(&mut tcp).await;
        tcp.write_all(
            b"HTTP/1.1 401 Unauthorized\r\ncontent-type: text/plain\r\ncontent-length: 100000000\r\n\r\npartial",
        )
        .await
        .unwrap();
        std::future::pending::<()>().await;
    });
    let outcome = timeout(
        Duration::from_secs(3),
        transcribe(audio.path(), config(&endpoint)),
    )
    .await
    .expect("non-2xx status must return without waiting for a stalled error body");
    assert_scrubbed(outcome, MuseError::Auth);
    server.abort();
}

#[tokio::test]
async fn slow_server_processing_after_upload_succeeds_past_stall_limit() {
    let audio = wav(8);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/asr/transcribe",
        listener.local_addr().unwrap()
    );
    let server = tokio::spawn(async move {
        let (mut tcp, _) = listener.accept().await.unwrap();
        read_http_request(&mut tcp).await;
        tokio::time::sleep(Duration::from_millis(700)).await;
        let body = r#"{"transcript":"delayed ok"}"#;
        let reply = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        );
        tcp.write_all(reply.as_bytes()).await.unwrap();
    });
    let result = transcribe_with_deadlines(
        audio.path(),
        config(&endpoint),
        Deadlines {
            total: |_| Duration::from_secs(5),
            stall: Duration::from_millis(300),
        },
    )
    .await
    .expect("finished upload must not be killed by upload-stall timer while server works");
    assert_eq!(result.text, "delayed ok");
    server.await.unwrap();
}

#[tokio::test]
async fn transcript_byte_cap_enforces_exact_boundary() {
    use super::super::types::MAX_TRANSCRIPT_BYTES;
    let audio = wav(8);
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "transcript": "a".repeat(MAX_TRANSCRIPT_BYTES)
        })))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "transcript": "a".repeat(MAX_TRANSCRIPT_BYTES + 1)
        })))
        .expect(1)
        .mount(&server)
        .await;

    let ok = transcribe(audio.path(), config(&http_endpoint(&server)))
        .await
        .unwrap();
    assert_eq!(ok.text.len(), MAX_TRANSCRIPT_BYTES);
    assert_scrubbed(
        transcribe(audio.path(), config(&http_endpoint(&server))).await,
        MuseError::Protocol,
    );
}
