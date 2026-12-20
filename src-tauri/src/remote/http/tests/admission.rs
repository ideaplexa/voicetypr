use super::support::*;
#[tokio::test]
async fn parked_engine_allows_control_status_and_auth() {
    let (mut context, started, release) = GatedMockContext::new();
    context.protected = true;
    let routes = create_routes(
        Arc::new(context),
        test_transcription_guard(),
        test_client_activity(),
    );
    let upload = routes.clone();
    let pending = tokio::spawn(async move {
        warp::test::request()
            .method("POST")
            .path("/api/v1/transcribe")
            .header(AUTH_HEADER, "secret")
            .header("content-type", "audio/wav")
            .body("audio")
            .reply(&upload)
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        assert_eq!(
            warp::test::request()
                .method("PATCH")
                .path("/api/v1/control/models")
                .header(AUTH_HEADER, "secret")
                .json(&serde_json::json!({"model":"other","engine":"whisper"}))
                .reply(&routes)
                .await
                .status(),
            200
        );
        assert_eq!(
            warp::test::request()
                .path("/api/v1/status")
                .header(AUTH_HEADER, "secret")
                .reply(&routes)
                .await
                .status(),
            200
        );
        assert_eq!(
            warp::test::request()
                .method("POST")
                .path("/api/v1/transcribe")
                .reply(&routes)
                .await
                .status(),
            401
        );
    })
    .await
    .unwrap();
    drop(release);
    assert_eq!(pending.await.unwrap().status(), 200);
}

#[tokio::test]
async fn stalled_upload_reserves_bytes_then_times_out_and_releases() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let budget = Arc::new(Semaphore::new(8));
    let routes = create_routes_with_limits(
        Arc::new(MockContext),
        test_transcription_guard(),
        test_client_activity(),
        Duration::from_secs(5),
        16,
        UploadLimits {
            budget: budget.clone(),
            deadline: Some(Duration::from_secs(30)),
            idle_timeout: Some(Duration::from_millis(300)),
        },
    );
    let (addr, server) = warp::serve(routes.clone()).bind_ephemeral(([127, 0, 0, 1], 0));
    let server = tokio::spawn(server);
    let mut tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
    tcp.write_all(b"POST /api/v1/transcribe HTTP/1.1\r\nHost: localhost\r\nContent-Type: audio/wav\r\nContent-Length: 8\r\n\r\nx").await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while budget.available_permits() != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let request = || {
        warp::test::request()
            .method("POST")
            .path("/api/v1/transcribe")
            .header("content-type", "audio/wav")
    };
    assert_eq!(request().body("x").reply(&routes).await.status(), 429);
    assert_eq!(request().reply(&routes).await.status(), 411);
    let mut response = String::new();
    tokio::time::timeout(Duration::from_secs(3), tcp.read_to_string(&mut response))
        .await
        .unwrap()
        .unwrap();
    assert!(response.starts_with("HTTP/1.1 408"));
    assert_eq!(budget.available_permits(), 8);
    assert_eq!(request().body("x").reply(&routes).await.status(), 200);
    server.abort();
}
