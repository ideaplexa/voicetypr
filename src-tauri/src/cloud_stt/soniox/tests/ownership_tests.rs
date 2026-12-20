use super::super::base_url;
use super::super::cleanup::*;
use super::super::ownership::*;
use super::super::storage::*;
use super::super::transcribe::*;
use super::support::*;
use crate::cloud_stt::common;
use std::path::Path;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn slow_old_key_listing_does_not_block_new_key_flow_or_alias_active_ids() {
    use std::sync::atomic::Ordering;
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    let client = common::http_client();
    let old_owner = ActiveJobGuard::register("same-file", "old-key");
    attach_transcription("same-file", "same-job", "old-key");
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions"))
        .and(wiremock::matchers::header(
            "authorization",
            "Bearer old-key",
        ))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"transcriptions":[]}))
                .set_delay(std::time::Duration::from_secs(2)),
        )
        .expect(1)
        .mount(&server)
        .await;
    spawn_auto_cleanup_with_deadline(
        client.clone(),
        "old-key".to_string(),
        std::time::Duration::from_millis(700),
    );
    tokio::time::timeout(std::time::Duration::from_millis(300), async {
        while server.received_requests().await.unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(cleanup_coordinator("old-key")
        .listing_gate
        .try_read()
        .is_err());
    Mock::given(method("POST"))
        .and(path("/v1/files"))
        .respond_with(
            ResponseTemplate::new(201).set_body_json(serde_json::json!({"id":"same-file"})),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/transcriptions"))
        .respond_with(
            ResponseTemplate::new(201).set_body_json(serde_json::json!({"id":"same-job"})),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions/same-job"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"status":"completed"})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions/same-job/transcript"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"text":"new key works"})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions"))
        .and(wiremock::matchers::header(
            "authorization",
            "Bearer new-key",
        ))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"transcriptions":[]})),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(wiremock::matchers::header(
            "authorization",
            "Bearer new-key",
        ))
        .respond_with(ResponseTemplate::new(204))
        .expect(2)
        .mount(&server)
        .await;
    let result = tokio::time::timeout(
        std::time::Duration::from_millis(300),
        attempt_typed_once(
            &client,
            "new-key",
            "stt-async-v6",
            Path::new("audio.wav"),
            b"audio",
            None,
            None,
        ),
    )
    .await
    .expect("old key listing blocked a new key upload/create")
    .unwrap();
    assert_eq!(result, "new key works");
    tokio::time::timeout(std::time::Duration::from_millis(300), async {
        while !active_file_ids("new-key").is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(active_file_ids("old-key").contains("same-file"));
    assert!(active_transcription_ids("old-key").contains("same-job"));
    drop(old_owner);
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while cleanup_coordinator("old-key")
            .running
            .load(Ordering::SeqCst)
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    server.verify().await;
}
#[tokio::test]
async fn ambiguous_create_transport_server_and_cancellation_never_retry_or_delete_upload() {
    for diarized in [false, true] {
        for failure in ["timeout", "server", "cancel"] {
            let server = MockServer::start().await;
            let _guard = BaseOverrideGuard::install(&server).await;
            Mock::given(method("POST"))
                .and(path("/v1/files"))
                .respond_with(
                    ResponseTemplate::new(201)
                        .set_body_json(serde_json::json!({"id":"uncertain-file"})),
                )
                .mount(&server)
                .await;
            let creates = std::sync::atomic::AtomicUsize::new(0);
            Mock::given(method("POST"))
                .and(path("/v1/transcriptions"))
                .respond_with(move |_: &wiremock::Request| {
                    let attempt = creates.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if attempt > 0 {
                        // A blind retry would receive a known ID, hiding
                        // the first accepted job. No second POST is safe.
                        return ResponseTemplate::new(201)
                            .set_body_json(serde_json::json!({"id":"retry-job"}));
                    }
                    if failure == "server" {
                        ResponseTemplate::new(503)
                    } else {
                        ResponseTemplate::new(201)
                            .set_body_json(serde_json::json!({"id":"accepted-job"}))
                            .set_delay(std::time::Duration::from_secs(1))
                    }
                })
                .expect(1)
                .mount(&server)
                .await;
            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_millis(if failure == "timeout" {
                    250
                } else {
                    3000
                }))
                .build()
                .unwrap();
            let outcome = tokio::time::timeout(
                std::time::Duration::from_millis(if failure == "cancel" { 250 } else { 3000 }),
                async {
                    if diarized {
                        attempt_diarized_once(
                            &client,
                            "k",
                            "stt-async-v6",
                            Path::new("audio.wav"),
                            b"audio",
                            None,
                            None,
                        )
                        .await
                        .map(|r| r.text)
                    } else {
                        attempt_typed_once(
                            &client,
                            "k",
                            "stt-async-v6",
                            Path::new("audio.wav"),
                            b"audio",
                            None,
                            None,
                        )
                        .await
                    }
                },
            )
            .await;
            if failure == "cancel" {
                assert!(outcome.is_err());
            } else {
                let err = outcome.unwrap().unwrap_err();
                assert!(matches!(
                    (failure, err),
                    ("timeout", common::SttError::Timeout) | ("server", common::SttError::Server)
                ));
            }
            wait_for_cleanup().await;
            assert!(is_ambiguous_upload("k", "uncertain-file"));
            assert!(!is_owned("k", "files", "uncertain-file"));
            server.verify().await;
            assert!(server
                .received_requests()
                .await
                .unwrap()
                .iter()
                .all(|r| r.method.as_str() != "DELETE"));
            Mock::given(method("GET"))
                .and(path("/v1/transcriptions"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(serde_json::json!({"transcriptions":[]})),
                )
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/v1/files"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(serde_json::json!({"files":[{"id":"uncertain-file"}]})),
                )
                .mount(&server)
                .await;
            let cleanup = drain_stored_records(&client, "k", None).await.unwrap();
            assert_eq!(cleanup.deleted_files, 0);
            assert!(server
                .received_requests()
                .await
                .unwrap()
                .iter()
                .all(|r| r.method.as_str() != "DELETE"));
        }
    }
}
#[tokio::test]
async fn definitive_create_auth_and_quota_rejections_still_clean_orphans_in_both_flows() {
    for diarized in [false, true] {
        for status in [401, 429] {
            let server = MockServer::start().await;
            let _guard = BaseOverrideGuard::install(&server).await;
            mount_empty_reference_listing(&server).await;
            Mock::given(method("POST"))
                .and(path("/v1/files"))
                .respond_with(
                    ResponseTemplate::new(201)
                        .set_body_json(serde_json::json!({"id":"rejected-file"})),
                )
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path("/v1/transcriptions"))
                .respond_with(ResponseTemplate::new(status).set_body_json(limit_exceeded_body()))
                .expect(1)
                .mount(&server)
                .await;
            Mock::given(method("DELETE"))
                .and(path("/v1/files/rejected-file"))
                .respond_with(ResponseTemplate::new(204))
                .expect(1)
                .mount(&server)
                .await;
            let client = common::http_client();
            let result = if diarized {
                attempt_diarized_once(
                    &client,
                    "k",
                    "stt-async-v6",
                    Path::new("audio.wav"),
                    b"audio",
                    None,
                    None,
                )
                .await
                .map(|r| r.text)
            } else {
                attempt_typed_once(
                    &client,
                    "k",
                    "stt-async-v6",
                    Path::new("audio.wav"),
                    b"audio",
                    None,
                    None,
                )
                .await
            };
            assert!(matches!(
                (status, result),
                (401, Err(common::SttError::Auth))
                    | (429, Err(common::SttError::LimitExceeded { .. }))
            ));
            wait_for_cleanup().await;
            assert!(!is_ambiguous_upload("k", "rejected-file"));
            server.verify().await;
        }
    }
}
#[tokio::test]
async fn definitive_create_throttle_retries_once_without_losing_cleanup_ownership() {
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    let creates = std::sync::atomic::AtomicUsize::new(0);
    Mock::given(method("POST"))
        .and(path("/v1/transcriptions"))
        .respond_with(move |_: &wiremock::Request| {
            if creates.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                ResponseTemplate::new(429).set_body_json(serde_json::json!({
                    "error_type":"limit_exceeded", "message":"Requests per minute limit exceeded"
                }))
            } else {
                ResponseTemplate::new(201).set_body_json(serde_json::json!({"id":"accepted"}))
            }
        })
        .expect(2)
        .mount(&server)
        .await;
    let owner = ActiveJobGuard::register("throttled-file", "k");
    let payload = build_create_payload("stt-async-v6", "throttled-file", None, None, false);
    let id = create_transcription(&common::http_client(), "k", "throttled-file", &payload)
        .await
        .unwrap();
    assert_eq!(id, "accepted");
    assert!(!is_ambiguous_upload("k", "throttled-file"));
    assert!(is_owned("k", "files", "throttled-file"));
    assert!(is_owned("k", "transcriptions", "accepted"));
    drop(owner);
    server.verify().await;
}
#[tokio::test]
async fn accepted_create_without_usable_id_preserves_upload_in_both_flows_and_later_drains() {
    for diarized in [false, true] {
        for body in ["not-json", r#"{"status":"queued"}"#, r#"{"id":""}"#] {
            let server = MockServer::start().await;
            let _guard = BaseOverrideGuard::install(&server).await;
            Mock::given(method("POST"))
                .and(path("/v1/files"))
                .respond_with(
                    ResponseTemplate::new(201)
                        .set_body_json(serde_json::json!({"id":"ambiguous-file"})),
                )
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path("/v1/transcriptions"))
                .respond_with(ResponseTemplate::new(201).set_body_string(body))
                .mount(&server)
                .await;
            let client = common::http_client();
            let result = if diarized {
                attempt_diarized_once(
                    &client,
                    "k",
                    "stt-async-v6",
                    Path::new("audio.wav"),
                    b"audio",
                    None,
                    None,
                )
                .await
                .map(|r| r.text)
            } else {
                attempt_typed_once(
                    &client,
                    "k",
                    "stt-async-v6",
                    Path::new("audio.wav"),
                    b"audio",
                    None,
                    None,
                )
                .await
            };
            assert!(matches!(result, Err(common::SttError::BadResponse)));
            wait_for_cleanup().await;
            assert!(is_ambiguous_upload("k", "ambiguous-file"));
            assert!(!is_ambiguous_upload("other-key", "ambiguous-file"));
            assert!(!is_owned("k", "files", "ambiguous-file"));
            assert!(server
                .received_requests()
                .await
                .unwrap()
                .iter()
                .all(|r| r.method.as_str() != "DELETE"));
            // Missing job, complete unknown job, and incomplete metadata
            // must all preserve the upload after its active guard ends.
            for records in [
                serde_json::json!([]),
                serde_json::json!([
                    {"id":"accepted-server-job", "file_id":"ambiguous-file"}
                ]),
                serde_json::json!([{"id":"accepted-server-job"}]),
            ] {
                server.reset().await;
                Mock::given(method("GET"))
                    .and(path("/v1/transcriptions"))
                    .respond_with(
                        ResponseTemplate::new(200)
                            .set_body_json(serde_json::json!({"transcriptions":records})),
                    )
                    .mount(&server)
                    .await;
                Mock::given(method("GET"))
                    .and(path("/v1/files"))
                    .respond_with(
                        ResponseTemplate::new(200)
                            .set_body_json(serde_json::json!({"files":[{"id":"ambiguous-file"}]})),
                    )
                    .mount(&server)
                    .await;
                let cleanup = drain_stored_records(&client, "k", None).await.unwrap();
                assert_eq!(cleanup.deleted_files, 0);
                assert_eq!(cleanup.deleted_transcriptions, 0);
                assert!(server
                    .received_requests()
                    .await
                    .unwrap()
                    .iter()
                    .all(|r| r.method.as_str() != "DELETE"));
            }
        }
    }
}
#[tokio::test]
async fn overlapping_keys_start_independent_drains_and_only_own_progress_wakes_waiters() {
    use std::sync::atomic::Ordering;
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    let client = common::http_client();
    for (key, tid, delay) in [("old-key", "old-job", 300), ("new-key", "new-job", 1500)] {
        remember_owned(key, "transcriptions", tid);
        Mock::given(method("GET"))
            .and(path("/v1/transcriptions"))
            .and(wiremock::matchers::header(
                "authorization",
                format!("Bearer {key}"),
            ))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({"transcriptions":[{"id":tid,"file_id":null}]}),
                ),
            )
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path(format!("/v1/transcriptions/{tid}")))
            .and(wiremock::matchers::header(
                "authorization",
                format!("Bearer {key}"),
            ))
            .respond_with(
                ResponseTemplate::new(204).set_delay(std::time::Duration::from_millis(delay)),
            )
            .expect(1)
            .mount(&server)
            .await;
    }
    Mock::given(method("GET"))
        .and(path("/v1/files"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"files":[]})))
        .mount(&server)
        .await;
    let (new_files, new_records) = auto_cleanup_progress_baselines("new-key");
    spawn_auto_cleanup(client.clone(), "old-key".to_string());
    spawn_auto_cleanup(client.clone(), "new-key".to_string());
    // A duplicate within one key is suppressed, not the other key.
    spawn_auto_cleanup(client, "new-key".to_string());
    assert!(cleanup_coordinator("old-key")
        .running
        .load(Ordering::SeqCst));
    assert!(cleanup_coordinator("new-key")
        .running
        .load(Ordering::SeqCst));
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(800),
            wait_for_cleanup_progress(
                "new-key",
                false,
                new_files,
                new_records,
                std::time::Duration::from_secs(4)
            )
        )
        .await
        .is_err(),
        "old key completion or freed capacity must not wake new key"
    );
    assert!(
        cleanup_coordinator("old-key")
            .records_freed
            .load(Ordering::SeqCst)
            > 0
    );
    assert_eq!(
        auto_cleanup_progress_baselines("new-key"),
        (new_files, new_records)
    );
    wait_for_cleanup_progress(
        "new-key",
        false,
        new_files,
        new_records,
        std::time::Duration::from_secs(4),
    )
    .await;
    assert_eq!(
        auto_cleanup_progress_baselines("new-key"),
        (new_files, new_records + 1)
    );
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while cleanup_coordinator("new-key")
            .running
            .load(Ordering::SeqCst)
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    server.verify().await;
}
#[tokio::test]
async fn file_waiter_requires_same_scope_file_capacity() {
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    let (files, records) = auto_cleanup_progress_baselines("new-key");
    let _running = CleanupRunningGuard::acquire(cleanup_coordinator("new-key")).unwrap();
    bump_auto_cleanup_progress("old-key");
    bump_record_freed_progress("new-key");
    assert!(tokio::time::timeout(
        std::time::Duration::from_millis(300),
        wait_for_cleanup_progress(
            "new-key",
            true,
            files,
            records,
            std::time::Duration::from_secs(2)
        )
    )
    .await
    .is_err());
    bump_auto_cleanup_progress("new-key");
    tokio::time::timeout(
        std::time::Duration::from_millis(100),
        wait_for_cleanup_progress(
            "new-key",
            true,
            files,
            records,
            std::time::Duration::from_secs(2),
        ),
    )
    .await
    .unwrap();
}
#[tokio::test]
async fn drain_preserves_unknown_and_other_key_records_and_shared_files() {
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    let client = common::http_client();
    remember_owned("k", "transcriptions", "owned");
    remember_owned("other-key", "transcriptions", "other-client");
    remember_owned("other-key", "files", "other-file");
    remember_owned("k", "files", "orphan");
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "transcriptions": [
                {"id":"owned", "file_id":"shared-unknown"},
                {"id":"other-client", "file_id":"other-file"},
                {"id":"unknown", "file_id":"unknown-file"}
            ]
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/files"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "files": [{"id":"shared-unknown"}, {"id":"other-file"},
                      {"id":"unknown-file"}, {"id":"orphan"}]
        })))
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .respond_with(ResponseTemplate::new(204))
        .mount(&server)
        .await;
    let progress = std::sync::Mutex::new(Vec::new());
    let report = |done, total| progress.lock().unwrap().push((done, total));
    let result = drain_stored_records(&client, "k", Some(&report))
        .await
        .unwrap();
    {
        let updates = progress.lock().unwrap();
        assert_eq!(updates.last(), Some(&(7, 7)));
        assert!(updates
            .windows(2)
            .all(|pair| pair[0].0 <= pair[1].0 && pair[0].1 <= pair[1].1));
    }
    assert_eq!(result.deleted_transcriptions, 1);
    assert_eq!(result.deleted_files, 1);
    assert_eq!(result.skipped_unknown, 5);
    let deletes: Vec<_> = server
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.method.as_str() == "DELETE")
        .map(|r| r.url.path().to_string())
        .collect();
    assert_eq!(deletes, ["/v1/transcriptions/owned", "/v1/files/orphan"]);
    assert!(!is_owned("k", "files", "orphan"));
    assert!(!is_owned("k", "transcriptions", "owned"));
}
#[tokio::test]
async fn failed_deletion_retains_ownership_and_not_found_forgets_it() {
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    remember_owned("k", "files", "retry");
    let client = common::http_client();
    let url = format!("{}/files/retry", base_url());
    Mock::given(method("DELETE"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    assert!(delete_one(&client, "k", &url).await.is_err());
    assert!(is_owned("k", "files", "retry"));
    server.reset().await;
    Mock::given(method("DELETE"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    assert!(matches!(
        delete_one(&client, "k", &url).await,
        Ok(DeleteOutcome::AlreadyGone)
    ));
    assert!(!is_owned("k", "files", "retry"));
}
#[tokio::test]
async fn active_file_protection_ends_when_guard_drops() {
    // Cancellation contract: dropping the flow's guard releases the
    // protection immediately, so the NEXT drain reaps the leftover
    // upload (cleanup ownership returns to the backlog drain).
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    // Explicit provenance for fixtures representing this client's prior uploads.
    remember_owned("k", "files", "f-guard");
    let client = common::http_client();

    Mock::given(method("GET"))
        .and(path("/v1/transcriptions"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "transcriptions": [] })),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/files"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({ "files": [ { "id": "f-guard" } ] })),
        )
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/files/f-guard"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    let active = ActiveJobGuard::register("f-guard", "k");
    let first = drain_stored_records(&client, "k", None).await.unwrap();
    assert_eq!(first.deleted_files, 0);
    assert_eq!(first.skipped_active, 1);

    drop(active);
    let second = drain_stored_records(&client, "k", None).await.unwrap();
    assert_eq!(second.deleted_files, 1);
    assert_eq!(second.skipped_active, 0);

    server.verify().await;
}
#[tokio::test]
async fn drain_listings_wait_out_in_flight_upload_registration() {
    // Delayed-visibility regression: a file becomes server-side
    // list-visible during the upload POST, BEFORE the response
    // delivers the id and the flow can register it. While an
    // upload window (gate read guard) is open, a drain must not
    // list — otherwise it could see the file unregistered, delete
    // it, and fail the job with `file_not_found`.
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    // Explicit provenance for fixtures representing this client's prior uploads.
    remember_owned("k", "files", "f1");
    let client = common::http_client();

    Mock::given(method("GET"))
        .and(path("/v1/transcriptions"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "transcriptions": [] })),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/files"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({ "files": [ { "id": "f1" } ] })),
        )
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/files/f1"))
        .respond_with(ResponseTemplate::new(204))
        .mount(&server)
        .await;

    // Simulate the upload window: gate read guard held, response
    // not yet processed, nothing registered.
    let coordinator = cleanup_coordinator("k");
    let _upload_window = coordinator.listing_gate.read().await;
    let drain_client = client.clone();
    let drain = tokio::spawn(async move { drain_stored_records(&drain_client, "k", None).await });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    // The drain must still be parked on the gate: no listing
    // request has been issued while the id was unregistered.
    let listings_so_far = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.method.as_str() == "GET" && r.url.path() == "/v1/files")
        .count();
    assert_eq!(
        listings_so_far, 0,
        "drain listed files while an upload was still unregistered"
    );

    // The upload response lands and the flow registers the id —
    // exactly what attempt_typed_once does before dropping the
    // gate. Only then may the drain proceed.
    let _registered = ActiveJobGuard::register("f1", "k");
    drop(_upload_window);

    let result = drain.await.unwrap().unwrap();
    assert_eq!(result.skipped_active, 1, "registered upload must survive");
    assert_eq!(result.deleted_files, 0);
}
#[tokio::test]
async fn drain_pass_one_never_deletes_app_owned_jobs() {
    // A queued or completed-but-not-yet-extracted transcription of
    // an in-flight flow can be deleted server-side — pass 1 must
    // skip app-owned records entirely and keep their file
    // protected in pass 2.
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    // Explicit provenance for fixtures representing this client's prior uploads.
    remember_owned("k", "transcriptions", "t-app");
    remember_owned("k", "files", "f-app");
    let client = common::http_client();

    Mock::given(method("GET"))
        .and(path("/v1/transcriptions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "transcriptions": [
                { "id": "t-app", "status": "queued", "file_id": "f-app" }
            ]
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/files"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({ "files": [ { "id": "f-app" } ] })),
        )
        .mount(&server)
        .await;

    let _owner = ActiveJobGuard::register("f-app", "k");
    attach_transcription("f-app", "t-app", "k");

    let result = drain_stored_records(&client, "k", None).await.unwrap();
    assert_eq!(result.skipped_active_jobs, 1);
    assert_eq!(result.skipped_active, 1);
    assert_eq!(result.deleted_transcriptions, 0);
    assert_eq!(result.deleted_files, 0);

    let deletes: Vec<String> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.method.as_str() == "DELETE")
        .map(|r| r.url.path().to_string())
        .collect();
    assert!(
        deletes.is_empty(),
        "app-owned records must not be drained: {deletes:?}"
    );
}
