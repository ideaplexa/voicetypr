use super::super::cleanup::*;
use super::super::ownership::*;
use super::super::storage::*;
use super::super::{base_url, CLEANUP_ALREADY_RUNNING_MESSAGE, CLEANUP_TIMEOUT_MESSAGE};
use super::support::*;
use crate::cloud_stt::common;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn inline_candidate_rechecks_references_created_after_initial_snapshot() {
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    remember_owned("k", "transcriptions", "own-job");
    remember_owned("k", "files", "shared-file");
    let own_deleted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let deleted_for_listing = own_deleted.clone();
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions"))
        .respond_with(move |_: &wiremock::Request| {
            let id = if deleted_for_listing.load(std::sync::atomic::Ordering::SeqCst) {
                "new-external-job"
            } else {
                "own-job"
            };
            ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"transcriptions":[{"id":id,"file_id":"shared-file"}]}),
            )
        })
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/transcriptions/own-job"))
        .respond_with(move |_: &wiremock::Request| {
            own_deleted.store(true, std::sync::atomic::Ordering::SeqCst);
            ResponseTemplate::new(204)
        })
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/files"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"files":[{"id":"shared-file"}]})),
        )
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/files/shared-file"))
        .respond_with(ResponseTemplate::new(204))
        .expect(0)
        .mount(&server)
        .await;
    let result = drain_stored_records(&common::http_client(), "k", None)
        .await
        .unwrap();
    assert_eq!(result.deleted_transcriptions, 1);
    assert_eq!(result.deleted_files, 0);
    assert!(is_owned("k", "files", "shared-file"));
    server.verify().await;
}
#[tokio::test]
async fn file_pass_candidate_rechecks_references_created_after_its_snapshot() {
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    remember_owned("k", "files", "candidate-file");
    let files_listed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let files_listed_for_transcriptions = files_listed.clone();
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions"))
        .respond_with(move |_: &wiremock::Request| {
            let records =
                if files_listed_for_transcriptions.load(std::sync::atomic::Ordering::SeqCst) {
                    serde_json::json!([{"id":"new-external-job", "file_id":"candidate-file"}])
                } else {
                    serde_json::json!([])
                };
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"transcriptions":records}))
        })
        .expect(3)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/files"))
        .respond_with(move |_: &wiremock::Request| {
            files_listed.store(true, std::sync::atomic::Ordering::SeqCst);
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"files":[{"id":"candidate-file"}]}))
        })
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/files/candidate-file"))
        .respond_with(ResponseTemplate::new(204))
        .expect(0)
        .mount(&server)
        .await;
    let result = drain_stored_records(&common::http_client(), "k", None)
        .await
        .unwrap();
    assert_eq!(result.deleted_files, 0);
    assert_eq!(result.skipped_active, 1);
    assert!(is_owned("k", "files", "candidate-file"));
    server.verify().await;
}
#[tokio::test]
async fn terminal_cleanup_preserves_existing_shared_file_after_delete_or_not_found() {
    for status in [204, 404] {
        let server = MockServer::start().await;
        let _guard = BaseOverrideGuard::install(&server).await;
        let client = common::http_client();
        let owner = ActiveJobGuard::register("shared-file", "k");
        attach_transcription("shared-file", "own-job", "k");
        Mock::given(method("DELETE"))
            .and(path("/v1/transcriptions/own-job"))
            .respond_with(ResponseTemplate::new(status))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1/transcriptions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"transcriptions":[
                    {"id":"other-client-job", "file_id":"shared-file"}
                ]}),
            ))
            .expect(1)
            .mount(&server)
            .await;
        cleanup_stored_records(&client, "k", Some("own-job"), "shared-file").await;
        assert!(is_owned("k", "files", "shared-file"));
        assert!(active_file_ids("k").contains("shared-file"));
        assert!(server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|r| r.url.path() != "/v1/files/shared-file"));
        server.verify().await;
        drop(owner);
        // Once the sibling disappears, the retained upload remains
        // eligible for a normal bounded backlog cleanup.
        server.reset().await;
        mount_empty_reference_listing(&server).await;
        Mock::given(method("GET"))
            .and(path("/v1/files"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"files":[{"id":"shared-file"}]})),
            )
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path("/v1/files/shared-file"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(
            drain_stored_records(&client, "k", None)
                .await
                .unwrap()
                .deleted_files,
            1
        );
        server.verify().await;
    }
}
#[tokio::test]
async fn terminal_reference_lookup_fails_closed_on_missing_metadata_or_http_failure() {
    for response in [
        ResponseTemplate::new(503),
        ResponseTemplate::new(200)
            .set_body_json(serde_json::json!({"transcriptions":[{"id":"unknown-job"}]})),
    ] {
        let server = MockServer::start().await;
        let _guard = BaseOverrideGuard::install(&server).await;
        remember_owned("k", "files", "retained-file");
        Mock::given(method("DELETE"))
            .and(path("/v1/transcriptions/own-job"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1/transcriptions"))
            .respond_with(response)
            .expect(1)
            .mount(&server)
            .await;
        cleanup_stored_records(
            &common::http_client(),
            "k",
            Some("own-job"),
            "retained-file",
        )
        .await;
        assert!(is_owned("k", "files", "retained-file"));
        assert!(server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|r| r.url.path() != "/v1/files/retained-file"));
        server.verify().await;
    }
}
#[tokio::test]
async fn terminal_reference_deadline_releases_gate_and_retains_file() {
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    remember_owned("k", "files", "retained-file");
    Mock::given(method("DELETE"))
        .and(path("/v1/transcriptions/own-job"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"transcriptions":[]}))
                .set_delay(std::time::Duration::from_secs(2)),
        )
        .expect(1)
        .mount(&server)
        .await;
    assert!(cleanup_stored_records_with_deadline(
        &common::http_client(),
        "k",
        Some("own-job"),
        "retained-file",
        std::time::Duration::from_millis(150)
    )
    .await
    .is_err());
    assert!(cleanup_coordinator("k").listing_gate.try_read().is_ok());
    assert!(is_owned("k", "files", "retained-file"));
    assert!(server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .all(|r| r.url.path() != "/v1/files/retained-file"));
    server.verify().await;
}
#[tokio::test]
async fn management_requests_bound_stalled_count_listing_and_delete() {
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .unwrap();
    let timeout = std::time::Duration::from_millis(100);
    Mock::given(method("GET"))
        .and(path("/v1/files/count"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"total":1}))
                .set_delay(std::time::Duration::from_secs(2)),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/files"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"files":[]}))
                .set_delay(std::time::Duration::from_secs(2)),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/files/slow"))
        .respond_with(ResponseTemplate::new(204).set_delay(std::time::Duration::from_secs(2)))
        .expect(1)
        .mount(&server)
        .await;
    let results = tokio::time::timeout(std::time::Duration::from_secs(1), async {
        let count = get_total_with_timeout(&client, "k", "files", timeout).await;
        let list = list_pages_with_timeout::<ListedFile>(&client, "k", "files", timeout).await;
        let delete =
            delete_one_with_timeout(&client, "k", &format!("{}/files/slow", base_url()), timeout)
                .await;
        (count, list, delete)
    })
    .await
    .expect("management must not inherit the long transcription timeout");
    assert!(matches!(results.0, Err(common::SttError::Timeout)));
    assert!(matches!(results.1, Err(common::SttError::Timeout)));
    assert!(results.2.is_err());
    server.verify().await;
}
#[tokio::test]
async fn malformed_storage_counts_do_not_report_empty_storage() {
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    for payload in [
        serde_json::json!({}),
        serde_json::json!({"total":"0"}),
        serde_json::json!({"total":-1}),
        serde_json::json!({"total":1.5}),
    ] {
        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/v1/files/count"))
            .respond_with(ResponseTemplate::new(200).set_body_json(payload))
            .mount(&server)
            .await;
        assert!(matches!(
            get_total(&common::http_client(), "k", "files").await,
            Err(common::SttError::BadResponse)
        ));
    }
}
#[tokio::test]
async fn manual_cleanup_excludes_same_scope_but_not_other_accounts() {
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    let client = common::http_client();
    let first_manual = try_acquire_cleanup("k").expect("first manual cleanup starts");

    let busy =
        run_manual_cleanup_with_deadline(&client, "k", None, std::time::Duration::from_secs(1))
            .await
            .unwrap_err();
    assert_eq!(busy, CLEANUP_ALREADY_RUNNING_MESSAGE);
    assert!(
        try_acquire_cleanup("k").is_none(),
        "automatic cleanup must use the same occupied coordinator"
    );
    let other_account = try_acquire_cleanup("other-key").expect("different API key stays isolated");

    drop(other_account);
    drop(first_manual);
    assert!(
        try_acquire_cleanup("k").is_some(),
        "successful guard drop must allow retry"
    );
}
#[tokio::test]
async fn manual_cleanup_error_releases_running_guard() {
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&server)
        .await;

    let result = run_manual_cleanup_with_deadline(
        &common::http_client(),
        "k",
        None,
        std::time::Duration::from_secs(1),
    )
    .await;
    assert!(result.is_err());
    assert!(
        try_acquire_cleanup("k").is_some(),
        "error path must allow retry"
    );
    server.verify().await;
}
#[tokio::test]
async fn cleanup_deadline_reports_possible_partial_work_and_can_be_retried() {
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    let client = common::http_client();
    remember_owned("k", "transcriptions", "fast");
    remember_owned("k", "transcriptions", "slow");
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            serde_json::json!({"transcriptions":[
                {"id":"fast", "file_id":null}, {"id":"slow", "file_id":null}
            ]}),
        ))
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/transcriptions/fast"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/transcriptions/slow"))
        .respond_with(ResponseTemplate::new(204).set_delay(std::time::Duration::from_secs(2)))
        .expect(1)
        .mount(&server)
        .await;
    let error =
        run_manual_cleanup_with_deadline(&client, "k", None, std::time::Duration::from_millis(200))
            .await
            .unwrap_err();
    assert_eq!(error, CLEANUP_TIMEOUT_MESSAGE);
    assert!(!is_owned("k", "transcriptions", "fast"));
    assert!(is_owned("k", "transcriptions", "slow"));
    server.verify().await;
    server.reset().await;
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"transcriptions":[{"id":"slow","file_id":null}]}),
            ),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/files"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"files":[]})))
        .mount(&server)
        .await;
    // A timed-out delete may have landed remotely; 404 is a safe retry.
    Mock::given(method("DELETE"))
        .and(path("/v1/transcriptions/slow"))
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&server)
        .await;
    let retried =
        run_manual_cleanup_with_deadline(&client, "k", None, std::time::Duration::from_secs(1))
            .await
            .unwrap();
    assert!(retried.errors.is_empty());
    assert!(!is_owned("k", "transcriptions", "slow"));
    server.verify().await;
}
#[tokio::test]
async fn timed_out_background_listing_releases_gate_and_running_state_for_retry() {
    use std::sync::atomic::Ordering;
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    let client = common::http_client();
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions"))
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
        "k".to_string(),
        std::time::Duration::from_millis(150),
    );
    assert!(cleanup_coordinator("k").running.load(Ordering::SeqCst));
    wait_for_cleanup().await;
    assert!(!cleanup_coordinator("k").running.load(Ordering::SeqCst));
    assert!(
        cleanup_coordinator("k").listing_gate.try_read().is_ok(),
        "timed-out listing retained its write gate"
    );
    server.verify().await;
    server.reset().await;
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"transcriptions":[]})),
        )
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/files"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"files":[]})))
        .expect(1)
        .mount(&server)
        .await;
    spawn_auto_cleanup_with_deadline(client, "k".to_string(), std::time::Duration::from_secs(1));
    wait_for_cleanup().await;
    server.verify().await;
}
#[tokio::test]
async fn cleanup_guard_resets_on_cancellation_and_panic() {
    use std::sync::atomic::Ordering;
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    let coordinator = cleanup_coordinator("k");
    let guard = try_acquire_cleanup("k").unwrap();
    let task = tokio::spawn(async move {
        let _guard = guard;
        std::future::pending::<()>().await;
    });
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(!coordinator.running.load(Ordering::SeqCst));
    let guard = try_acquire_cleanup("k").unwrap();
    let task = tokio::spawn(async move {
        let _guard = guard;
        panic!("test cleanup panic");
    });
    assert!(task.await.unwrap_err().is_panic());
    assert!(!coordinator.running.load(Ordering::SeqCst));
}
#[tokio::test]
async fn pagination_encodes_cursor_and_rejects_repeated_empty_pages_before_deleting() {
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    remember_owned("k", "transcriptions", "owned");
    let cursor = "next&cursor=wrong+/#?";
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions"))
        .and(wiremock::matchers::query_param_is_missing("cursor"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "transcriptions":[{"id":"owned","file_id":null}], "next_page_cursor":cursor
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions"))
        .and(wiremock::matchers::query_param("cursor", cursor))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "transcriptions":[], "next_page_cursor":cursor
        })))
        .expect(1)
        .mount(&server)
        .await;
    assert!(drain_stored_records(&common::http_client(), "k", None)
        .await
        .is_err());
    assert!(server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .all(|r| r.method.as_str() != "DELETE"));
    server.verify().await;
}
#[tokio::test]
async fn pagination_has_page_budget_even_for_unique_empty_pages() {
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    let pages = std::sync::atomic::AtomicUsize::new(0);
    Mock::given(method("GET"))
        .respond_with(move |_: &wiremock::Request| {
            let page = pages.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "transcriptions":[], "next_page_cursor":page.to_string()
            }))
        })
        .expect(100)
        .mount(&server)
        .await;
    assert!(drain_stored_records(&common::http_client(), "k", None)
        .await
        .is_err());
    server.verify().await;
}
