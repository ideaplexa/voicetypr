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
    proxy_task: Option<tokio::task::JoinHandle<()>>,
    gates: Vec<ResponseGate>,
}

#[derive(Clone)]
pub(super) struct ResponseGate {
    entered_flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
    entered: std::sync::Arc<tokio::sync::Notify>,
    released: std::sync::Arc<std::sync::atomic::AtomicBool>,
    release: std::sync::Arc<tokio::sync::Notify>,
}

impl ResponseGate {
    pub(super) fn new() -> Self {
        Self {
            entered_flag: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            entered: std::sync::Arc::new(tokio::sync::Notify::new()),
            released: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            release: std::sync::Arc::new(tokio::sync::Notify::new()),
        }
    }

    pub(super) fn release(&self) {
        self.released
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.release.notify_waiters();
    }

    pub(super) async fn wait_entered(&self) {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let notified = self.entered.notified();
                if self.entered_flag.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                notified.await;
            }
        })
        .await
        .expect("gated request never arrived");
    }

    async fn wait_release(&self) {
        self.entered_flag
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.entered.notify_waiters();
        loop {
            let notified = self.release.notified();
            if self.released.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            notified.await;
        }
    }
}

pub(super) struct GateRule {
    pub(super) verb: &'static str,
    pub(super) path: &'static str,
    pub(super) auth: Option<&'static str>,
    pub(super) gate: ResponseGate,
}

impl BaseOverrideGuard {
    pub(super) async fn install(server: &MockServer) -> Self {
        let lock = FLOW_TEST_LOCK.lock().await;
        OWNED_RECORDS.lock().unwrap().clear();
        AMBIGUOUS_UPLOADS.lock().unwrap().clear();
        CLEANUP_COORDINATORS.lock().unwrap().clear();
        set_base_url_override(Some(format!("{}/v1", server.uri())));
        Self {
            _lock: lock,
            proxy_task: None,
            gates: Vec::new(),
        }
    }

    pub(super) async fn install_gate(
        server: &MockServer,
        verb: &'static str,
        path: &'static str,
        auth: Option<&'static str>,
    ) -> (Self, ResponseGate) {
        let gate = ResponseGate::new();
        let guard = Self::install_gated(
            server,
            vec![GateRule {
                verb,
                path,
                auth,
                gate: gate.clone(),
            }],
        )
        .await;
        (guard, gate)
    }

    /// Routes requests through a tiny local async proxy to `server`, pausing
    /// matching responses on their `ResponseGate` after `server` has recorded
    /// the request. Eliminates multi-second `set_delay` sleeps and races.
    pub(super) async fn install_gated(server: &MockServer, rules: Vec<GateRule>) -> Self {
        use warp::Filter;
        let lock = FLOW_TEST_LOCK.lock().await;
        OWNED_RECORDS.lock().unwrap().clear();
        AMBIGUOUS_UPLOADS.lock().unwrap().clear();
        CLEANUP_COORDINATORS.lock().unwrap().clear();
        let gates = rules.iter().map(|r| r.gate.clone()).collect();
        let rules = std::sync::Arc::new(rules);
        let upstream = server.uri();
        let client = reqwest::Client::new();
        let route = warp::any()
            .and(warp::method())
            .and(warp::path::full())
            .and(
                warp::query::raw()
                    .map(Some)
                    .or(warp::any().map(|| None))
                    .unify(),
            )
            .and(warp::header::headers_cloned())
            .and(warp::body::bytes())
            .and_then(
                move |verb: warp::http::Method,
                      full_path: warp::path::FullPath,
                      query: Option<String>,
                      headers: warp::http::HeaderMap,
                      body: bytes::Bytes| {
                    let rules = rules.clone();
                    let upstream = upstream.clone();
                    let client = client.clone();
                    async move {
                        let req_path = full_path.as_str().to_string();
                        let url = match query {
                            Some(q) if !q.is_empty() => format!("{upstream}{req_path}?{q}"),
                            _ => format!("{upstream}{req_path}"),
                        };
                        let req_method = reqwest::Method::from_bytes(verb.as_str().as_bytes())
                            .expect("valid HTTP method");
                        let mut builder = client.request(req_method, &url);
                        let mut auth_header = None;
                        for (name, value) in &headers {
                            if name.as_str().eq_ignore_ascii_case("host")
                                || name.as_str().eq_ignore_ascii_case("content-length")
                            {
                                continue;
                            }
                            if name.as_str().eq_ignore_ascii_case("authorization") {
                                auth_header = value.to_str().ok().map(str::to_owned);
                            }
                            builder = builder.header(name.as_str(), value.as_bytes());
                        }
                        let resp = builder
                            .body(body)
                            .send()
                            .await
                            .expect("proxy upstream request failed");
                        let status = resp.status().as_u16();
                        let resp_headers: Vec<(String, Vec<u8>)> = resp
                            .headers()
                            .iter()
                            .filter(|(n, _)| {
                                !n.as_str().eq_ignore_ascii_case("transfer-encoding")
                                    && !n.as_str().eq_ignore_ascii_case("content-length")
                            })
                            .map(|(n, v)| (n.as_str().to_string(), v.as_bytes().to_vec()))
                            .collect();
                        let resp_body = resp.bytes().await.unwrap_or_default();
                        if let Some(rule) = rules.iter().find(|r| {
                            r.verb == verb.as_str()
                                && r.path == req_path
                                && r.auth.is_none_or(|a| auth_header.as_deref() == Some(a))
                        }) {
                            rule.gate.wait_release().await;
                        }
                        let mut out = warp::http::Response::builder().status(status);
                        for (n, v) in resp_headers {
                            out = out.header(n.as_str(), v.as_slice());
                        }
                        Ok::<_, std::convert::Infallible>(
                            out.body(resp_body.to_vec()).expect("valid HTTP response"),
                        )
                    }
                },
            );
        let (addr, fut) = warp::serve(route).bind_ephemeral(([127, 0, 0, 1], 0));
        let proxy_task = tokio::spawn(fut);
        set_base_url_override(Some(format!("http://{addr}/v1")));
        Self {
            _lock: lock,
            proxy_task: Some(proxy_task),
            gates,
        }
    }
}

impl Drop for BaseOverrideGuard {
    fn drop(&mut self) {
        for gate in &self.gates {
            gate.release();
        }
        if let Some(task) = self.proxy_task.take() {
            task.abort();
        }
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

pub(super) async fn wait_until_key_idle(key: &str) {
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while cleanup_coordinator(key)
            .running
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("background drain did not finish");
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
