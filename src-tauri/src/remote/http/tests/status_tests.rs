use super::support::*;

#[test]
fn remote_echo_never_claims_vocabulary() {
    for engine in ["whisper", "parakeet", "deepgram", "unknown"] {
        assert!(!remote_capabilities_for_engine(engine).supports_vocabulary_terms);
    }
}

struct ConsistentStatusMock;

impl ServerContext for ConsistentStatusMock {
    fn license_cache(&self) -> Arc<RwLock<RuntimeLicenseCache>> {
        licensed_host_cache()
    }

    fn get_model_name(&self) -> String {
        "stale-model".to_string()
    }

    fn get_server_name(&self) -> String {
        "consistent-server".to_string()
    }

    fn get_password(&self) -> Option<String> {
        None
    }

    fn get_engine(&self) -> String {
        "whisper".to_string()
    }

    fn model_status_snapshot(&self) -> (String, String) {
        ("parakeet".to_string(), "nano".to_string())
    }

    fn transcribe(
        &self,
        _audio_data: &[u8],
        _spoken_language: Option<&str>,
        _transcription_task: Option<&str>,
    ) -> Result<TranscriptionResult, String> {
        Err("unused".to_string())
    }
}

#[tokio::test]
async fn test_status_uses_single_model_status_snapshot() {
    let ctx = Arc::new(ConsistentStatusMock);
    let routes = create_routes(ctx, test_transcription_guard(), test_client_activity());

    let response = warp::test::request()
        .method("GET")
        .path("/api/v1/status")
        .reply(&routes)
        .await;

    assert_eq!(response.status(), 200);

    let body: StatusResponse = serde_json::from_slice(response.body()).unwrap();
    assert_eq!(body.model, "nano");
    assert_eq!(body.engine.as_deref(), Some("parakeet"));
    let caps = body.capabilities.expect("capabilities");
    assert!(
        !caps.accepts_request_context,
        "parakeet capabilities must not use whisper initial-prompt caps"
    );
}

#[tokio::test]
async fn test_status_advertises_protocol_engine_and_capabilities() {
    let ctx = Arc::new(MockContext);
    let routes = create_routes(ctx, test_transcription_guard(), test_client_activity());

    let response = warp::test::request()
        .method("GET")
        .path("/api/v1/status")
        .reply(&routes)
        .await;

    assert_eq!(response.status(), 200);

    let body: StatusResponse = serde_json::from_slice(response.body()).unwrap();
    assert_eq!(body.protocol_version, REMOTE_PROTOCOL_VERSION);
    assert_eq!(body.engine.as_deref(), Some("whisper"));
    assert!(
        body.capabilities
            .as_ref()
            .expect("capabilities should be advertised")
            .accepts_request_context
    );
}

#[tokio::test]
async fn test_status_requests_are_not_blocked_by_transcription() {
    // Deterministic latch/gate proof (no wall-clock threshold): the mock
    // transcription parks on a blocking gate, and we assert /status
    // succeeds WHILE that gate is still closed. If /status were serialized
    // behind transcription it would hang and hit the 5s watchdog.
    let (mock_ctx, started, release_tx) = GatedMockContext::new();
    let context = Arc::new(mock_ctx);

    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
    let (addr_tx, addr_rx) = tokio::sync::oneshot::channel();

    let server_context = context.clone();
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
    let client = reqwest::Client::new();
    let transcribe_url = format!("http://{}/api/v1/transcribe", addr);
    let status_url = format!("http://{}/api/v1/status", addr);

    // Fire transcription: it enters `transcribe`, signals `started`, then
    // parks on the gate (held closed by `release_tx`).
    let transcribe_handle = tokio::spawn({
        let client = client.clone();
        let url = transcribe_url.clone();
        async move {
            client
                .post(&url)
                .header("Content-Type", "audio/wav")
                .body(b"audio".as_slice())
                .timeout(Duration::from_secs(5))
                .send()
                .await
        }
    });

    // Deterministic latch: wait until transcription has provably entered its
    // blocking path and parked on the gate — no fixed sleep.
    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .expect("transcription never entered its blocking path within 5s");

    // THE PROOF: with the gate still closed (transcription provably parked),
    // /status MUST succeed. A serialized /status would block here and trip
    // the 5s watchdog. No latency is asserted — only completion ordering.
    let status_response = tokio::time::timeout(
        Duration::from_secs(5),
        client
            .get(&status_url)
            .timeout(Duration::from_secs(5))
            .send(),
    )
    .await
    .expect("status request hung — it was serialized behind transcription")
    .expect("status request failed");
    assert!(
        status_response.status().is_success(),
        "status failed: {}",
        status_response.status()
    );

    // Release the gate so transcription can finish.
    drop(release_tx);

    let transcribe_response = tokio::time::timeout(Duration::from_secs(5), transcribe_handle)
        .await
        .expect("transcription did not finish within 5s of gate release")
        .expect("transcribe task panicked")
        .expect("transcribe request failed");
    assert!(transcribe_response.status().is_success());

    let _ = shutdown_tx.send(());
    let _ = tokio::time::timeout(Duration::from_secs(5), server_handle).await;
}
