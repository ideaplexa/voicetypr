use super::support::*;

struct ContextCaptureMock {
    captured_context: Arc<Mutex<Option<String>>>,
}

impl ServerContext for ContextCaptureMock {
    fn license_cache(&self) -> Arc<RwLock<RuntimeLicenseCache>> {
        licensed_host_cache()
    }

    fn get_model_name(&self) -> String {
        "mock-model".to_string()
    }

    fn get_server_name(&self) -> String {
        "mock-server".to_string()
    }

    fn get_password(&self) -> Option<String> {
        None
    }

    fn transcribe(
        &self,
        _audio_data: &[u8],
        _spoken_language: Option<&str>,
        _transcription_task: Option<&str>,
    ) -> Result<TranscriptionResult, String> {
        Err("transcribe_with_context should be used".to_string())
    }

    fn transcribe_with_context(
        &self,
        _audio_data: &[u8],
        _spoken_language: Option<&str>,
        _transcription_task: Option<&str>,
        context: Option<&str>,
    ) -> Result<TranscriptionResult, String> {
        *self.captured_context.lock().unwrap() = context.map(str::to_string);

        let job = crate::transcription::TranscriptionJob::from_legacy_settings(
            crate::transcription::TranscriptionSource::RemoteServer,
            "remote",
            "mock-model",
            None,
            false,
        );
        Ok(crate::transcription::TranscriptionResult::new(
            &job,
            "mock transcription",
        ))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn transcribe_owned_permit_held_when_handler_future_dropped() {
    let (context, started, release_tx) = GatedMockContext::new();
    let guard = test_transcription_guard();
    let ctx = Arc::new(context);

    // Acquire the permit explicitly so the test can hand it to the handler
    // (mirroring what the filter chain does before the body is read).
    let permit = guard
        .clone()
        .try_acquire_owned()
        .expect("semaphore has capacity");
    let handler_task = tokio::spawn(async move {
        handle_transcribe(
            TranscribeRequestParts {
                auth_key: None,
                content_type: "audio/wav".to_string(),
                delivery: None,
                spoken_language: None,
                transcription_task: None,
                request_context: None,
                body: bytes::Bytes::from_static(b"audio"),
                transcribe_timeout: REMOTE_TRANSCRIBE_TIMEOUT,
                budget: test_transcription_guard().try_acquire_owned().unwrap(),
                permit,
            },
            None, // client_addr — not relevant to this permit-hold test
            ctx,
            test_client_activity(),
        )
        .await
    });

    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .expect("transcription should start");

    handler_task.abort();
    assert!(handler_task.await.is_err_and(|err| err.is_cancelled()));

    assert!(
        matches!(
            guard.try_acquire(),
            Err(tokio::sync::TryAcquireError::NoPermits)
        ),
        "dropping the handler must not release the in-flight transcription permit"
    );
    drop(release_tx);
    let _permit = tokio::time::timeout(Duration::from_secs(5), guard.acquire_owned())
        .await
        .expect("the permit should be released after blocking transcription completes")
        .expect("semaphore should stay open");
}

#[tokio::test]
async fn test_transcribe_forwards_context_header() {
    let captured_context = Arc::new(Mutex::new(None));
    let ctx = Arc::new(ContextCaptureMock {
        captured_context: captured_context.clone(),
    });
    let routes = create_routes(ctx, test_transcription_guard(), test_client_activity());

    let context = "project glossary: José 中";
    let encoded_context = BASE64.encode(context.as_bytes());

    let response = warp::test::request()
        .method("POST")
        .path("/api/v1/transcribe")
        .header("Content-Type", "audio/wav")
        .header(CONTEXT_HEADER, encoded_context)
        .body(b"audio")
        .reply(&routes)
        .await;

    assert_eq!(response.status(), 200);
    assert_eq!(captured_context.lock().unwrap().as_deref(), Some(context));
}

#[tokio::test]
async fn test_transcribe_without_context_header_passes_none() {
    let captured_context = Arc::new(Mutex::new(Some("stale".to_string())));
    let ctx = Arc::new(ContextCaptureMock {
        captured_context: captured_context.clone(),
    });
    let routes = create_routes(ctx, test_transcription_guard(), test_client_activity());

    let response = warp::test::request()
        .method("POST")
        .path("/api/v1/transcribe")
        .header("Content-Type", "audio/wav")
        .body(b"audio")
        .reply(&routes)
        .await;

    assert_eq!(response.status(), 200);
    assert_eq!(captured_context.lock().unwrap().as_deref(), None);
}

#[tokio::test]
async fn test_transcribe_drops_oversized_context_header() {
    let captured_context = Arc::new(Mutex::new(Some("stale".to_string())));
    let ctx = Arc::new(ContextCaptureMock {
        captured_context: captured_context.clone(),
    });
    let routes = create_routes(ctx, test_transcription_guard(), test_client_activity());
    let oversized_context = BASE64.encode(vec![b'a'; MAX_CONTEXT_HEADER_BYTES + 1]);

    let response = warp::test::request()
        .method("POST")
        .path("/api/v1/transcribe")
        .header("Content-Type", "audio/wav")
        .header(CONTEXT_HEADER, oversized_context)
        .body(b"audio")
        .reply(&routes)
        .await;

    assert_eq!(response.status(), 200);
    assert_eq!(captured_context.lock().unwrap().as_deref(), None);
}

#[tokio::test]
async fn test_transcribe_drops_invalid_base64_context() {
    let captured_context = Arc::new(Mutex::new(Some("stale".to_string())));
    let ctx = Arc::new(ContextCaptureMock {
        captured_context: captured_context.clone(),
    });
    let routes = create_routes(ctx, test_transcription_guard(), test_client_activity());

    let response = warp::test::request()
        .method("POST")
        .path("/api/v1/transcribe")
        .header("Content-Type", "audio/wav")
        .header(CONTEXT_HEADER, "not-valid-base64!")
        .body(b"audio")
        .reply(&routes)
        .await;

    assert_eq!(response.status(), 200);
    assert_eq!(captured_context.lock().unwrap().as_deref(), None);
}

// ============================================================================
// Regression Tests for P1/P2 fixes
// ============================================================================

#[tokio::test]
async fn transcribe_rejects_body_exceeding_max_body() {
    // Inject a tiny guard (1 KB) so we can test the rejection without
    // allocating gigabytes. Production uses MAX_AUDIO_BODY_BYTES (512 MB).
    let ctx = Arc::new(MockContext);
    let routes = create_routes_with_limits(
        ctx,
        test_transcription_guard(),
        test_client_activity(),
        REMOTE_TRANSCRIBE_TIMEOUT,
        1024,
        UploadLimits::default(),
    );

    // 2 KB body exceeds the 1 KB injected guard → 413.
    let response = warp::test::request()
        .method("POST")
        .path("/api/v1/transcribe")
        .header("Content-Type", "audio/wav")
        .body(vec![0u8; 2048])
        .reply(&routes)
        .await;

    assert_eq!(response.status(), 413);
}

#[tokio::test]
async fn transcribe_accepts_body_above_old_50mb_cap() {
    // 60 MB — comfortably above the former 50 MB cap. The body is buffered
    // in memory under the 512 MB ceiling, so this is accepted instead of 413.
    let ctx = Arc::new(MockContext);
    let routes = create_routes(ctx, test_transcription_guard(), test_client_activity());

    let large_audio = vec![0u8; 60 * 1024 * 1024];

    let response = warp::test::request()
        .method("POST")
        .path("/api/v1/transcribe")
        .header("Content-Type", "audio/wav")
        .body(large_audio)
        .reply(&routes)
        .await;

    assert_eq!(response.status(), 200);
    let body: TranscribeResponse = serde_json::from_slice(response.body()).unwrap();
    assert_eq!(body.text, "mock transcription");
}

#[tokio::test(start_paused = true)]
async fn transcribe_timeout_returns_408_then_serializes_next() {
    let (slow_context, started, release_tx) = GatedMockContext::new();
    let slow_ctx = Arc::new(slow_context);
    let fast_ctx = Arc::new(MockContext);
    let guard = test_transcription_guard();
    let transcribe_timeout = Duration::from_millis(100);

    let slow_routes = create_routes_with_limits(
        slow_ctx,
        guard.clone(),
        test_client_activity(),
        transcribe_timeout,
        MAX_AUDIO_BODY_BYTES,
        UploadLimits::default(),
    );
    let fast_routes = create_routes_with_limits(
        fast_ctx,
        guard.clone(),
        test_client_activity(),
        Duration::from_secs(5),
        MAX_AUDIO_BODY_BYTES,
        UploadLimits::default(),
    );

    let first = warp::test::request()
        .method("POST")
        .path("/api/v1/transcribe")
        .header("Content-Type", "audio/wav")
        .body(vec![0u8; 100])
        .reply(&slow_routes);
    tokio::pin!(first);
    assert!(futures_util::poll!(&mut first).is_pending());
    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .expect("the first transcription should reach its engine");
    tokio::time::advance(transcribe_timeout + Duration::from_millis(1)).await;
    let response = tokio::time::timeout(Duration::from_secs(5), first)
        .await
        .expect("the request should respond when its deadline expires");

    assert_eq!(response.status(), 408);
    let body: ErrorResponse = serde_json::from_slice(response.body()).unwrap();
    assert_eq!(body.error, "transcription_timeout");

    assert!(
        matches!(
            guard.try_acquire(),
            Err(tokio::sync::TryAcquireError::NoPermits)
        ),
        "returning 408 must not release the in-flight transcription permit"
    );
    let second = warp::test::request()
        .method("POST")
        .path("/api/v1/transcribe")
        .header("Content-Type", "audio/wav")
        .body(vec![0u8; 100])
        .reply(&fast_routes);
    tokio::pin!(second);
    assert!(futures_util::poll!(&mut second).is_pending());
    drop(release_tx);
    assert_eq!(second.await.status(), 200);
}

struct Utf8PreviewContext;

impl ServerContext for Utf8PreviewContext {
    fn license_cache(&self) -> Arc<RwLock<RuntimeLicenseCache>> {
        licensed_host_cache()
    }

    fn get_model_name(&self) -> String {
        "utf8-preview-model".to_string()
    }

    fn get_server_name(&self) -> String {
        "utf8-preview-server".to_string()
    }

    fn get_password(&self) -> Option<String> {
        None
    }

    fn transcribe(
        &self,
        _audio_data: &[u8],
        _spoken_language: Option<&str>,
        _transcription_task: Option<&str>,
    ) -> Result<TranscriptionResult, String> {
        let job = crate::transcription::TranscriptionJob::from_legacy_settings(
            crate::transcription::TranscriptionSource::RemoteServer,
            "remote",
            "utf8-preview-model",
            None,
            false,
        );
        Ok(
            crate::transcription::TranscriptionResult::new(&job, format!("{}é", "a".repeat(99)))
                .with_processing_duration_ms(Some(1)),
        )
    }

    fn get_model_control_snapshot(&self) -> Result<RemoteModelControlSnapshot, String> {
        Ok(mock_model_control_snapshot("utf8-preview-model"))
    }
    fn update_shared_model(
        &self,
        model_id: &str,
        engine: &str,
    ) -> Result<RemoteModelControlSnapshot, String> {
        if engine != "whisper" && engine != "parakeet" {
            return Err(format!("Unsupported sharing engine '{engine}'"));
        }
        Ok(mock_model_control_snapshot(model_id))
    }
}

#[tokio::test]
async fn test_transcribe_endpoint_handles_multibyte_preview_safely() {
    let ctx = Arc::new(Utf8PreviewContext);
    let routes = create_routes(ctx, test_transcription_guard(), test_client_activity());

    let response = warp::test::request()
        .method("POST")
        .path("/api/v1/transcribe")
        .header("Content-Type", "audio/wav")
        .body(b"audio")
        .reply(&routes)
        .await;

    assert_eq!(response.status(), 200);

    let body: TranscribeResponse = serde_json::from_slice(response.body()).unwrap();
    assert_eq!(body.text, format!("{}é", "a".repeat(99)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn transcribe_runs_off_runtime_worker() {
    let (context, started, release_tx) = GatedMockContext::new();
    let routes = create_routes(
        Arc::new(context),
        test_transcription_guard(),
        test_client_activity(),
    );

    let transcribe_routes = routes.clone();
    let transcribe_handle = tokio::spawn(async move {
        warp::test::request()
            .method("POST")
            .path("/api/v1/transcribe")
            .header("Content-Type", "audio/wav")
            .body(b"audio")
            .reply(&transcribe_routes)
            .await
    });

    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .expect("transcription should reach the engine");
    let status = tokio::spawn(async move {
        warp::test::request()
            .method("GET")
            .path("/api/v1/status")
            .reply(&routes)
            .await
    });
    let status_response = tokio::time::timeout(Duration::from_secs(5), status)
        .await
        .expect("the only runtime worker must still be free to serve status")
        .expect("status task panicked");
    assert_eq!(status_response.status(), 200);

    drop(release_tx);
    let transcribe_response = transcribe_handle.await.expect("transcribe task panicked");
    assert_eq!(transcribe_response.status(), 200);
}

// ------------------------------------------------------------------------
// Content-type preflight: reject non-audio BEFORE permit/body (#2)
// ------------------------------------------------------------------------

#[tokio::test]
async fn audio_with_content_type_params_is_accepted() {
    // "audio/wav; charset=binary" must pass the starts_with("audio/") preflight.
    let ctx = Arc::new(MockContext);
    let routes = create_routes(ctx, test_transcription_guard(), test_client_activity());

    let response = warp::test::request()
        .method("POST")
        .path("/api/v1/transcribe")
        .header("content-type", "audio/wav; charset=binary")
        .body(b"audio")
        .reply(&routes)
        .await;

    assert_eq!(response.status(), 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn non_audio_request_rejected_before_permit() {
    // While request A (audio) holds the single transcription permit during a slow
    // transcription, a non-audio request must return 415 immediately from the
    // content-type preflight — without waiting for the permit or buffering its body.
    let (context, started, release_tx) = GatedMockContext::new();
    let ctx = Arc::new(context);
    let guard = Arc::new(Semaphore::new(1));
    let routes = create_routes(ctx, guard, test_client_activity());

    // Request A acquires the permit and blocks in transcription.
    let routes_a = routes.clone();
    let req_a = tokio::spawn(async move {
        warp::test::request()
            .method("POST")
            .path("/api/v1/transcribe")
            .header("content-type", "audio/wav")
            .body(vec![0u8; 100])
            .reply(&routes_a)
            .await
    });

    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .expect("audio request should reach transcription");

    // Request B is non-audio: it must NOT wait for A's permit.
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        warp::test::request()
            .method("POST")
            .path("/api/v1/transcribe")
            .header("content-type", "application/json")
            .body("{}")
            .reply(&routes),
    )
    .await;

    let response = result.expect("non-audio request must not wait for the transcription permit");
    assert_eq!(response.status(), 415);
    let body: ErrorResponse = serde_json::from_slice(response.body()).unwrap();
    assert_eq!(body.error, "unsupported_media_type");

    drop(release_tx);
    let response_a = tokio::time::timeout(Duration::from_secs(5), req_a)
        .await
        .expect("audio request should finish after gate release")
        .expect("audio request task panicked");
    assert_eq!(response_a.status(), 200);
}

// ------------------------------------------------------------------------
// Permit ordering: a slow upload must NOT hold the transcription permit (#1)
// ------------------------------------------------------------------------

/// Regression for the CRITICAL permit-before-body bug. The transcription
/// permit used to be acquired in the filter chain BEFORE `warp::body::bytes()`
/// read the body, so a client that sent the audio headers then stalled or
/// trickled the body held the single permit for the whole (unbounded) upload
/// — the 1h timeout only starts inside the handler, AFTER the body is
/// buffered — queuing every other remote transcription behind it with no 408.
///
/// Once the real server asks request A to send its body, hold part of that
/// body back until request B has finished. With the old permit ordering,
/// B cannot finish while A's upload is incomplete.
#[tokio::test(flavor = "multi_thread")]
async fn slow_upload_does_not_block_second_transcription() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    let ctx = Arc::new(MockContext);
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
    let (addr_tx, addr_rx) = tokio::sync::oneshot::channel();

    let server_context = ctx.clone();
    let server_handle = tokio::spawn(async move {
        let addr = ([127, 0, 0, 1], 0u16);
        let routes = create_routes(
            server_context,
            test_transcription_guard(),
            test_client_activity(),
        );
        let (addr, server) = warp::serve(routes).bind_with_graceful_shutdown(addr, async {
            shutdown_rx.await.ok();
        });
        let _ = addr_tx.send(addr);
        server.await;
    });

    let addr = addr_rx.await.expect("Server failed to start");
    let total_bytes: usize = 100;
    let mut stream_a = TcpStream::connect(addr).await.expect("connect A");
    let head = format!(
        "POST /api/v1/transcribe HTTP/1.1\r\nHost: localhost\r\n\
         Content-Type: audio/wav\r\nContent-Length: {total_bytes}\r\n\
         Expect: 100-continue\r\nConnection: close\r\n\r\n"
    );
    stream_a.write_all(head.as_bytes()).await.unwrap();
    stream_a.flush().await.unwrap();
    const CONTINUE_RESPONSE: &[u8] = b"HTTP/1.1 100 Continue\r\n\r\n";
    let mut interim = [0; CONTINUE_RESPONSE.len()];
    tokio::time::timeout(Duration::from_secs(5), stream_a.read_exact(&mut interim))
        .await
        .expect("server should start reading A's body")
        .expect("could not read A's interim response");
    assert_eq!(&interim, CONTINUE_RESPONSE);

    stream_a
        .write_all(&vec![0u8; total_bytes / 4])
        .await
        .unwrap();
    stream_a.flush().await.unwrap();

    let client = reqwest::Client::new();
    let transcribe_url = format!("http://{}/api/v1/transcribe", addr);
    let response_b = tokio::time::timeout(
        Duration::from_secs(5),
        client
            .post(&transcribe_url)
            .header("Content-Type", "audio/wav")
            .body(vec![0u8; 32])
            .timeout(Duration::from_secs(5))
            .send(),
    )
    .await
    .expect(
        "second transcription stalled behind a slow upload — the permit \
         was acquired before the body was buffered",
    )
    .expect("request B send failed");
    assert!(
        response_b.status().is_success(),
        "second transcription failed: {}",
        response_b.status()
    );
    // Finish A's upload so the server can transcribe and respond.
    stream_a
        .write_all(&vec![0u8; total_bytes - total_bytes / 4])
        .await
        .unwrap();
    stream_a.flush().await.unwrap();

    // Read A's response. The status line arrives first, so read until we
    // have it (Connection: close also yields EOF after the body).
    let mut resp_a = Vec::with_capacity(1024);
    let mut buf = [0u8; 1024];
    let a_ok = loop {
        let n = tokio::time::timeout(Duration::from_secs(5), stream_a.read(&mut buf))
            .await
            .expect("A response read timed out")
            .expect("reading A response failed");
        if n == 0 {
            break false;
        }
        resp_a.extend_from_slice(&buf[..n]);
        if resp_a.starts_with(b"HTTP/1.1 200") {
            break true;
        }
        if resp_a.len() >= 64 {
            break false;
        }
    };
    assert!(
        a_ok,
        "A did not succeed: {}",
        String::from_utf8_lossy(&resp_a)
    );

    let _ = shutdown_tx.send(());
    let _ = tokio::time::timeout(Duration::from_secs(5), server_handle).await;
}
