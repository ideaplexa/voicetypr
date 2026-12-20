use super::*;

#[tokio::test]
#[serial_test::serial(analytics_runtime)]
async fn sdk_batch_enrichment_and_revocation_use_real_worker() {
    use wiremock::{matchers::method, Mock, MockServer, ResponseTemplate};
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let host = server.uri();
    let enriched = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed = enriched.clone();
    tokio::task::spawn_blocking(move || {
        configure_runtime(true, Some(uuid::Uuid::new_v4().to_string()));
        let epoch = consent_epoch().unwrap();
        let mut options = ClientOptionsBuilder::default();
        options
            .api_key("test-token".to_string())
            .host(host)
            .is_server(false)
            .flush_at(100usize)
            .max_batch_size(20usize)
            .flush_interval_ms(60_000u64)
            .max_capture_attempts(1u32)
            .before_send(move |event: Event| {
                for key in SDK_ENRICHMENT_KEYS {
                    assert!(
                        event.properties().contains_key(*key),
                        "missing enrichment {key}"
                    );
                }
                observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Some(event)
            })
            .before_send(scrub_event);
        let client = posthog_rs::client(options.build().unwrap());
        let mut completed = event_with_generation("dictation_completed", epoch);
        insert_event_properties(&mut completed, build_dictation_completed(dictation_facts()));
        client.capture(completed);
        client.capture(event_with_generation("recording.started", epoch));
        client.capture(event_with_generation("onboarding.completed", epoch));
        client.flush();
        // Accepted in the worker queue, then revoked before dispatch.
        client.capture(event_with_generation("recording.started", epoch));
        let mut exception = event_with_generation("$exception", epoch);
        exception.insert_prop("code", "retry_failed").unwrap();
        client.capture(exception);
        revoke_with_flush(|| client.flush());
        assert!(consent_epoch().is_none());
        // A capture that raced revoke/enqueue cannot revive after opt-in.
        configure_runtime(true, Some(uuid::Uuid::new_v4().to_string()));
        client.capture(event_with_generation("recording.started", epoch));
        client.flush();
        client.shutdown();
        configure_runtime(false, None);
    })
    .await
    .unwrap();
    assert_eq!(enriched.load(std::sync::atomic::Ordering::SeqCst), 6);
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1, "revoked events or exceptions escaped");
    let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
    let batch = body["batch"].as_array().unwrap();
    assert_eq!(batch.len(), 3);
    for (event, name) in batch.iter().zip([
        "dictation_completed",
        "recording.started",
        "onboarding.completed",
    ]) {
        assert_eq!(event["event"], name);
        for key in SDK_ENRICHMENT_KEYS {
            assert!(event["properties"].get(*key).is_none());
        }
        assert!(event["properties"]
            .get(INTERNAL_GENERATION_PROPERTY)
            .is_none());
    }
    assert_eq!(batch[0]["properties"]["outcome"], "delivered");
}

#[tokio::test]
#[serial_test::serial(analytics_runtime)]
async fn revocation_waits_for_prepared_batch_and_drops_the_remaining_queue() {
    use wiremock::{matchers::method, Mock, MockServer, ResponseTemplate};
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let host = server.uri();
    tokio::task::spawn_blocking(move || {
        configure_runtime(true, Some(uuid::Uuid::new_v4().to_string()));
        let epoch = consent_epoch().unwrap();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release_rx = std::sync::Mutex::new(release_rx);
        let mut options = ClientOptionsBuilder::default();
        options
            .api_key("test-token".to_string())
            .host(host)
            .is_server(false)
            .flush_at(1usize)
            .max_capture_attempts(1u32)
            .before_send(scrub_event)
            .before_send(move |event: Event| {
                // Pause after the final consent check: this is the SDK's
                // unavoidable prepared-batch window, before HTTP starts.
                entered_tx.send(()).unwrap();
                release_rx
                    .lock()
                    .unwrap()
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap();
                Some(event)
            });
        let client = std::sync::Arc::new(posthog_rs::client(options.build().unwrap()));
        client.capture(event_with_generation("recording.started", epoch));
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let revoking_client = client.clone();
        let (disabled_tx, disabled_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let revocation = std::thread::spawn(move || {
            revoke_with_flush(|| {
                disabled_tx.send(()).unwrap();
                revoking_client.flush();
            });
            done_tx.send(()).unwrap();
        });
        disabled_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert!(
            done_rx
                .recv_timeout(std::time::Duration::from_millis(10))
                .is_err(),
            "revocation returned before the accepted batch drained"
        );
        client.capture(event_with_generation("recording.started", epoch));
        let mut exception = event_with_generation("$exception", epoch);
        exception.insert_prop("code", "retry_failed").unwrap();
        client.capture(exception);
        release_tx.send(()).unwrap();
        revocation.join().unwrap();
        client.shutdown();
        configure_runtime(false, None);
    })
    .await
    .unwrap();
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1, "pending events or retries escaped");
    let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(body["batch"].as_array().unwrap().len(), 1);
}
