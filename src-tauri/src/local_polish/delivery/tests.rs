use super::*;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::time::Duration;
use tempfile::TempDir;
use tokio::fs;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const REVISION: &str = "110b0559d8136ab47c59f612eedf3134e7b5ee21";
const FILES: [(&str, &[u8]); 3] = [
    (WEIGHTS, b"GGUF specimen"),
    (
        LICENCE,
        include_bytes!("../../../models/local-polish/LICENSE"),
    ),
    (MODIFIED, b"Voicetypr modified weights"),
];

fn release() -> Value {
    serde_json::from_str(RELEASE).unwrap()
}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn manifest(host: &str) -> Value {
    json!({
        "artifact_revision": "5bcd045be4fd83c4f6d3de72f336cf447fa9b5bd", "runtime_commit": RUNTIME, "prompt_sha256": PROMPT_SHA256,
        "source": {"host": host, "repository": "IdeaPlexa/polish-fixture", "revision": REVISION},
        "files": FILES.map(|(name, bytes)| json!({"name":name,"size":bytes.len(),"sha256":hash(bytes)})),
    })
}

fn static_json(value: Value) -> &'static str {
    Box::leak(value.to_string().into_boxed_str())
}

fn setup(root: &TempDir, host: &str) -> Arc<LocalPolishDelivery> {
    let delivery = Arc::new(
        LocalPolishDelivery::from_manifest(root.path(), static_json(manifest(host))).unwrap(),
    );
    delivery.set_admitted(true);
    delivery
}

fn route(name: &str) -> String {
    format!("/IdeaPlexa/polish-fixture/resolve/{REVISION}/{name}")
}

async fn serve(server: &MockServer) {
    for (name, body) in FILES {
        Mock::given(method("GET"))
            .and(path(route(name)))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body.to_vec()))
            .mount(server)
            .await;
    }
}

fn state(delivery: &LocalPolishDelivery) -> DeliveryState {
    *delivery.subscribe().borrow()
}

async fn verify_error(delivery: &LocalPolishDelivery, expected: Error) {
    assert!(matches!(delivery.verify_for_use().await, Err(actual) if actual == expected));
}

async fn no_transactions(delivery: &LocalPolishDelivery) {
    let mut entries = fs::read_dir(&delivery.root).await.unwrap();
    while let Some(entry) = entries.next_entry().await.unwrap() {
        assert_eq!(entry.file_name(), MODEL);
    }
}

#[test]
fn release_manifest_pins_weights_runtime_prompt_and_license() {
    let pin = ReleaseManifest::parse(RELEASE).unwrap();
    let source = pin.source.as_ref().expect("Local Polish is published");
    assert_eq!(source.host, "https://huggingface.co");
    assert_eq!(source.repository, "ideaplexa/lfm25-350m-r3-q8-gguf");
    assert_eq!(source.revision, "1f91e1cd0384d0a8370fe551be7a766e34bc48de");
    assert_eq!(pin.runtime_commit, RUNTIME);
    assert_eq!(
        pin.prompt_sha256,
        hash(include_bytes!("../../../models/local-polish/prompt.txt"))
    );
    assert_eq!(pin.files[0].name, WEIGHTS);
    assert!(pin.files[0].size >= 379_220_128);
    assert_eq!(
        pin.files[1].sha256,
        "4d28ca14dedc0b3d0fcc2b3339f0e79931faa33874f3d24f522183a8fc70068c"
    );
    let helper: Value =
        serde_json::from_str(include_str!("../../../../sidecar/local-polish/source.json")).unwrap();
    assert_eq!(helper["commit"], pin.runtime_commit);
    for key in ["prompt_sha256", "runtime_commit"] {
        let mut wrong = release();
        wrong[key] = json!("0".repeat(64));
        assert!(ReleaseManifest::parse(static_json(wrong)).is_err());
    }
}

#[test]
fn release_model_has_license_and_modified_weight_notice() {
    let pin = ReleaseManifest::parse(RELEASE).unwrap();
    let license = include_bytes!("../../../models/local-polish/LICENSE");
    let notice = include_bytes!("../../../models/local-polish/MODIFIED-WEIGHTS.txt");
    assert_eq!(pin.files[1].size, license.len() as u64);
    assert_eq!(pin.files[1].sha256, hash(license));
    assert_eq!(pin.files[2].size, notice.len() as u64);
    assert_eq!(pin.files[2].sha256, hash(notice));
    let text = std::str::from_utf8(notice).unwrap();
    assert!(text.starts_with("MODIFIED WEIGHTS - IDEAPLEXA R3 DERIVATIVE"));
    assert!(text.contains("IdeaPlexa prepared this derivative") && text.contains("Liquid AI"));
    assert!(text.contains("9921cd4d82c0e3986887aa4b376f9446729ef8a3"));
    for idx in [1, 2] {
        let mut wrong = release();
        wrong["files"].as_array_mut().unwrap().remove(idx);
        assert!(ReleaseManifest::parse(static_json(wrong)).is_err());
    }
}

#[tokio::test]
async fn local_polish_manifest_revision_and_hash_required() {
    let root = TempDir::new().unwrap();
    let mut unpublished_manifest = release();
    unpublished_manifest["source"] = Value::Null;
    let unpublished = Arc::new(
        LocalPolishDelivery::from_manifest(root.path(), static_json(unpublished_manifest)).unwrap(),
    );
    unpublished.set_admitted(true);
    assert_eq!(
        unpublished.install_or_repair().await,
        Err(Error::Unavailable)
    );
    let source = manifest("https://huggingface.co");
    assert!(ReleaseManifest::parse(static_json(source.clone())).is_ok());
    for (field, invalid) in [
        ("revision", "main"),
        ("repository", "IdeaPlexa/../other"),
        ("host", "https://huggingface.co.example.net"),
    ] {
        let mut wrong = source.clone();
        wrong["source"][field] = json!(invalid);
        assert!(ReleaseManifest::parse(static_json(wrong)).is_err());
    }
    let mut wrong = source;
    wrong["files"][0]["sha256"] = json!("not-a-digest");
    assert!(ReleaseManifest::parse(static_json(wrong)).is_err());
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
async fn disabling_labs_clears_pending_install_without_uninstalling_asr() {
    let root = TempDir::new().unwrap();
    let asr = root.path().join("parakeet-models");
    fs::create_dir(&asr).await.unwrap();
    fs::write(asr.join("kept.onnx"), b"not touched")
        .await
        .unwrap();
    let server = MockServer::start().await;
    let (arrived, wait_for_request) = tokio::sync::oneshot::channel();
    let arrived = Mutex::new(Some(arrived));
    Mock::given(method("GET"))
        .and(path(route(WEIGHTS)))
        .respond_with(move |_: &Request| {
            if let Some(tx) = arrived.lock().unwrap().take() {
                let _ = tx.send(());
            }
            ResponseTemplate::new(200).set_delay(Duration::from_secs(8))
        })
        .expect(1)
        .mount(&server)
        .await;
    let delivery = setup(&root, &server.uri());
    let install = tokio::spawn({
        let delivery = delivery.clone();
        async move { delivery.install_or_repair().await }
    });
    tokio::time::timeout(Duration::from_secs(5), wait_for_request)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        state(&delivery),
        DeliveryState::Downloading { .. }
    ));
    install.abort();
    assert!(install.await.unwrap_err().is_cancelled());
    delivery.set_admitted(false);
    assert_eq!(state(&delivery), DeliveryState::Unavailable);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if delivery.admission.lock().unwrap().pending.is_none() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    delivery.set_admitted(true);
    assert_eq!(state(&delivery), DeliveryState::Unchecked);
    verify_error(&delivery, Error::NotInstalled).await;
    assert!(!delivery.destination().exists());
    no_transactions(&delivery).await;
    assert_eq!(
        fs::read(asr.join("kept.onnx")).await.unwrap(),
        b"not touched"
    );
}

#[tokio::test]
async fn local_polish_works_offline_after_verified_install() {
    let root = TempDir::new().unwrap();
    let server = MockServer::start().await;
    serve(&server).await;
    let uri = server.uri();
    let delivery = setup(&root, &uri);
    delivery.install_or_repair().await.unwrap();
    assert_eq!(state(&delivery), DeliveryState::Ready);
    drop(delivery);
    drop(server);
    let restarted = setup(&root, &uri);
    let model = restarted.verify_for_use().await.unwrap();
    assert_eq!(fs::read(model.path()).await.unwrap(), FILES[0].1);
    assert_eq!(restarted.remove().await, Err(Error::Busy));
    drop(model);
    restarted.remove().await.unwrap();
    verify_error(&restarted, Error::NotInstalled).await;
}

#[tokio::test]
async fn same_size_corruption_is_never_used_and_repair_replaces_it() {
    let root = TempDir::new().unwrap();
    let server = MockServer::start().await;
    serve(&server).await;
    let delivery = setup(&root, &server.uri());
    delivery.install_or_repair().await.unwrap();
    fs::write(
        delivery.destination().join(WEIGHTS),
        vec![0; FILES[0].1.len()],
    )
    .await
    .unwrap();
    verify_error(&delivery, Error::Corrupt).await;
    assert_eq!(state(&delivery), DeliveryState::NeedsRepair);
    delivery.install_or_repair().await.unwrap();
    assert!(delivery.verify_for_use().await.is_ok());
    assert_eq!(server.received_requests().await.unwrap().len(), 6);
    no_transactions(&delivery).await;
}

#[tokio::test]
async fn remote_corruption_never_commits_and_retry_can_install() {
    let root = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(route(WEIGHTS)))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![0; FILES[0].1.len()]))
        .expect(1)
        .mount(&server)
        .await;
    let delivery = setup(&root, &server.uri());
    assert_eq!(delivery.install_or_repair().await, Err(Error::Install));
    assert_eq!(state(&delivery), DeliveryState::Failed);
    assert!(!delivery.destination().exists());
    no_transactions(&delivery).await;
    server.reset().await;
    serve(&server).await;
    delivery.install_or_repair().await.unwrap();
    assert!(delivery.verify_for_use().await.is_ok());
}

#[tokio::test]
async fn cancel_before_transaction_is_polled_makes_no_http_request() {
    let root = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let delivery = setup(&root, &server.uri());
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
async fn recovery_keeps_previous_model_after_interrupted_revision_upgrade() {
    let root = TempDir::new().unwrap();
    let server = MockServer::start().await;
    serve(&server).await;
    let original = setup(&root, &server.uri());
    original.install_or_repair().await.unwrap();
    let destination = original.destination();
    let backup = original.root.join(format!(".replaced-{MODEL}-fixture"));
    fs::rename(&destination, &backup).await.unwrap();
    fs::create_dir(&destination).await.unwrap();
    fs::write(destination.join(WEIGHTS), b"interrupted new revision")
        .await
        .unwrap();
    let mut newer = manifest(&server.uri());
    newer["artifact_revision"] = json!("0".repeat(40));
    let updater =
        Arc::new(LocalPolishDelivery::from_manifest(root.path(), static_json(newer)).unwrap());
    updater.recover().await.unwrap();
    assert!(original.verify_for_use().await.is_ok());
    assert!(!backup.exists());
}

#[tokio::test]
async fn install_write_conflict_is_busy_without_changing_the_ready_state() {
    let root = TempDir::new().unwrap();
    let server = MockServer::start().await;
    serve(&server).await;
    let delivery = setup(&root, &server.uri());
    delivery.install_or_repair().await.unwrap();
    assert_eq!(state(&delivery), DeliveryState::Ready);

    let write = delivery.installed.clone().try_write_owned().unwrap();
    let requests = server.received_requests().await.unwrap().len();
    assert_eq!(delivery.install_or_repair().await, Err(Error::Busy));
    assert_eq!(state(&delivery), DeliveryState::Ready);
    assert_eq!(server.received_requests().await.unwrap().len(), requests);
    drop(write);
}

#[tokio::test]
async fn readers_are_not_blocked_for_the_whole_download() {
    let root = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let (arrived, wait_for_request) = tokio::sync::oneshot::channel();
    let arrived = Mutex::new(Some(arrived));
    Mock::given(method("GET"))
        .and(path(route(WEIGHTS)))
        .respond_with(move |_: &Request| {
            if let Some(tx) = arrived.lock().unwrap().take() {
                let _ = tx.send(());
            }
            ResponseTemplate::new(200)
                .set_body_bytes(FILES[0].1.to_vec())
                .set_delay(Duration::from_millis(300))
        })
        .mount(&server)
        .await;
    for (name, body) in FILES.iter().copied().skip(1) {
        Mock::given(method("GET"))
            .and(path(route(name)))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body.to_vec()))
            .mount(&server)
            .await;
    }
    let delivery = setup(&root, &server.uri());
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
    .expect("a reader can start while model bytes are still downloading");
    drop(reader);

    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), install)
            .await
            .unwrap()
            .unwrap(),
        Ok(())
    );
    assert!(delivery.verify_for_use().await.is_ok());
}
