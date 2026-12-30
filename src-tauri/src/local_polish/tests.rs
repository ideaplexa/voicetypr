use super::*;
use serde_json::json;
use std::net::SocketAddr;
use std::path::Path;
use std::process::Stdio;
use tokio::process::{Child, Command};
use wiremock::matchers::{body_json, header, method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

pub(super) const KEY: &str = "fixture-loopback-token";

fn worker(supported: bool) -> LocalPolishWorker {
    LocalPolishWorker::at("does-not-exist".into(), "unused".into(), supported)
}

pub(super) fn owned_process() -> Child {
    #[cfg(target_os = "windows")]
    let mut child = {
        let exe = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/ping.exe");
        let mut command = Command::new(exe);
        command.args(["-n", "90", "127.0.0.1"]);
        command.creation_flags(0x0800_0000);
        command
    };
    #[cfg(not(target_os = "windows"))]
    let mut child = {
        let mut command = Command::new("/bin/sleep");
        command.arg("90");
        command
    };
    child
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap()
}

async fn park(worker: &LocalPolishWorker, mock: &MockServer) -> u32 {
    let SocketAddr::V4(address) = *mock.address() else {
        panic!("expected a loopback IPv4 fixture");
    };
    let child = owned_process();
    let pid = child.id().unwrap();
    let server = Server::test_server(child, address, KEY.to_string());
    let mut slot = worker.0.slot.lock().await;
    LocalPolishWorker::park(&worker.0, &mut slot, server);
    pid
}

#[cfg(unix)]
pub(super) fn assert_reaped(pid: u32) {
    assert_eq!(unsafe { libc::kill(pid as i32, 0) }, -1);
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ESRCH)
    );
}

#[cfg(windows)]
pub(super) fn assert_reaped(pid: u32) {
    let output = std::process::Command::new(
        PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/tasklist.exe"),
    )
    .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
    .output()
    .unwrap();
    assert!(output.status.success());
    assert!(!String::from_utf8_lossy(&output.stdout).contains(&format!("\",\"{pid}\",\"")));
}

pub(super) async fn protocol(mock: &MockServer, final_reply: ResponseTemplate) {
    Mock::given(method("POST"))
        .and(path("/apply-template"))
        .and(header("authorization", format!("Bearer {KEY}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"prompt":"templated"})))
        .expect(1)
        .mount(mock)
        .await;
    Mock::given(method("POST"))
        .and(path("/tokenize"))
        .and(header("authorization", format!("Bearer {KEY}")))
        .and(body_json(
            json!({"content":"templated","add_special":true,"parse_special":true}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"tokens":[1,2,6]})))
        .expect(1)
        .mount(mock)
        .await;
    Mock::given(method("POST"))
        .and(path("/completion"))
        .and(header("authorization", format!("Bearer {KEY}")))
        .and(|r: &Request| {
            r.body_json::<serde_json::Value>().is_ok_and(|j| {
                j["prompt"] == json!([1, 2, 6])
                    && j["cache_prompt"] == true
                    && j["logit_bias"] == json!({"2": false})
                    && j["ignore_eos"] == false
                    && j["stop"] == json!([])
            })
        })
        .respond_with(final_reply)
        .expect(1)
        .mount(mock)
        .await;
}

#[tokio::test]
async fn unsupported_cpu_never_spawns_local_polish() {
    let worker = worker(false);
    let result = worker
        .complete(1, "system", "text", &CancellationToken::new())
        .await;
    assert_eq!(result, Err(Error::Unsupported));
    assert!(worker.0.slot.lock().await.is_none());
    assert_eq!(*worker.0.latest.borrow(), None);
}

#[tokio::test]
async fn local_polish_child_is_loopback_only_and_requires_auth() {
    let launch = server::command(
        Path::new("helper"),
        Path::new("model"),
        Path::new("token-file"),
    );
    let args: Vec<_> = launch
        .as_std()
        .get_args()
        .filter_map(|s| s.to_str())
        .collect();
    assert!(args.windows(2).any(|p| p == ["--host", "127.0.0.1"]));
    assert!(args.windows(2).any(|p| p == ["--port", "0"]));
    assert!(args
        .windows(2)
        .any(|p| p == ["--api-key-file", "token-file"]));
    assert!(args.windows(2).any(|p| p == ["--parallel", "1"]));
    assert!(
        server::socket_from_startup("srv  server_on_li: listening on http://0.0.0.0:123").is_none()
    );
    assert!(
        server::socket_from_startup("srv  server_on_li: listening on http://127.0.0.1:123")
            .is_some()
    );

    let mock = MockServer::start().await;
    protocol(
        &mock,
        ResponseTemplate::new(200).set_body_json(json!({
            "content": "Cleaned.", "tokens": [172,7], "stop_type": "eos", "truncated": false,
        })),
    )
    .await;
    let worker = worker(true);
    let pid = park(&worker, &mock).await;
    let result = worker
        .complete(1, "system", "text", &CancellationToken::new())
        .await;
    assert_eq!(result.as_deref(), Ok("Cleaned."));
    worker.shutdown().await;
    assert_reaped(pid);
}

#[tokio::test]
async fn local_polish_timeout_reaps_only_owned_child() {
    let mock = MockServer::start().await;
    protocol(
        &mock,
        ResponseTemplate::new(200).set_delay(Duration::from_secs(8)),
    )
    .await;
    let mut worker = worker(true);
    Arc::get_mut(&mut worker.0).unwrap().generation_timeout = Duration::from_secs(2);
    let pid = park(&worker, &mock).await;
    let mut other = owned_process();

    let result = worker
        .complete(1, "system", "text", &CancellationToken::new())
        .await;
    assert_eq!(result, Err(Error::Timeout));
    assert_reaped(pid);
    assert!(other.try_wait().unwrap().is_none());
    other.kill().await.unwrap();

    let idle_pid = park(&worker, &mock).await;
    worker.shutdown().await;
    assert_reaped(idle_pid);
}

#[tokio::test]
async fn obsolete_local_polish_result_cannot_paste() {
    let mock = MockServer::start().await;
    let (arrived, wait_for_request) = tokio::sync::oneshot::channel();
    let arrived = std::sync::Mutex::new(Some(arrived));
    Mock::given(method("POST"))
        .and(path("/apply-template"))
        .respond_with(move |_: &Request| {
            if let Some(tx) = arrived.lock().unwrap().take() {
                let _ = tx.send(());
            }
            ResponseTemplate::new(200).set_delay(Duration::from_secs(8))
        })
        .expect(1)
        .mount(&mock)
        .await;
    let worker = worker(true);
    let pid = park(&worker, &mock).await;
    let first = tokio::spawn({
        let worker = worker.clone();
        async move {
            worker
                .complete(1, "system", "old take", &CancellationToken::new())
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(5), wait_for_request)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        worker
            .complete(2, "system", "new take", &CancellationToken::new())
            .await,
        Err(Error::Start)
    );
    assert_eq!(first.await.unwrap(), Err(Error::Obsolete));
    assert_reaped(pid);
    assert_eq!(
        worker
            .complete(1, "system", "old take", &CancellationToken::new())
            .await,
        Err(Error::Obsolete)
    );
}

#[tokio::test]
async fn local_polish_diagnostics_never_contain_text() {
    let mock = MockServer::start().await;
    let marker = "PRIVATE-INPUT-OR-RESPONSE";
    protocol(&mock, ResponseTemplate::new(500).set_body_string(marker)).await;
    let worker = worker(true);
    park(&worker, &mock).await;
    let error = worker
        .complete(1, marker, marker, &CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(error, Error::Response);
    assert!(!format!("{error} {error:?}").contains(marker));
}
