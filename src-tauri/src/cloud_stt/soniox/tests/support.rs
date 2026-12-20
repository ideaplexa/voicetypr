use super::super::cleanup::*;
use super::super::ownership::*;
use super::super::set_base_url_override;
use super::super::transcribe::*;
use crate::cloud_stt::common;
use std::path::Path;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

// Flow tests share the production cleanup flag, counters and ownership
// registry even though each mock-server URL is thread-local.
static FLOW_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(super) struct BaseOverrideGuard {
    _lock: tokio::sync::MutexGuard<'static, ()>,
}

impl BaseOverrideGuard {
    pub(super) async fn install(server: &MockServer) -> Self {
        let lock = FLOW_TEST_LOCK.lock().await;
        OWNED_RECORDS.lock().unwrap().clear();
        AMBIGUOUS_UPLOADS.lock().unwrap().clear();
        CLEANUP_COORDINATORS.lock().unwrap().clear();
        set_base_url_override(Some(format!("{}/v1", server.uri())));
        Self { _lock: lock }
    }
}

impl Drop for BaseOverrideGuard {
    fn drop(&mut self) {
        set_base_url_override(None);
    }
}

pub(super) fn limit_exceeded_body() -> serde_json::Value {
    serde_json::json!({
        "status_code": 429,
        "error_type": "limit_exceeded",
        "message": "Total file count limit has been exceeded for your organization. Please delete some."
    })
}

pub(super) async fn mount_terminal_backlog(
    server: &MockServer,
    tid: &'static str,
    file: &'static str,
) {
    let deleted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let deleted_for_listing = deleted.clone();
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions"))
        .respond_with(move |_: &wiremock::Request| {
            let records = if deleted_for_listing.load(std::sync::atomic::Ordering::SeqCst) {
                serde_json::json!([])
            } else {
                serde_json::json!([{"id":tid, "file_id":file}])
            };
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"transcriptions":records}))
        })
        .mount(server)
        .await;
    Mock::given(method("DELETE"))
        .and(path(format!("/v1/transcriptions/{tid}")))
        .respond_with(move |_: &wiremock::Request| {
            deleted.store(true, std::sync::atomic::Ordering::SeqCst);
            ResponseTemplate::new(204)
        })
        .expect(1)
        .mount(server)
        .await;
}

pub(super) async fn mount_empty_reference_listing(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"transcriptions":[]})),
        )
        .mount(server)
        .await;
}

pub(super) async fn wait_for_cleanup() {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while cleanup_coordinator("k")
            .running
            .load(std::sync::atomic::Ordering::SeqCst)
            || !active_file_ids("k").is_empty()
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("background cleanup did not finish");
}
/// One whole flow against the mock: upload `f-x`, job `t-x` whose
/// status polls answer `status`, and one delete each expected.
pub(super) async fn mount_flow(server: &MockServer, status: &'static str) {
    Mock::given(method("POST"))
        .and(path("/v1/files"))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({"id":"f-x"})))
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/transcriptions"))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({"id":"t-x"})))
        .expect(1)
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions/t-x"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"status":status})),
        )
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/transcriptions/t-x/transcript"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"text":"hello"})))
        .mount(server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/files/f-x"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(server)
        .await;
}

pub(super) async fn mount_job_delete(server: &MockServer) {
    Mock::given(method("DELETE"))
        .and(path("/v1/transcriptions/t-x"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(server)
        .await;
}

pub(super) async fn wait_for_request(server: &MockServer, verb: &str, at: &str) {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .any(|request| request.method.as_str() == verb && request.url.path() == at)
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the flow never reached the request");
}

/// Runs a flow until it makes the request `verb at`, then drops it the
/// way the outer deadline does.
pub(super) async fn drop_flow_at(server: &MockServer, diarized: bool, verb: &str, at: &str) {
    tokio::select! {
        _ = run_flow(common::http_client(), diarized) => panic!("the flow finished"),
        () = wait_for_request(server, verb, at) => {}
    }
}

pub(super) async fn run_flow(
    client: reqwest::Client,
    diarized: bool,
) -> Result<String, common::SttError> {
    let wav = Path::new("audio.wav");
    if diarized {
        attempt_diarized_once(&client, "k", "stt-async-v6", wav, b"audio", None, None)
            .await
            .map(|transcript| transcript.text)
    } else {
        attempt_typed_once(&client, "k", "stt-async-v6", wav, b"audio", None, None).await
    }
}
/// An upload `f-x` whose create answers only after the flow is gone.
pub(super) async fn mount_late_create(server: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/v1/files"))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({"id":"f-x"})))
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/transcriptions"))
        .respond_with(
            ResponseTemplate::new(201)
                .set_body_json(serde_json::json!({"id":"late-job"}))
                .set_delay(std::time::Duration::from_secs(5)),
        )
        .expect(1)
        .mount(server)
        .await;
}
