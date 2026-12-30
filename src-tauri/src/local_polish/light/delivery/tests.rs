use super::*;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::time::Duration;
use tempfile::TempDir;
use tokio::fs;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const SOURCE_REVISION: &str = "110b0559d8136ab47c59f612eedf3134e7b5ee21";
const MAC_REVISION: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const WINDOWS_REVISION: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const SHARED: [(&str, &[u8]); 5] = [
    ("tokenizer.json", b"tokenizer fixture"),
    ("LICENSE", b"license fixture"),
    ("MODIFIED-WEIGHTS.txt", b"modified weights fixture"),
    ("NOTICE", b"notice fixture"),
    ("GEMMA-TERMS-OF-USE.txt", b"terms fixture"),
];
const MACOS: [(&str, &[u8]); 5] = [
    ("tagger.mlmodelc/weights/weight.bin", b"coreml weights"),
    ("tagger.mlmodelc/model.mil", b"mil"),
    ("tagger.mlmodelc/coremldata.bin", b"coremldata"),
    ("tagger.mlmodelc/metadata.json", b"metadata"),
    ("tagger.mlmodelc/analytics/coremldata.bin", b"analytics"),
];
const WINDOWS: [(&str, &[u8]); 1] = [("tagger.onnx", b"onnx weights")];

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn pinned(files: &[(&str, &[u8])]) -> Value {
    json!(files
        .iter()
        .map(|(name, bytes)| json!({"name": name, "size": bytes.len(), "sha256": hash(bytes)}))
        .collect::<Vec<_>>())
}

fn manifest(host: Option<&str>) -> Value {
    json!({
        "source": host.map(|host| json!({
            "host": host,
            "repository": "IdeaPlexa/light-fixture",
            "revision": SOURCE_REVISION,
        })),
        "shared_files": pinned(&SHARED),
        "platforms": {
            "macos": {"artifact_revision": MAC_REVISION, "files": pinned(&MACOS)},
            "windows_x64": {"artifact_revision": WINDOWS_REVISION, "files": pinned(&WINDOWS)},
        }
    })
}

fn static_json(value: Value) -> &'static str {
    Box::leak(value.to_string().into_boxed_str())
}

fn setup(
    root: &TempDir,
    host: Option<&str>,
    platform: Option<&'static str>,
) -> Arc<LocalLightDelivery> {
    Arc::new(
        LocalLightDelivery::fixture(root.path(), static_json(manifest(host)), platform).unwrap(),
    )
}

fn route(name: &str) -> String {
    format!("/IdeaPlexa/light-fixture/resolve/{SOURCE_REVISION}/{name}")
}

fn files_for(platform: &str) -> Vec<(&'static str, &'static [u8])> {
    let mut files = match platform {
        "macos" => MACOS.to_vec(),
        "windows_x64" => WINDOWS.to_vec(),
        _ => panic!("unknown fixture platform"),
    };
    files.extend(SHARED);
    files
}

async fn serve(server: &MockServer, platform: &str) {
    for (name, body) in files_for(platform) {
        Mock::given(method("GET"))
            .and(path(route(name)))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body.to_vec()))
            .mount(server)
            .await;
    }
}

fn state(delivery: &LocalLightDelivery) -> DeliveryState {
    *delivery.subscribe().borrow()
}

async fn write_files(delivery: &LocalLightDelivery, platform: &str) {
    let destination = delivery.destination();
    for (name, body) in files_for(platform) {
        let path = destination.join(name);
        fs::create_dir_all(path.parent().unwrap()).await.unwrap();
        fs::write(path, body).await.unwrap();
    }
}

fn total_size(platform: &str) -> u64 {
    files_for(platform)
        .iter()
        .map(|(_, bytes)| bytes.len() as u64)
        .sum()
}

#[test]
fn embedded_manifest_pins_the_exact_shared_and_platform_files() {
    let release = artifact::parse_release(artifact::RELEASE).unwrap();
    assert!(release.source().is_none());
    for key in ["macos", "windows_x64"] {
        let artifact = release.delivery_artifact(key).unwrap();
        assert_eq!(artifact.revision.len(), 40);
        assert!(artifact.files.len() > SHARED.len());
        assert!(artifact
            .files
            .iter()
            .all(|file| file.size > 0 && file.sha256.len() == 64));
    }
    let windows = release.delivery_artifact("windows_x64").unwrap();
    assert_eq!(windows.files[0].name, "tagger.onnx");
    assert_eq!(windows.files[0].size, 184_283_780);
    let macos = release.delivery_artifact("macos").unwrap();
    assert_eq!(macos.files[0].name, "tagger.mlmodelc/weights/weight.bin");
}

#[test]
fn release_manifest_rejects_unpinned_or_untrusted_source_fields() {
    assert!(artifact::parse_release(static_json(manifest(Some("https://huggingface.co")))).is_ok());
    for (field, invalid) in [
        ("revision", "main"),
        ("repository", "IdeaPlexa/../other"),
        ("repository", "someone-else/light-fixture"),
        ("host", "https://huggingface.co.example.net"),
    ] {
        let mut wrong = manifest(Some("https://huggingface.co"));
        wrong["source"][field] = json!(invalid);
        assert!(
            artifact::parse_release(static_json(wrong)).is_err(),
            "{field}"
        );
    }
    let mut wrong = manifest(Some("https://huggingface.co"));
    wrong["platforms"]["windows_x64"]["files"][0]["sha256"] = json!("not-a-digest");
    assert!(artifact::parse_release(static_json(wrong)).is_err());
    assert!(accepted_redirect(
        &Url::parse("https://cas-bridge.xethub.hf.co/x").unwrap()
    ));
    assert!(accepted_redirect(
        &Url::parse("https://cdn-lfs-us-1.hf.co/x").unwrap()
    ));
    assert!(accepted_redirect(
        &Url::parse("https://us.aws.cdn.hf.co/x").unwrap()
    ));
    assert!(!accepted_redirect(
        &Url::parse("https://cdn-lfs-us-1.evil.hf.co/x").unwrap()
    ));
    assert!(!accepted_redirect(
        &Url::parse("https://us.aws.cdn.hf.co.evil.net/x").unwrap()
    ));
    assert!(!accepted_redirect(
        &Url::parse("http://huggingface.co/x").unwrap()
    ));
    assert!(!accepted_redirect(
        &Url::parse("https://huggingface.co.example.net/x").unwrap()
    ));
}

#[tokio::test]
async fn unpublished_source_is_unavailable_when_nothing_is_installed() {
    let root = TempDir::new().unwrap();
    let delivery = setup(&root, None, Some("windows_x64"));
    assert_eq!(delivery.refresh().await, DeliveryState::Unavailable);
    assert_eq!(delivery.install_or_repair().await, Err(Error::Unavailable));
    assert_eq!(state(&delivery), DeliveryState::Unavailable);
    assert!(!delivery.destination().exists());
}

#[tokio::test]
async fn repeated_refresh_with_unchanged_state_does_not_wake_subscribers() {
    let root = TempDir::new().unwrap();
    let delivery = setup(&root, None, Some("macos"));
    let mut rx = delivery.subscribe();

    assert_eq!(delivery.refresh().await, DeliveryState::Unavailable);
    assert_eq!(*rx.borrow_and_update(), DeliveryState::Unavailable);
    assert!(!rx.has_changed().unwrap());

    // A second refresh that observes the same state must not mark the watch
    // channel changed (otherwise get_local_light_status -> refresh -> event
    // loops back into UI listeners).
    assert_eq!(delivery.refresh().await, DeliveryState::Unavailable);
    assert!(!rx.has_changed().unwrap());

    write_files(&delivery, "macos").await;
    assert_eq!(delivery.refresh().await, DeliveryState::Ready);
    assert!(rx.has_changed().unwrap());
    assert_eq!(*rx.borrow_and_update(), DeliveryState::Ready);

    assert_eq!(delivery.refresh().await, DeliveryState::Ready);
    assert!(!rx.has_changed().unwrap());
}

#[tokio::test]
async fn unpublished_source_is_ready_after_a_manual_install_verifies() {
    let root = TempDir::new().unwrap();
    let delivery = setup(&root, None, Some("macos"));
    write_files(&delivery, "macos").await;
    assert_eq!(delivery.refresh().await, DeliveryState::Ready);
    assert_eq!(state(&delivery), DeliveryState::Ready);
    assert_eq!(
        fs::read_to_string(
            delivery
                .destination()
                .join(crate::parakeet::download::MARKER)
        )
        .await
        .unwrap(),
        MAC_REVISION
    );
    assert_eq!(delivery.installed_size().await, total_size("macos"));
}

#[tokio::test]
async fn concurrent_refreshes_can_promote_the_same_manual_install() {
    let root = TempDir::new().unwrap();
    let delivery = setup(&root, None, Some("macos"));
    write_files(&delivery, "macos").await;
    assert!(!delivery
        .destination()
        .join(crate::parakeet::download::MARKER)
        .exists());

    let mut tasks = Vec::new();
    for _ in 0..16 {
        tasks.push(tokio::spawn({
            let delivery = delivery.clone();
            async move { delivery.refresh().await }
        }));
    }
    for task in tasks {
        assert_eq!(task.await.unwrap(), DeliveryState::Ready);
    }
    assert_eq!(delivery.refresh().await, DeliveryState::Ready);
    assert_eq!(
        fs::read_to_string(
            delivery
                .destination()
                .join(crate::parakeet::download::MARKER)
        )
        .await
        .unwrap(),
        MAC_REVISION
    );
}

#[tokio::test]
async fn unsupported_platform_is_honest_and_never_downloads() {
    let root = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let delivery = setup(&root, Some(&server.uri()), None);
    assert_eq!(state(&delivery), DeliveryState::Unsupported);
    assert_eq!(delivery.refresh().await, DeliveryState::Unsupported);
    assert_eq!(delivery.install_or_repair().await, Err(Error::Unsupported));
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn download_verify_repair_and_delete_work_against_the_local_server() {
    for platform in ["macos", "windows_x64"] {
        let root = TempDir::new().unwrap();
        let server = MockServer::start().await;
        serve(&server, platform).await;
        let delivery = setup(&root, Some(&server.uri()), Some(platform));
        delivery.install_or_repair().await.unwrap();
        assert_eq!(state(&delivery), DeliveryState::Ready);
        assert_eq!(delivery.refresh().await, DeliveryState::Ready);
        assert_eq!(delivery.installed_size().await, total_size(platform));
        for (name, body) in files_for(platform) {
            assert_eq!(
                fs::read(delivery.destination().join(name)).await.unwrap(),
                body
            );
        }

        let weights = if platform == "macos" {
            "tagger.mlmodelc/weights/weight.bin"
        } else {
            "tagger.onnx"
        };
        fs::write(
            delivery.destination().join(weights),
            vec![0; files_for(platform)[0].1.len()],
        )
        .await
        .unwrap();
        assert_eq!(delivery.refresh().await, DeliveryState::NeedsRepair);
        delivery.install_or_repair().await.unwrap();
        assert_eq!(delivery.refresh().await, DeliveryState::Ready);

        delivery.remove().await.unwrap();
        assert_eq!(state(&delivery), DeliveryState::NotInstalled);
        assert!(!delivery.destination().exists());
    }
}

#[tokio::test]
async fn remote_corruption_never_commits_and_retry_can_install() {
    let root = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(route("tagger.onnx")))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![0; WINDOWS[0].1.len()]))
        .expect(1)
        .mount(&server)
        .await;
    for (name, body) in SHARED {
        Mock::given(method("GET"))
            .and(path(route(name)))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body.to_vec()))
            .mount(&server)
            .await;
    }
    let delivery = setup(&root, Some(&server.uri()), Some("windows_x64"));
    assert_eq!(delivery.install_or_repair().await, Err(Error::Install));
    assert_eq!(state(&delivery), DeliveryState::Failed);
    assert!(!delivery.destination().exists());
    server.reset().await;
    serve(&server, "windows_x64").await;
    delivery.install_or_repair().await.unwrap();
    assert_eq!(delivery.refresh().await, DeliveryState::Ready);
}

#[tokio::test]
async fn cancel_before_transaction_is_polled_makes_no_http_request() {
    let root = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let delivery = setup(&root, Some(&server.uri()), Some("windows_x64"));
    let install = delivery.install_or_repair();
    assert!(matches!(
        state(&delivery),
        DeliveryState::Downloading { .. }
    ));
    delivery.cancel();
    assert_eq!(install.await, Err(Error::Cancelled));
    assert_eq!(state(&delivery), DeliveryState::Cancelled);
    assert!(server.received_requests().await.unwrap().is_empty());
    assert!(!delivery.destination().exists());
}

#[tokio::test]
async fn cancel_during_download_stops_the_transaction() {
    let root = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let (arrived, wait_for_request) = tokio::sync::oneshot::channel();
    let arrived = Mutex::new(Some(arrived));
    Mock::given(method("GET"))
        .and(path(route("tagger.onnx")))
        .respond_with(move |_: &Request| {
            if let Some(tx) = arrived.lock().unwrap().take() {
                let _ = tx.send(());
            }
            ResponseTemplate::new(200).set_delay(Duration::from_secs(8))
        })
        .expect(1)
        .mount(&server)
        .await;
    let delivery = setup(&root, Some(&server.uri()), Some("windows_x64"));
    let install = tokio::spawn({
        let delivery = delivery.clone();
        async move { delivery.install_or_repair().await }
    });
    tokio::time::timeout(Duration::from_secs(5), wait_for_request)
        .await
        .unwrap()
        .unwrap();
    delivery.cancel();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), install)
            .await
            .unwrap()
            .unwrap(),
        Err(Error::Cancelled)
    );
    assert_eq!(state(&delivery), DeliveryState::Cancelled);
    assert!(!delivery.destination().exists());
}

#[tokio::test]
async fn a_second_install_or_install_write_conflict_is_busy() {
    let root = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(route("tagger.onnx")))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_bytes(WINDOWS[0].1.to_vec())
                .set_delay(Duration::from_millis(300)),
        )
        .mount(&server)
        .await;
    for (name, body) in SHARED {
        Mock::given(method("GET"))
            .and(path(route(name)))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body.to_vec()))
            .mount(&server)
            .await;
    }
    let delivery = setup(&root, Some(&server.uri()), Some("windows_x64"));
    let first = delivery.install_or_repair();
    assert_eq!(delivery.install_or_repair().await, Err(Error::Busy));
    first.await.unwrap();

    assert_eq!(state(&delivery), DeliveryState::Ready);
    let write = delivery.installed.clone().try_write_owned().unwrap();
    let requests = server.received_requests().await.unwrap().len();
    assert_eq!(delivery.install_or_repair().await, Err(Error::Busy));
    assert_eq!(state(&delivery), DeliveryState::Ready);
    assert_eq!(server.received_requests().await.unwrap().len(), requests);
    drop(write);
}

#[tokio::test]
async fn engine_readers_are_not_blocked_for_the_whole_download() {
    let root = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let (arrived, wait_for_request) = tokio::sync::oneshot::channel();
    let arrived = Mutex::new(Some(arrived));
    Mock::given(method("GET"))
        .and(path(route("tagger.onnx")))
        .respond_with(move |_: &Request| {
            if let Some(tx) = arrived.lock().unwrap().take() {
                let _ = tx.send(());
            }
            ResponseTemplate::new(200)
                .set_body_bytes(WINDOWS[0].1.to_vec())
                .set_delay(Duration::from_millis(300))
        })
        .mount(&server)
        .await;
    for (name, body) in SHARED {
        Mock::given(method("GET"))
            .and(path(route(name)))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body.to_vec()))
            .mount(&server)
            .await;
    }
    let delivery = setup(&root, Some(&server.uri()), Some("windows_x64"));
    let install = tokio::spawn({
        let delivery = delivery.clone();
        async move { delivery.install_or_repair().await }
    });
    tokio::time::timeout(Duration::from_secs(5), wait_for_request)
        .await
        .unwrap()
        .unwrap();

    let reader = tokio::time::timeout(
        Duration::from_millis(100),
        delivery.installed.clone().read_owned(),
    )
    .await
    .expect("an engine reader can start while model bytes are still downloading");
    drop(reader);

    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), install)
            .await
            .unwrap()
            .unwrap(),
        Ok(())
    );
    assert_eq!(delivery.refresh().await, DeliveryState::Ready);
}
