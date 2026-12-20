use super::support::*;

#[tokio::test]
async fn test_concurrent_transcribe_requests_serialize() {
    let context = Arc::new(DelayedMockContext::new(100));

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
    sleep(Duration::from_millis(50)).await;

    let client = reqwest::Client::new();
    let transcribe_url = format!("http://{}/api/v1/transcribe", addr);
    let audio_data = b"audio".to_vec();

    let req1 = {
        let client = client.clone();
        let url = transcribe_url.clone();
        let audio_data = audio_data.clone();
        tokio::spawn(async move {
            client
                .post(&url)
                .header("Content-Type", "audio/wav")
                .body(audio_data)
                .timeout(Duration::from_secs(10))
                .send()
                .await
        })
    };
    let req2 = {
        let client = client.clone();
        let url = transcribe_url.clone();
        let audio_data = audio_data.clone();
        tokio::spawn(async move {
            client
                .post(&url)
                .header("Content-Type", "audio/wav")
                .body(audio_data)
                .timeout(Duration::from_secs(10))
                .send()
                .await
        })
    };

    let (result1, result2) = tokio::join!(req1, req2);

    assert!(result1
        .expect("task 1 panicked")
        .expect("request 1 failed")
        .status()
        .is_success());
    assert!(result2
        .expect("task 2 panicked")
        .expect("request 2 failed")
        .status()
        .is_success());
    let ctx = context;
    assert_eq!(
        ctx.max_concurrent_transcriptions(),
        1,
        "Only one transcription should run at a time"
    );

    let _ = shutdown_tx.send(());
    let _ = tokio::time::timeout(Duration::from_secs(5), server_handle).await;
}

#[tokio::test]
async fn test_transcription_guard_is_shared_across_route_instances() {
    let context = Arc::new(DelayedMockContext::new(100));
    let guard = Arc::new(Semaphore::new(1));
    let routes_a = create_routes(context.clone(), guard.clone(), test_client_activity());
    let routes_b = create_routes(context.clone(), guard, test_client_activity());

    let req_a = tokio::spawn(async move {
        warp::test::request()
            .method("POST")
            .path("/api/v1/transcribe")
            .header("Content-Type", "audio/wav")
            .body(b"audio-a")
            .reply(&routes_a)
            .await
    });
    let req_b = tokio::spawn(async move {
        warp::test::request()
            .method("POST")
            .path("/api/v1/transcribe")
            .header("Content-Type", "audio/wav")
            .body(b"audio-b")
            .reply(&routes_b)
            .await
    });

    let (response_a, response_b) = tokio::join!(req_a, req_b);

    assert_eq!(response_a.expect("request A panicked").status(), 200);
    assert_eq!(response_b.expect("request B panicked").status(), 200);
    assert_eq!(context.max_concurrent_transcriptions(), 1);
}

#[tokio::test]
async fn test_graceful_shutdown_drains_in_flight_transcription() {
    let (context, started, release_tx) = GatedMockContext::new();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
    let routes = create_routes(
        Arc::new(context),
        test_transcription_guard(),
        test_client_activity(),
    );
    let (addr, server) =
        warp::serve(routes).bind_with_graceful_shutdown(([127, 0, 0, 1], 0), async {
            let _ = shutdown_rx.await;
        });
    tokio::pin!(server);

    let client = reqwest::Client::new();
    let transcribe_url = format!("http://{}/api/v1/transcribe", addr);
    let request = tokio::spawn(async move {
        client
            .post(&transcribe_url)
            .header("Content-Type", "audio/wav")
            .body(b"audio".to_vec())
            .timeout(Duration::from_secs(5))
            .send()
            .await
    });

    tokio::select! {
        started = tokio::time::timeout(Duration::from_secs(5), started.notified()) => {
            started.expect("transcription should start before shutdown");
        }
        () = &mut server => panic!("server stopped before shutdown"),
    }

    shutdown_tx
        .send(())
        .expect("server should still be running");
    assert!(
        futures_util::poll!(&mut server).is_pending(),
        "server future resolved before in-flight transcription drained"
    );

    drop(release_tx);
    let (response, shutdown) = tokio::join!(
        request,
        tokio::time::timeout(Duration::from_secs(5), server),
    );
    let response = response
        .expect("request task panicked")
        .expect("request failed");
    assert_eq!(response.status(), 200);
    shutdown.expect("server should finish after in-flight request drains");
}

// ============================================================================
// Rapid Sequential Requests Tests (Issue #2)
// ============================================================================

/// Test that multiple rapid requests all complete successfully
/// Verifies request queuing behavior under load
#[tokio::test]
async fn test_rapid_sequential_requests_all_complete() {
    // Create context with small delay to simulate work
    let context = Arc::new(DelayedMockContext::new(10));

    // Start server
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
    sleep(Duration::from_millis(50)).await;

    let client = reqwest::Client::new();
    let transcribe_url = format!("http://{}/api/v1/transcribe", addr);
    let num_requests = 5;

    // Send rapid sequential requests
    let mut handles = Vec::new();
    for i in 0..num_requests {
        let client = client.clone();
        let url = transcribe_url.clone();
        let audio_data = format!("audio-data-{}", i).into_bytes();

        handles.push(tokio::spawn(async move {
            client
                .post(&url)
                .header("Content-Type", "audio/wav")
                .body(audio_data)
                .timeout(Duration::from_secs(10))
                .send()
                .await
        }));
    }

    // Wait for all requests to complete
    let mut success_count = 0;
    for handle in handles {
        let result = handle.await.expect("Task panicked");
        match result {
            Ok(response) if response.status().is_success() => {
                success_count += 1;
            }
            Ok(response) => {
                panic!("Request failed with status: {}", response.status());
            }
            Err(e) => {
                panic!("Request error: {}", e);
            }
        }
    }

    assert_eq!(
        success_count, num_requests,
        "All {} requests should complete successfully",
        num_requests
    );

    // Verify request counter
    let ctx = context;
    assert_eq!(
        ctx.request_counter.load(Ordering::SeqCst),
        num_requests as u32,
        "Request counter should match number of requests"
    );
    drop(ctx);

    // Shutdown
    let _ = shutdown_tx.send(());
    let _ = tokio::time::timeout(Duration::from_secs(5), server_handle).await;
}

/// Test that responses contain correct data for each request
/// Verifies no data corruption or mixing between requests
#[tokio::test]
async fn test_rapid_requests_return_correct_responses() {
    let context = Arc::new(DelayedMockContext::new(5));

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
    sleep(Duration::from_millis(50)).await;

    let client = reqwest::Client::new();
    let transcribe_url = format!("http://{}/api/v1/transcribe", addr);

    // Send requests with different audio data sizes
    let audio_sizes = [100, 200, 300, 400, 500];
    let mut handles = Vec::new();

    for size in audio_sizes {
        let client = client.clone();
        let url = transcribe_url.clone();
        let audio_data = vec![0u8; size];

        handles.push(tokio::spawn(async move {
            let response = client
                .post(&url)
                .header("Content-Type", "audio/wav")
                .body(audio_data.clone())
                .timeout(Duration::from_secs(10))
                .send()
                .await
                .expect("Request failed");

            let json: serde_json::Value = response.json().await.expect("Failed to parse JSON");
            (size, json)
        }));
    }

    // Collect and verify responses
    let mut responses: Vec<(usize, serde_json::Value)> = Vec::new();
    for handle in handles {
        let (size, json) = handle.await.expect("Task panicked");
        responses.push((size, json));
    }

    // Verify each response contains expected data
    for (size, json) in &responses {
        let text = json["text"].as_str().expect("Missing text field");
        assert!(
            text.contains(&format!("len-{}", size)),
            "Response should contain audio size: expected len-{}, got {}",
            size,
            text
        );
    }

    // Verify we got unique request numbers (no duplicates)
    let request_nums: Vec<&str> = responses
        .iter()
        .filter_map(|(_, json)| json["text"].as_str())
        .filter_map(|text| text.split('-').nth(1))
        .collect();
    let unique_nums: std::collections::HashSet<_> = request_nums.iter().collect();
    assert_eq!(
        request_nums.len(),
        unique_nums.len(),
        "All request numbers should be unique (no duplicates)"
    );

    let _ = shutdown_tx.send(());
    let _ = tokio::time::timeout(Duration::from_secs(5), server_handle).await;
}

/// Test that an error in one request doesn't affect subsequent requests
/// Verifies error isolation and server resilience
#[tokio::test]
async fn test_error_in_one_request_doesnt_affect_others() {
    // Fail on request 2 and 4
    let context = Arc::new(FailingMockContext::new(vec![2, 4]));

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
    sleep(Duration::from_millis(50)).await;

    let client = reqwest::Client::new();
    let transcribe_url = format!("http://{}/api/v1/transcribe", addr);

    // Send 5 sequential requests (2 and 4 will fail)
    let mut results = Vec::new();
    for i in 1..=5 {
        let response = client
            .post(&transcribe_url)
            .header("Content-Type", "audio/wav")
            .body(format!("audio-{}", i))
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .expect("Request failed to send");

        results.push((i, response.status().is_success()));
    }

    // Verify expected results
    assert!(results[0].1, "Request 1 should succeed");
    assert!(!results[1].1, "Request 2 should fail");
    assert!(results[2].1, "Request 3 should succeed (after failure)");
    assert!(!results[3].1, "Request 4 should fail");
    assert!(results[4].1, "Request 5 should succeed (after failure)");

    let _ = shutdown_tx.send(());
    let _ = tokio::time::timeout(Duration::from_secs(5), server_handle).await;
}

/// Test high load with many concurrent requests
/// Verifies server stability and no data corruption under stress
#[tokio::test]
async fn test_high_load_no_data_corruption() {
    let context = Arc::new(DelayedMockContext::new(2));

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
    sleep(Duration::from_millis(50)).await;

    let client = reqwest::Client::new();
    let transcribe_url = format!("http://{}/api/v1/transcribe", addr);
    let num_requests = 20;

    // Send many concurrent requests
    let mut handles = Vec::new();
    for i in 0..num_requests {
        let client = client.clone();
        let url = transcribe_url.clone();
        // Each request has unique size for identification
        let audio_data = vec![i as u8; (i + 1) * 10];

        handles.push(tokio::spawn(async move {
            client
                .post(&url)
                .header("Content-Type", "audio/wav")
                .body(audio_data)
                .timeout(Duration::from_secs(30))
                .send()
                .await
        }));
    }

    // Wait for all to complete
    let mut success_count = 0;
    let mut response_texts = Vec::new();
    for handle in handles {
        match handle.await {
            Ok(Ok(response)) if response.status().is_success() => {
                success_count += 1;
                if let Ok(json) = response.json::<serde_json::Value>().await {
                    if let Some(text) = json["text"].as_str() {
                        response_texts.push(text.to_string());
                    }
                }
            }
            Ok(Ok(response)) => {
                panic!("Request failed with status: {}", response.status());
            }
            Ok(Err(e)) => {
                panic!("Request error: {}", e);
            }
            Err(e) => {
                panic!("Task panicked: {}", e);
            }
        }
    }

    assert_eq!(
        success_count, num_requests,
        "All {} requests should succeed under high load",
        num_requests
    );

    // Verify no duplicate request numbers (would indicate corruption)
    let request_nums: Vec<&str> = response_texts
        .iter()
        .filter_map(|text| text.split('-').nth(1))
        .collect();
    let unique_nums: std::collections::HashSet<_> = request_nums.iter().collect();
    assert_eq!(
        request_nums.len(),
        unique_nums.len(),
        "No duplicate request numbers should exist"
    );

    // Verify request counter matches
    let ctx = context;
    assert_eq!(
        ctx.request_counter.load(Ordering::SeqCst),
        num_requests as u32,
        "Total processed requests should match sent requests"
    );

    let _ = shutdown_tx.send(());
    let _ = tokio::time::timeout(Duration::from_secs(5), server_handle).await;
}

/// Test that requests are queued, not rejected, when server is busy
/// Verifies that no requests are dropped due to concurrent load
#[tokio::test]
async fn test_requests_queued_not_rejected() {
    // Use longer delay to ensure requests overlap
    let context = Arc::new(DelayedMockContext::new(50));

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
    sleep(Duration::from_millis(50)).await;

    let client = reqwest::Client::new();
    let transcribe_url = format!("http://{}/api/v1/transcribe", addr);
    let num_requests = 3;

    // Send all requests nearly simultaneously
    let mut handles = Vec::new();
    for i in 0..num_requests {
        let client = client.clone();
        let url = transcribe_url.clone();
        let audio_data = format!("audio-{}", i).into_bytes();

        handles.push(tokio::spawn(async move {
            client
                .post(&url)
                .header("Content-Type", "audio/wav")
                .body(audio_data)
                .timeout(Duration::from_secs(30))
                .send()
                .await
        }));
    }

    // Collect results
    let mut all_success = true;
    for handle in handles {
        let result = handle.await.expect("Task panicked");
        match result {
            Ok(response) if response.status().is_success() => {}
            Ok(response) => {
                eprintln!("Request failed with status: {}", response.status());
                all_success = false;
            }
            Err(e) => {
                eprintln!("Request error: {}", e);
                all_success = false;
            }
        }
    }

    assert!(all_success, "All requests should succeed (none rejected)");

    // Verify all requests were processed
    let ctx = context;
    assert_eq!(
        ctx.request_counter.load(Ordering::SeqCst),
        num_requests as u32,
        "All requests should be processed (none dropped)"
    );
    assert_eq!(ctx.max_concurrent_transcriptions(), 1);

    let _ = shutdown_tx.send(());
    let _ = tokio::time::timeout(Duration::from_secs(5), server_handle).await;
}
