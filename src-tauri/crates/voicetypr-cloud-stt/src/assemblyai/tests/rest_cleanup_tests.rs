use super::{audio_file, completed_body, mount_upload_and_create, KEY};
use crate::assemblyai::DEFAULT_MODEL;
use serde_json::json;
use std::time::{Duration, Instant};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::super::rest::transcribe_at;

pub(super) async fn wait_for_request_count(server: &MockServer, count: usize) {
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            let received = server.received_requests().await;
            if received.is_some_and(|r| r.len() >= count) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("timed out waiting for AssemblyAI requests");
}

fn delete_mock(delay: Duration) -> Mock {
    Mock::given(method("DELETE"))
        .and(path("/v2/transcript/transcript-1"))
        .and(header("authorization", KEY))
        .respond_with(ResponseTemplate::new(204).set_delay(delay))
}

async fn mount_immediate_completion(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/v2/transcript/transcript-1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(completed_body()))
        .expect(1)
        .mount(server)
        .await;
}

async fn transcribe(
    server: &MockServer,
) -> Result<crate::CloudTranscript, crate::common::SttError> {
    let audio = audio_file();
    transcribe_at(
        &server.uri(),
        KEY,
        DEFAULT_MODEL,
        audio.path(),
        Some("en"),
        &[],
        false,
    )
    .await
}

#[tokio::test]
async fn text_returns_promptly_while_a_slow_delete_still_lands_exactly_once() {
    let server = MockServer::start().await;
    mount_upload_and_create(&server).await;
    mount_immediate_completion(&server).await;
    delete_mock(Duration::from_secs(30))
        .expect(1)
        .mount(&server)
        .await;

    let started = Instant::now();
    let transcript = transcribe(&server).await.unwrap();
    assert_eq!(transcript.text, "Hello world.");
    assert!(
        started.elapsed() < Duration::from_millis(2_900),
        "transcript waited for the delete round trip"
    );

    wait_for_request_count(&server, 4).await;
    server.verify().await;
}

#[tokio::test]
async fn a_stalled_delete_ends_within_its_bound() {
    let server = MockServer::start().await;
    mount_upload_and_create(&server).await;
    mount_immediate_completion(&server).await;
    delete_mock(Duration::from_secs(20))
        .expect(1)
        .mount(&server)
        .await;

    transcribe(&server).await.unwrap();
    let started = Instant::now();
    assert!(super::super::rest::drain_pending_deletes_for(&server.uri()).await);
    let waited = started.elapsed();
    assert!(
        waited >= Duration::from_millis(1_500),
        "the delete did not stall, so its bound was not tested"
    );
    assert!(
        waited < Duration::from_millis(4_500),
        "stalled delete outlasted its bound"
    );
    server.verify().await;
}

#[tokio::test]
async fn the_cli_delete_drain_waits_for_a_pending_delete() {
    let server = MockServer::start().await;
    mount_upload_and_create(&server).await;
    mount_immediate_completion(&server).await;
    delete_mock(Duration::from_millis(300))
        .expect(1)
        .mount(&server)
        .await;

    transcribe(&server).await.unwrap();
    let started = Instant::now();
    assert!(super::super::rest::drain_pending_deletes_for(&server.uri()).await);
    assert!(
        started.elapsed() >= Duration::from_millis(100),
        "the CLI drain returned before the pending delete"
    );
    server.verify().await;
}

#[tokio::test]
async fn dropping_the_transcribe_future_still_deletes_the_created_record() {
    let server = MockServer::start().await;
    mount_upload_and_create(&server).await;
    Mock::given(method("GET"))
        .and(path("/v2/transcript/transcript-1"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"id":"transcript-1","status":"processing"}))
                .set_delay(Duration::from_secs(30)),
        )
        .mount(&server)
        .await;
    delete_mock(Duration::ZERO).expect(1).mount(&server).await;

    // Drop the future only once polling has begun, so the record is known to exist.
    tokio::select! {
        _ = transcribe(&server) => panic!("the poll should still be waiting"),
        () = wait_for_request_count(&server, 3) => {}
    }

    wait_for_request_count(&server, 4).await;
    server.verify().await;
}

#[tokio::test]
async fn dropping_the_transcribe_future_off_runtime_still_deletes_the_created_record() {
    let server = MockServer::start().await;
    mount_upload_and_create(&server).await;
    Mock::given(method("GET"))
        .and(path("/v2/transcript/transcript-1"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"id":"transcript-1","status":"processing"}))
                .set_delay(Duration::from_secs(30)),
        )
        .mount(&server)
        .await;
    delete_mock(Duration::ZERO).expect(1).mount(&server).await;

    let mut fut = Box::pin(transcribe(&server));
    tokio::select! {
        _ = &mut fut => panic!("the poll should still be waiting"),
        () = wait_for_request_count(&server, 3) => {}
    }

    // Drop the future on a plain OS thread with no Tokio runtime context.
    std::thread::scope(|scope| scope.spawn(move || drop(fut)).join().unwrap());

    wait_for_request_count(&server, 4).await;
    server.verify().await;
}
