use super::super::cleanup::*;
use super::super::ownership::*;
use super::super::transcribe::*;
use super::support::*;
use crate::common;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn a_job_from_a_create_dropped_before_its_answer_is_found_and_deleted_with_its_file() {
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    mount_late_create(&server).await;
    let deleted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let listed = deleted.clone();
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions"))
        .respond_with(move |_: &wiremock::Request| {
            let records = if listed.load(std::sync::atomic::Ordering::SeqCst) {
                serde_json::json!([])
            } else {
                serde_json::json!([{
                    "id": "late-job",
                    "file_id": "f-x",
                    "client_reference_id": CREATE_REFERENCE.as_str(),
                }])
            };
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"transcriptions":records}))
        })
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/transcriptions/late-job"))
        .respond_with(move |_: &wiremock::Request| {
            deleted.store(true, std::sync::atomic::Ordering::SeqCst);
            ResponseTemplate::new(204)
        })
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/files/f-x"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    drop_flow_at(&server, false, "POST", "/v1/transcriptions").await;

    wait_for_cleanup().await;
    server.verify().await;
}
#[tokio::test]
async fn another_clients_job_on_the_file_is_never_taken_for_a_dropped_create() {
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    mount_late_create(&server).await;
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "transcriptions": [
                {"id": "other-job", "file_id": "f-x", "client_reference_id": "someone-else"},
                {"id": "unmarked-job", "file_id": "f-x"},
            ]
        })))
        .mount(&server)
        .await;

    drop_flow_at(&server, false, "POST", "/v1/transcriptions").await;

    wait_for_cleanup().await;
    assert!(is_ambiguous_upload("k", "f-x"));
    assert!(server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .all(|request| request.method.as_str() != "DELETE"));
}
#[tokio::test]
async fn a_found_job_that_cannot_be_deleted_yet_is_left_owned_for_the_backlog_drain() {
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    mount_late_create(&server).await;
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "transcriptions": [{
                "id": "late-job",
                "file_id": "f-x",
                "client_reference_id": CREATE_REFERENCE.as_str(),
            }]
        })))
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/transcriptions/late-job"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&server)
        .await;

    drop_flow_at(&server, false, "POST", "/v1/transcriptions").await;

    wait_for_cleanup().await;
    assert!(is_owned("k", "transcriptions", "late-job"));
    assert!(is_owned("k", "files", "f-x"));
    assert!(!is_ambiguous_upload("k", "f-x"));
    server.verify().await;
}
#[tokio::test]
async fn a_backlog_drain_reaps_a_dropped_creates_job_that_showed_up_late() {
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    preserve_ambiguous_upload("k", "f-late");
    let deleted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let listed = deleted.clone();
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions"))
        .respond_with(move |_: &wiremock::Request| {
            let records = if listed.load(std::sync::atomic::Ordering::SeqCst) {
                serde_json::json!([])
            } else {
                serde_json::json!([{
                    "id": "late-job",
                    "file_id": "f-late",
                    "client_reference_id": CREATE_REFERENCE.as_str(),
                }])
            };
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"transcriptions":records}))
        })
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/transcriptions/late-job"))
        .respond_with(move |_: &wiremock::Request| {
            deleted.store(true, std::sync::atomic::Ordering::SeqCst);
            ResponseTemplate::new(204)
        })
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/files"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"files":[{"id":"f-late"}]})),
        )
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/files/f-late"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    let result = drain_stored_records(&common::http_client(), "k", None)
        .await
        .unwrap();

    assert_eq!(result.deleted_transcriptions, 1);
    assert_eq!(result.deleted_files, 1);
    server.verify().await;
}
#[tokio::test]
async fn a_create_refused_for_an_exhausted_balance_deletes_its_upload() {
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    mount_empty_reference_listing(&server).await;
    Mock::given(method("POST"))
        .and(path("/v1/files"))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({"id":"f-x"})))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/transcriptions"))
        .respond_with(ResponseTemplate::new(402))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/files/f-x"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    assert!(run_flow(common::http_client(), false).await.is_err());

    wait_for_cleanup().await;
    assert!(!is_ambiguous_upload("k", "f-x"));
    server.verify().await;
}
