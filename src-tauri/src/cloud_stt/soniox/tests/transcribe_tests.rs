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
async fn typed_and_diarized_deliver_before_slow_cleanup_and_retain_protection() {
    for diarized in [false, true] {
        let server = MockServer::start().await;
        let _guard = BaseOverrideGuard::install(&server).await;
        mount_empty_reference_listing(&server).await;
        Mock::given(method("POST"))
            .and(path("/v1/files"))
            .respond_with(
                ResponseTemplate::new(201).set_body_json(serde_json::json!({"id":"f-slow"})),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1/transcriptions"))
            .respond_with(
                ResponseTemplate::new(201).set_body_json(serde_json::json!({"id":"t-slow"})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1/transcriptions/t-slow"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"status":"completed"})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET")).and(path("/v1/transcriptions/t-slow/transcript"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "text":"delivered", "tokens":[{"text":"delivered", "start_ms":0, "end_ms":100, "speaker":"1"}]
            }))).mount(&server).await;
        Mock::given(method("DELETE"))
            .and(path("/v1/transcriptions/t-slow"))
            .respond_with(ResponseTemplate::new(204).set_delay(std::time::Duration::from_secs(2)))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path("/v1/files/f-slow"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        let client = common::http_client();
        let delivered = tokio::time::timeout(std::time::Duration::from_secs(1), async {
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
        })
        .await
        .expect("delivery must not wait for DELETE")
        .unwrap();
        assert_eq!(delivered, "delivered");
        assert!(active_file_ids("k").contains("f-slow"));
        assert!(active_transcription_ids("k").contains("t-slow"));
        wait_for_cleanup().await;
        assert!(!is_owned("k", "files", "f-slow"));
        server.verify().await;
    }
}
#[tokio::test]
async fn a_finished_or_failed_flow_deletes_its_job_and_file_exactly_once() {
    for diarized in [false, true] {
        for status in ["completed", "error"] {
            let server = MockServer::start().await;
            let _guard = BaseOverrideGuard::install(&server).await;
            mount_empty_reference_listing(&server).await;
            mount_flow(&server, status).await;
            mount_job_delete(&server).await;

            let result = run_flow(common::http_client(), diarized).await;
            assert_eq!(result.is_ok(), status == "completed");

            wait_for_cleanup().await;
            server.verify().await;
        }
    }
}
#[tokio::test]
async fn a_flow_the_outer_deadline_drops_mid_job_deletes_its_job_and_file() {
    for diarized in [false, true] {
        let server = MockServer::start().await;
        let _guard = BaseOverrideGuard::install(&server).await;
        mount_empty_reference_listing(&server).await;
        mount_flow(&server, "processing").await;
        mount_job_delete(&server).await;

        drop_flow_at(&server, diarized, "GET", "/v1/transcriptions/t-x").await;

        wait_for_cleanup().await;
        server.verify().await;
    }
}
#[tokio::test]
async fn a_cancelled_flow_deletes_its_job_and_file() {
    for diarized in [false, true] {
        let server = MockServer::start().await;
        let _guard = BaseOverrideGuard::install(&server).await;
        mount_empty_reference_listing(&server).await;
        mount_flow(&server, "processing").await;
        mount_job_delete(&server).await;

        let flow = tokio::spawn(run_flow(common::http_client(), diarized));
        wait_for_request(&server, "GET", "/v1/transcriptions/t-x").await;
        flow.abort();
        assert!(flow.await.unwrap_err().is_cancelled());

        wait_for_cleanup().await;
        server.verify().await;
    }
}
#[tokio::test]
async fn a_job_still_processing_when_its_flow_is_dropped_is_deleted_once_it_finishes() {
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    mount_empty_reference_listing(&server).await;
    mount_flow(&server, "processing").await;
    let asks = std::sync::atomic::AtomicUsize::new(0);
    Mock::given(method("DELETE"))
        .and(path("/v1/transcriptions/t-x"))
        .respond_with(move |_: &wiremock::Request| {
            if asks.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < 2 {
                ResponseTemplate::new(409)
            } else {
                ResponseTemplate::new(204)
            }
        })
        .expect(3)
        .mount(&server)
        .await;

    drop_flow_at(&server, false, "GET", "/v1/transcriptions/t-x").await;

    wait_for_cleanup().await;
    server.verify().await;
}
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
#[tokio::test]
async fn typed_flow_deletes_transcription_and_file_after_success() {
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    mount_empty_reference_listing(&server).await;
    let client = common::http_client();

    Mock::given(method("POST"))
        .and(path("/v1/transcriptions"))
        .respond_with(
            ResponseTemplate::new(201)
                .set_body_json(serde_json::json!({ "id": "t1", "status": "queued" })),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions/t1"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "status": "completed" })),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions/t1/transcript"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "tokens": [
                    {"text":"hel"}, {"text":"lo"}, {"text":" wor"}, {"text":"ld"}
                ] })),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/transcriptions/t1"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    // Soniox does NOT cascade: terminal transcription removal must
    // be followed by an explicit delete of the uploaded file.
    Mock::given(method("DELETE"))
        .and(path("/v1/files/f1"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    let (tid, result) =
        run_typed_transcription(&client, "k", "stt-async-v6", "f1", Some("en"), None).await;
    assert_eq!(result.unwrap(), "hello world");
    assert_eq!(tid.as_deref(), Some("t1"));

    cleanup_stored_records(&client, "k", tid.as_deref(), "f1").await;
    server.verify().await;
}
#[tokio::test]
async fn typed_flow_deletes_transcription_and_file_after_job_error() {
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    mount_empty_reference_listing(&server).await;
    let client = common::http_client();

    Mock::given(method("POST"))
        .and(path("/v1/transcriptions"))
        .respond_with(
            ResponseTemplate::new(201)
                .set_body_json(serde_json::json!({ "id": "t1", "status": "queued" })),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions/t1"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "status": "error" })),
        )
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/transcriptions/t1"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    // Job ended in `error` (terminal) — the uploaded file must go
    // with the transcription record.
    Mock::given(method("DELETE"))
        .and(path("/v1/files/f1"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    let (tid, result) =
        run_typed_transcription(&client, "k", "stt-async-v6", "f1", None, None).await;
    assert!(matches!(result, Err(common::SttError::Server)));
    assert_eq!(tid.as_deref(), Some("t1"));

    cleanup_stored_records(&client, "k", tid.as_deref(), "f1").await;
    server.verify().await;
}
#[tokio::test]
async fn create_limit_exceeded_is_terminal_no_retry_and_deletes_orphan_file() {
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    mount_empty_reference_listing(&server).await;
    let client = common::http_client();

    // Terminal quota wall: exactly ONE create request proves the
    // limit-429 is classified non-transient (no with_retry re-send).
    Mock::given(method("POST"))
        .and(path("/v1/transcriptions"))
        .respond_with(ResponseTemplate::new(429).set_body_json(limit_exceeded_body()))
        .expect(1)
        .mount(&server)
        .await;
    // No transcription was created, so cleanup must delete the file.
    Mock::given(method("DELETE"))
        .and(path("/v1/files/f1"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    let (tid, result) =
        run_typed_transcription(&client, "k", "stt-async-v6", "f1", None, None).await;
    assert!(
        matches!(result, Err(common::SttError::LimitExceeded { .. })),
        "expected LimitExceeded, got {result:?}"
    );
    assert!(tid.is_none());

    cleanup_stored_records(&client, "k", tid.as_deref(), "f1").await;
    server.verify().await;
}
#[tokio::test]
async fn storage_limit_self_heals_via_background_cleanup_and_retry() {
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    remember_owned("k", "transcriptions", "t-old");
    remember_owned("k", "files", "f-old");
    let client = common::http_client();

    // Attempt 1 upload -> f1; attempt 2 (after auto-cleanup) -> f2:
    // the retry must restart from upload because the background
    // cleanup deletes the just-uploaded orphan file.
    let uploads = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let uploads_for_mock = uploads.clone();
    Mock::given(method("POST"))
        .and(path("/v1/files"))
        .respond_with(move |_req: &wiremock::Request| {
            let n = uploads_for_mock.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            ResponseTemplate::new(201).set_body_json(if n == 0 {
                serde_json::json!({ "id": "f1" })
            } else {
                serde_json::json!({ "id": "f2" })
            })
        })
        .expect(2)
        .mount(&server)
        .await;
    // Attempt 1 create hits the storage wall; attempt 2 succeeds.
    let creates = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let creates_for_mock = creates.clone();
    Mock::given(method("POST"))
        .and(path("/v1/transcriptions"))
        .respond_with(move |_req: &wiremock::Request| {
            let n = creates_for_mock.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if n == 0 {
                ResponseTemplate::new(429).set_body_json(limit_exceeded_body())
            } else {
                ResponseTemplate::new(201)
                    .set_body_json(serde_json::json!({ "id": "t1", "status": "queued" }))
            }
        })
        .expect(2)
        .mount(&server)
        .await;
    // Background auto-cleanup: one old transcription (carrying its
    // file reference) + the attempt-1 orphan file (f1). The drain
    // frees t-old's file f-old INLINE right after the record delete
    // — capacity frees without waiting for a full backlog pass.
    mount_terminal_backlog(&server, "t-old", "f-old").await;
    // Fresh file listing after pass 1: f-old was already freed
    // inline, so only the attempt-1 orphan f1 remains.
    Mock::given(method("GET"))
        .and(path("/v1/files"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({ "files": [ { "id": "f1" } ] })),
        )
        .mount(&server)
        .await;
    // f1 is deleted by attempt 1's orphan cleanup. Its ownership
    // is then removed, so a stale listing cannot delete it again. The
    // self-heal wait unblocks on the first FILE deletion (f-old,
    // freed inline in pass 1), the only deletion that frees upload
    // capacity.
    for (file, expected) in [("f-old", 1), ("f1", 1)] {
        Mock::given(method("DELETE"))
            .and(path(format!("/v1/files/{file}")))
            .respond_with(ResponseTemplate::new(204))
            .expect(expected)
            .mount(&server)
            .await;
    }
    // Attempt 2 completes normally.
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions/t1"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "status": "completed" })),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions/t1/transcript"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "text": "healed" })),
        )
        .mount(&server)
        .await;
    // Attempt 2 terminal exits delete BOTH records explicitly —
    // there is no server-side cascade.
    Mock::given(method("DELETE"))
        .and(path("/v1/transcriptions/t1"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/files/f2"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("audio.wav");
    std::fs::write(&wav, b"RIFF....WAVEfmt ").unwrap();

    let text = transcribe_typed_with_autoheal(
        &client,
        "k",
        "stt-async-v6",
        &wav,
        b"RIFF....WAVEfmt ".to_vec(),
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(text, "healed");

    wait_for_cleanup().await;
    server.verify().await;
}
#[tokio::test]
async fn diarized_flow_deletes_transcription_and_file_after_success() {
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    mount_empty_reference_listing(&server).await;
    let client = common::http_client();

    Mock::given(method("POST"))
        .and(path("/v1/transcriptions"))
        .respond_with(
            ResponseTemplate::new(201)
                .set_body_json(serde_json::json!({ "id": "t9", "status": "queued" })),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions/t9"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "status": "completed" })),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions/t9/transcript"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "tokens": [
                    {"text":"my","start_ms":0,"end_ms":10,"speaker":"1"},
                    {"text":" f","start_ms":10,"end_ms":20,"speaker":"1"},
                    {"text":"ellow","start_ms":20,"end_ms":30,"speaker":"1"},
                    {"text":" Amer","start_ms":30,"end_ms":40,"speaker":"1"},
                    {"text":"ic","start_ms":40,"end_ms":50,"speaker":"1"},
                    {"text":"ans","start_ms":50,"end_ms":60,"speaker":"1"},
                    {"text":".","start_ms":60,"end_ms":70,"speaker":"1"}
                ] })),
        )
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/transcriptions/t9"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    // Diarized terminal exit: explicit file delete after the
    // transcription record is gone (no cascade server-side).
    Mock::given(method("DELETE"))
        .and(path("/v1/files/f1"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    let (tid, result) =
        run_diarized_transcription(&client, "k", "stt-async-v6", "f1", None, None).await;
    let result = result.unwrap();
    assert_eq!(result.text, "my fellow Americans.");
    assert_eq!(result.words.len(), 3);
    assert_eq!(result.words[2].start_ms, Some(30));
    assert_eq!(result.words[2].end_ms, Some(70));
    assert_eq!(
        crate::commands::audio::group_words_into_speaker_text(&result.words),
        "Speaker 1: my fellow Americans."
    );
    assert_eq!(tid.as_deref(), Some("t9"));

    cleanup_stored_records(&client, "k", tid.as_deref(), "f1").await;
    server.verify().await;
}
#[tokio::test]
async fn record_count_wall_wakes_on_record_deletions_not_file_frees() {
    // Free record capacity while a later deletion keeps the drain
    // running. Waiting for file capacity or drain completion must
    // not satisfy this regression.
    let server = MockServer::start().await;
    let _guard = BaseOverrideGuard::install(&server).await;
    remember_owned("k", "transcriptions", "t-old");
    remember_owned("k", "transcriptions", "t-slow");
    let client = common::http_client();

    let uploads = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let uploads_for_mock = uploads.clone();
    Mock::given(method("POST"))
        .and(path("/v1/files"))
        .respond_with(move |_req: &wiremock::Request| {
            let n = uploads_for_mock.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            ResponseTemplate::new(201).set_body_json(serde_json::json!({ "id": format!("f{n}") }))
        })
        .expect(2)
        .mount(&server)
        .await;
    let creates = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let creates_for_mock = creates.clone();
    let record_freed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let record_freed_for_create = record_freed.clone();
    Mock::given(method("POST"))
        .and(path("/v1/transcriptions"))
        .respond_with(move |_req: &wiremock::Request| {
            let n = creates_for_mock.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if n == 0 || !record_freed_for_create.load(std::sync::atomic::Ordering::SeqCst) {
                ResponseTemplate::new(429).set_body_json(serde_json::json!({
                    "status_code": 429,
                    "error_type": "limit_exceeded",
                    "message": "transcribe_async_total_num_files limit has been exceeded."
                }))
            } else {
                ResponseTemplate::new(201)
                    .set_body_json(serde_json::json!({ "id": "t1", "status": "queued" }))
            }
        })
        .expect(2)
        .mount(&server)
        .await;
    // Both backlog records are URL-based: neither owns a file.
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "transcriptions": [
                { "id": "t-old", "file_id": null },
                { "id": "t-slow", "file_id": null }
            ]
        })))
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/transcriptions/t-old"))
        .respond_with(move |_req: &wiremock::Request| {
            record_freed.store(true, std::sync::atomic::Ordering::SeqCst);
            ResponseTemplate::new(204)
        })
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/transcriptions/t-slow"))
        .respond_with(ResponseTemplate::new(204).set_delay(std::time::Duration::from_secs(3)))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/files"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({ "files": [] })))
        .mount(&server)
        .await;
    // Attempt 2 completes normally; terminal exits delete both
    // records explicitly (no server-side cascade).
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions/t1"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "status": "completed" })),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions/t1/transcript"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({ "text": "record-healed" })),
        )
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/transcriptions/t1"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/files/f1"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("audio.wav");
    std::fs::write(&wav, b"RIFF....WAVEfmt ").unwrap();

    let result = transcribe_typed_with_autoheal(
        &client,
        "k",
        "stt-async-v6",
        &wav,
        b"RIFF....WAVEfmt ".to_vec(),
        None,
        None,
    )
    .await;
    let resumed_before_drain_finished = cleanup_coordinator("k")
        .running
        .load(std::sync::atomic::Ordering::SeqCst);
    // Global-state hygiene: the background drain (spawned inside
    // the flow) must be awaited before the test ends, so its
    // statics/gate are quiet for sibling tests.
    for _ in 0..100 {
        if !cleanup_coordinator("k")
            .running
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(
        !cleanup_coordinator("k")
            .running
            .load(std::sync::atomic::Ordering::SeqCst),
        "background drain did not finish"
    );
    assert!(
        resumed_before_drain_finished,
        "record capacity must wake the flow before the slow drain finishes"
    );
    assert_eq!(result.unwrap(), "record-healed");
    server.verify().await;
}
