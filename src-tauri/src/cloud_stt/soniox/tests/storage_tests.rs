use super::super::base_url;
use super::super::cleanup::*;
use super::super::ownership::*;
use super::super::storage::*;
use super::super::transcribe::*;
use super::support::*;
use crate::cloud_stt::common;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn storage_management_internals_count_list_and_delete() {
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    let client = common::http_client();

    Mock::given(method("GET"))
        .and(path("/v1/transcriptions/count"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({ "playground": 0, "public_api": 3, "total": 3 })),
        )
        .expect(1)
        .mount(&server)
        .await;
    // Page 1 carries a cursor; page 2 ends pagination.
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions"))
        .and(wiremock::matchers::query_param_is_missing("cursor"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "transcriptions": [
                { "id": "t1", "file_id": null },
                { "id": "t2", "file_id": null }
            ],
            "next_page_cursor": "c1"
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions"))
        .and(wiremock::matchers::query_param("cursor", "c1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "transcriptions": [ { "id": "t3", "file_id": null } ],
            "next_page_cursor": null
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/transcriptions/t1"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    // 409 = still processing; must surface as SkippedProcessing.
    Mock::given(method("DELETE"))
        .and(path("/v1/transcriptions/t2"))
        .respond_with(ResponseTemplate::new(409))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/transcriptions/t3"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    let total = get_total(&client, "k", "transcriptions").await.unwrap();
    assert_eq!(total, 3);

    let (items, _skipped) = list_pages::<ListedTranscription>(&client, "k", "transcriptions")
        .await
        .unwrap();
    let ids: Vec<String> = items.into_iter().map(|item| item.id).collect();
    assert_eq!(ids, vec!["t1", "t2", "t3"]);

    for id in &ids {
        let url = format!("{}/transcriptions/{id}", base_url());
        let outcome = delete_one(&client, "k", &url).await.unwrap();
        if id == "t2" {
            assert!(matches!(outcome, DeleteOutcome::SkippedProcessing));
        } else {
            assert!(matches!(outcome, DeleteOutcome::Deleted));
        }
    }
    server.verify().await;
}
#[tokio::test]
async fn processing_transcription_409_keeps_its_file() {
    // Poll-timeout path: the job is still processing, so the delete
    // of the transcription 409s. Soniox documents that a file still
    // referenced by a transcription that has not finished processing
    // must NOT be deleted (the job would fail `file_not_found`) — a
    // processing 409 is never permission to delete the active file.
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    mount_empty_reference_listing(&server).await;
    let client = common::http_client();

    Mock::given(method("DELETE"))
        .and(path("/v1/transcriptions/t1"))
        .respond_with(ResponseTemplate::new(409))
        .expect(2..)
        .mount(&server)
        .await;

    // The delete is asked again while the job processes, until the
    // cleanup deadline.
    let finished = cleanup_stored_records_with_deadline(
        &client,
        "k",
        Some("t1"),
        "f1",
        std::time::Duration::from_millis(200),
    )
    .await;
    assert!(finished.is_err());

    let deletes: Vec<String> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.method.as_str() == "DELETE")
        .map(|r| r.url.path().to_string())
        .collect();
    assert!(
        deletes.iter().all(|path| path == "/v1/transcriptions/t1"),
        "file delete must not be attempted while the job is processing"
    );
    server.verify().await;
}
#[tokio::test]
async fn cleanup_treats_missing_records_as_success() {
    // Racing a drain (or a previous attempt) that already deleted
    // the records must still be a success: 404 is the goal state for
    // both the transcription and the file, and the file delete is
    // still attempted after the transcription 404.
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    mount_empty_reference_listing(&server).await;
    let client = common::http_client();

    Mock::given(method("DELETE"))
        .and(path("/v1/transcriptions/t1"))
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/files/f1"))
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&server)
        .await;

    cleanup_stored_records(&client, "k", Some("t1"), "f1").await;
    server.verify().await;
}
#[tokio::test]
async fn backlog_drain_never_deletes_active_or_live_job_files() {
    // Storage-wall auto-heal / manual backlog drain: files owned by
    // in-flight dictation flows (registered active) and files still
    // referenced by records that could not be deleted because they
    // are processing (409) must survive the drain; only genuinely
    // unreferenced files are deleted.
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    // Explicit provenance for fixtures representing this client's prior uploads.
    remember_owned("k", "transcriptions", "t-live");
    remember_owned("k", "files", "f-active");
    remember_owned("k", "files", "f-live");
    remember_owned("k", "files", "f-orphan");
    let client = common::http_client();

    // A transcription still processing (409 on delete) referencing
    // f-live.
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions"))
        .and(wiremock::matchers::query_param_is_missing("cursor"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "transcriptions": [
                { "id": "t-live", "status": "transcribing", "file_id": "f-live" }
            ]
        })))
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/transcriptions/t-live"))
        .respond_with(ResponseTemplate::new(409))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/files"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "files": [
                { "id": "f-live" },
                { "id": "f-active" },
                { "id": "f-orphan" }
            ]
        })))
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/files/f-orphan"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    // A concurrent dictation flow owns f-active (registered until
    // its guard drops — cancellation cannot leak the protection).
    let _active = ActiveJobGuard::register("f-active", "k");

    let result = drain_stored_records(&client, "k", None).await.unwrap();
    assert_eq!(result.skipped_processing, 1);
    assert_eq!(result.skipped_active, 2);
    assert_eq!(result.deleted_files, 1);
    assert_eq!(result.deleted_transcriptions, 0);
    assert!(result.errors.is_empty(), "{:?}", result.errors);

    let deletes: Vec<String> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.method.as_str() == "DELETE")
        .map(|r| r.url.path().to_string())
        .collect();
    assert_eq!(
        deletes,
        vec!["/v1/transcriptions/t-live", "/v1/files/f-orphan"],
        "active upload and live-job file must not be deleted"
    );
    server.verify().await;
}
#[tokio::test]
async fn transient_rate_limit_429_stays_rate_limited_without_destructive_drain() {
    // A per-minute file-management RPM wall uses the SAME
    // `error_type: "limit_exceeded"` as retained-storage walls, but
    // its documented message names the per-minute rate. It must
    // surface as the transient RateLimited — NOT trigger the
    // storage self-heal (no whole-library drain, no storage nag).
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    mount_empty_reference_listing(&server).await;
    let client = common::http_client();

    Mock::given(method("POST"))
        .and(path("/v1/files"))
        .respond_with(ResponseTemplate::new(429).set_body_json(
            serde_json::json!({
                "status_code": 429,
                "error_type": "limit_exceeded",
                "message": "Requests per minute limit for file management has been exceeded for your organization."
            }),
        ))
        // Exactly two uploads: the shared transient retry, nothing
        // more — no storage-wall restart from upload.
        .expect(2)
        .mount(&server)
        .await;

    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("audio.wav");
    std::fs::write(&wav, b"RIFF....WAVEfmt ").unwrap();

    let error = transcribe_typed_with_autoheal(
        &client,
        "k",
        "stt-async-v6",
        &wav,
        b"RIFF....WAVEfmt ".to_vec(),
        None,
        None,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(error, common::SttError::RateLimited),
        "expected RateLimited, got {error:?}"
    );

    // No DELETE may reach the server: a rate limit must never
    // destroy stored records.
    let deletes = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.method.as_str() == "DELETE")
        .count();
    assert_eq!(deletes, 0, "transient 429 must not spawn a cleanup drain");
    server.verify().await;
}
#[tokio::test]
async fn failed_transcription_delete_keeps_file_ref() {
    // Beyond the processing 409: ANY failed record delete (here a
    // transient 500) must retain the file — the record still
    // exists and its job still needs it. Deleting the file on a
    // failed record delete would fail the job with
    // `file_not_found`.
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    mount_empty_reference_listing(&server).await;
    let client = common::http_client();

    Mock::given(method("DELETE"))
        .and(path("/v1/transcriptions/t1"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&server)
        .await;

    cleanup_stored_records(&client, "k", Some("t1"), "f1").await;

    let deletes: Vec<String> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.method.as_str() == "DELETE")
        .map(|r| r.url.path().to_string())
        .collect();
    assert_eq!(
        deletes,
        vec!["/v1/transcriptions/t1"],
        "file delete must not follow a failed record delete"
    );
    server.verify().await;
}
#[tokio::test]
async fn drain_frees_terminal_record_file_without_full_backlog_pass() {
    // Capacity-awareness regression: the self-heal retry waits for
    // FILE capacity, so a terminal record's file must be freed
    // inline in pass 1 — before the (possibly huge) file listing —
    // not deferred until every record has been drained.
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    // Explicit provenance for fixtures representing this client's prior uploads.
    remember_owned("k", "transcriptions", "t-done");
    remember_owned("k", "files", "f-done");
    let client = common::http_client();

    mount_terminal_backlog(&server, "t-done", "f-done").await;
    Mock::given(method("DELETE"))
        .and(path("/v1/files/f-done"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/files"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({ "files": [] })))
        .mount(&server)
        .await;

    let result = drain_stored_records(&client, "k", None).await.unwrap();
    assert_eq!(result.deleted_transcriptions, 1);
    assert_eq!(result.deleted_files, 1);

    // The file delete must have landed BEFORE the pass-2 file
    // listing: inline freeing, not end-of-drain freeing.
    let requests = server.received_requests().await.unwrap();
    let delete_index = requests
        .iter()
        .position(|r| r.method.as_str() == "DELETE" && r.url.path() == "/v1/files/f-done")
        .expect("inline file delete missing");
    let files_list_index = requests
        .iter()
        .position(|r| r.method.as_str() == "GET" && r.url.path() == "/v1/files")
        .expect("pass-2 file listing missing");
    assert!(
        delete_index < files_list_index,
        "file must be freed inline (at {delete_index}) before the pass-2 listing (at {files_list_index})"
    );
    server.verify().await;
}
#[tokio::test]
async fn inline_free_skips_shared_file_when_sibling_delete_failed() {
    // The API permits several transcriptions to reference one file.
    // If tA deletes fine but tB's delete fails (500), the shared
    // file still has a surviving reference: it must NOT be freed
    // inline after tA, and pass 2 must keep it protected.
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    // Explicit provenance for fixtures representing this client's prior uploads.
    remember_owned("k", "transcriptions", "t-a");
    remember_owned("k", "transcriptions", "t-b");
    remember_owned("k", "files", "f-shared");
    let client = common::http_client();

    Mock::given(method("GET"))
        .and(path("/v1/transcriptions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "transcriptions": [
                { "id": "t-a", "file_id": "f-shared" },
                { "id": "t-b", "file_id": "f-shared" }
            ]
        })))
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/transcriptions/t-a"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/transcriptions/t-b"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/files"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({ "files": [ { "id": "f-shared" } ] })),
        )
        .mount(&server)
        .await;

    let result = drain_stored_records(&client, "k", None).await.unwrap();
    assert_eq!(result.deleted_transcriptions, 1);
    assert_eq!(result.deleted_files, 0);
    assert_eq!(result.skipped_active, 1, "shared file stays protected");

    let deletes: Vec<String> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.method.as_str() == "DELETE")
        .map(|r| r.url.path().to_string())
        .collect();
    assert_eq!(
        deletes,
        vec!["/v1/transcriptions/t-a", "/v1/transcriptions/t-b"],
        "shared file must not be freed while a sibling record survives"
    );
}
#[tokio::test]
async fn pass_two_keeps_files_of_jobs_created_between_passes() {
    // A flow that uploaded+created its job AFTER pass 1 snapshotted
    // and was then cancelled (guard dropped before pass 2) has no
    // registry entry and was absent from the pass-1 listing. The
    // pass-2 FRESH transcription listing still references its file,
    // which must therefore survive.
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    // Explicit provenance for fixtures representing this client's prior uploads.
    remember_owned("k", "transcriptions", "t-new");
    remember_owned("k", "transcriptions", "t-old");
    remember_owned("k", "files", "f-new");
    remember_owned("k", "files", "f-old");
    let client = common::http_client();

    let listings = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let listings_for_mock = listings.clone();
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions"))
        .respond_with(move |_req: &wiremock::Request| {
            let n = listings_for_mock.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            ResponseTemplate::new(200).set_body_json(if n == 0 {
                serde_json::json!({
                    "transcriptions": [ { "id": "t-old", "file_id": "f-old" } ]
                })
            } else {
                serde_json::json!({
                    "transcriptions": [ { "id": "t-new", "file_id": "f-new" } ]
                })
            })
        })
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/transcriptions/t-old"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/files/f-old"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/files"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({ "files": [ { "id": "f-new" } ] })),
        )
        .mount(&server)
        .await;

    let result = drain_stored_records(&client, "k", None).await.unwrap();
    assert_eq!(result.deleted_transcriptions, 1);
    assert_eq!(result.deleted_files, 1, "only f-old is freed");
    assert_eq!(result.skipped_active, 1, "f-new is referenced and kept");

    let deletes: Vec<String> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.method.as_str() == "DELETE")
        .map(|r| r.url.path().to_string())
        .collect();
    assert_eq!(
        deletes,
        vec!["/v1/transcriptions/t-old", "/v1/files/f-old"],
        "between-passes job file must not be deleted"
    );
}
#[tokio::test]
async fn incomplete_metadata_fails_file_cleanup_closed() {
    // Fail-closed schema regression: a record whose file_id is
    // MISSING (not an explicit documented null) has an unknown
    // reference state. File cleanup must abort for the whole run —
    // no file may be classified as an orphan on incomplete data.
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    // Explicit provenance for fixtures representing this client's prior uploads.
    remember_owned("k", "transcriptions", "t-corrupt");
    remember_owned("k", "transcriptions", "t-ok");
    remember_owned("k", "files", "f-ok");
    let client = common::http_client();

    Mock::given(method("GET"))
        .and(path("/v1/transcriptions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "transcriptions": [
                { "id": "t-ok", "file_id": "f-ok" },
                { "id": "t-corrupt" }
            ]
        })))
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/transcriptions/t-ok"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    let result = drain_stored_records(&client, "k", None).await.unwrap();
    assert_eq!(result.deleted_transcriptions, 1);
    assert_eq!(result.deleted_files, 0);
    assert!(
        result
            .errors
            .iter()
            .any(|e| e.contains("incomplete metadata; file cleanup skipped")),
        "fail-closed reason must be reported: {:?}",
        result.errors
    );

    let requests = server.received_requests().await.unwrap();
    assert!(
        !requests
            .iter()
            .any(|r| r.method.as_str() == "DELETE" && r.url.path().starts_with("/v1/files")),
        "no file may be deleted on incomplete metadata"
    );
    assert!(
        !requests
            .iter()
            .any(|r| r.method.as_str() == "GET" && r.url.path() == "/v1/files"),
        "file listing must not even run in fail-closed mode"
    );
}
