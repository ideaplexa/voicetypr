use super::support::*;
use crate::account::sync::lan::{Failure, Request, TestHost};
use serde_json::{json, Value};
use voicetypr_core::sync_profile::writing_setting_id;

struct Host {
    password: Option<String>,
    license: Arc<RwLock<RuntimeLicenseCache>>,
    replica: Mutex<TestHost>,
}

impl ServerContext for Host {
    fn get_model_name(&self) -> String {
        "base".into()
    }
    fn get_server_name(&self) -> String {
        "desktop".into()
    }
    fn get_password(&self) -> Option<String> {
        self.password.clone()
    }
    fn license_cache(&self) -> Arc<RwLock<RuntimeLicenseCache>> {
        self.license.clone()
    }
    fn transcribe(
        &self,
        _: &[u8],
        _: Option<&str>,
        _: Option<&str>,
    ) -> Result<TranscriptionResult, String> {
        panic!("sync must not run a transcription")
    }
    async fn sync_profile(&self, request: Request) -> Result<Value, Failure> {
        self.replica.lock().unwrap().exchange(request)
    }
}

type Routes = warp::filters::BoxedFilter<(warp::reply::Response,)>;
fn routes(password: Option<&str>, licensed: bool) -> Routes {
    let host = Host {
        password: password.map(str::to_owned),
        license: if licensed {
            licensed_host_cache()
        } else {
            Arc::new(RwLock::new(RuntimeLicenseCache::Failed))
        },
        replica: Mutex::default(),
    };
    create_routes(
        Arc::new(host),
        test_transcription_guard(),
        test_client_activity(),
    )
}

const PULL: &str = "/api/v1/sync/pull";
const PUSH: &str = "/api/v1/sync/push";
const KEY: &str = "test-host-key";

fn setting(field: &str, value: bool, wall: u64) -> Value {
    json!({"schema_version":2,"kind":"writing_setting","id":writing_setting_id(field),
        "payload":{"field_key":field,"value":value},"tombstone":false,
        "hlc":{"wall_ms":wall,"counter":0,"device_id":"phone"}})
}

async fn pull(routes: &Routes, suffix: &str) -> Value {
    let result = warp::test::request()
        .path(&format!("{PULL}{suffix}"))
        .header(AUTH_HEADER, KEY)
        .reply(routes)
        .await;
    assert_eq!(result.status(), 200);
    assert_eq!(result.headers()["cache-control"], "no-store");
    serde_json::from_slice(result.body()).unwrap()
}

fn push(records: Value) -> warp::test::RequestBuilder {
    warp::test::request()
        .method("POST")
        .path(PUSH)
        .header(AUTH_HEADER, KEY)
        .json(&json!({"records":records}))
}

#[tokio::test]
async fn password_and_license_are_required_before_decoding_either_route() {
    for (password, key, licensed, status) in [
        (None, KEY, true, 403),
        (Some(""), KEY, true, 403),
        (Some(KEY), "", true, 401),
        (Some(KEY), "wrong", true, 401),
        (Some(KEY), KEY, false, 403),
    ] {
        let routes = routes(password, licensed);
        for (method, path) in [("GET", PULL), ("POST", PUSH)] {
            let mut request = warp::test::request().method(method).path(path);
            if !key.is_empty() {
                request = request.header(AUTH_HEADER, key);
            }
            assert_eq!(
                request.body("invalid").reply(&routes).await.status(),
                status
            );
        }
    }
}

#[tokio::test]
async fn shared_auth_limiter_applies_across_sync_and_transcription() {
    let routes = routes(Some(KEY), true);
    for _ in 0..5 {
        assert_eq!(
            warp::test::request()
                .path(PULL)
                .reply(&routes)
                .await
                .status(),
            401
        );
    }
    let response = warp::test::request()
        .method("POST")
        .path("/api/v1/transcribe")
        .header(AUTH_HEADER, KEY)
        .reply(&routes)
        .await;
    assert_eq!(response.status(), 429);
    assert!(response.headers().contains_key("retry-after"));
}

#[tokio::test]
async fn mixed_private_or_oversized_batches_leave_no_partial_record_or_error_detail() {
    let routes = routes(Some(KEY), true);
    let valid = setting("spoken_punctuation", true, 10);
    for key in ["openAIApiKey", "transcript", "client_secret"] {
        let mut bad = setting("voice_commands", true, 11);
        bad["payload"]["nested"] = json!([{(key):"private-canary"}]);
        let result = push(json!([valid, bad])).reply(&routes).await;
        assert_eq!(result.status(), 400);
        assert!(result.body().is_empty());
    }
    let oversized = warp::test::request()
        .method("POST")
        .path(PUSH)
        .header(AUTH_HEADER, KEY)
        .body(vec![b' '; 256 * 1024 + 1])
        .reply(&routes)
        .await;
    assert_eq!(oversized.status(), 413);
    assert_eq!(pull(&routes, "").await["records"], json!([]));
}

#[tokio::test]
async fn both_orders_converge_and_paginate_winners_without_replaying_old_writes() {
    let old = setting("spoken_punctuation", false, 10);
    let new = setting("spoken_punctuation", true, 11);
    let other = setting("voice_commands", true, 12);
    for batch in [json!([old, new, other]), json!([other, new, old])] {
        let routes = routes(Some(KEY), true);
        let response = push(batch).reply(&routes).await;
        assert_eq!(response.status(), 200);
        let body: Value = serde_json::from_slice(response.body()).unwrap();
        assert_eq!(body["applied"], 2);
        let first = pull(&routes, "?limit=1").await;
        assert_eq!(first["has_more"], true);
        let second = pull(
            &routes,
            &format!("?since={}", first["cursor"].as_str().unwrap()),
        )
        .await;
        assert_eq!(second["has_more"], false);
        let records = [&first["records"][0], &second["records"][0]];
        assert!(records.contains(&&new) && records.contains(&&other));
        let replay = push(json!([old])).reply(&routes).await;
        let reply: Value = serde_json::from_slice(replay.body()).unwrap();
        assert_eq!(reply["server_records"], json!([new]));
        assert_eq!(reply["ignored"], 1);
        assert_eq!(pull(&routes, "?since=2").await["records"], json!([]));
    }
}

#[tokio::test]
async fn policy_disables_sync_even_with_a_valid_password() {
    use crate::enterprise_policy::{override_for_test, EnterprisePolicy};
    let routes = routes(Some(KEY), true);
    for policy in [
        EnterprisePolicy {
            local_only: true,
            ..Default::default()
        },
        EnterprisePolicy {
            disable_sync: true,
            ..Default::default()
        },
    ] {
        let _policy = override_for_test(policy);
        assert_eq!(push(json!([])).reply(&routes).await.status(), 403);
    }
}

#[tokio::test]
async fn pinned_listener_round_trips_a_snippet_and_its_tombstone() {
    use crate::tls::sharing;
    use voicetypr_core::sync_profile::snippet_id;
    let (acceptor, pin) = sharing::load("fixture1", None, |_| Ok(())).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let incoming = crate::remote::lifecycle::tls_incoming(listener, acceptor);
    let task = tokio::spawn(
        warp::serve(routes(Some(KEY), true))
            .serve_incoming_with_graceful_shutdown(incoming, std::future::pending()),
    );
    let client = reqwest::Client::builder()
        .no_proxy()
        .https_only(true)
        .tls_backend_preconfigured(sharing::pinned(&pin).unwrap())
        .build()
        .unwrap();
    let snippet = crate::writing::Snippet {
        trigger: "my sign".into(),
        body: "Regards".into(),
        enabled: true,
        ..Default::default()
    };
    let mut record = json!({"schema_version":2,"kind":"snippet","id":snippet_id(&snippet),
        "payload":snippet,"tombstone":false,"hlc":{"wall_ms":20,"counter":0,"device_id":"phone"}});
    for deleted in [false, true] {
        if deleted {
            record["tombstone"] = json!(true);
            record["hlc"]["wall_ms"] = json!(21);
            record.as_object_mut().unwrap().remove("payload");
        }
        let response = client
            .post(format!("https://{address}{PUSH}"))
            .header(AUTH_HEADER, KEY)
            .json(&json!({"records":[record]}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        let page: Value = client
            .get(format!("https://{address}{PULL}"))
            .header(AUTH_HEADER, KEY)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(page["records"], json!([record]));
    }
    task.abort();
}
