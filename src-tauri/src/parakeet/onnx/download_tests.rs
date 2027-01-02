use super::*;
use crate::parakeet::download::test_support::{server, write_complete_test_model, TEST_FILES};
use crate::parakeet::download::{download_with_hook, PublishPoint, MARKER};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

#[test]
fn every_onnx_model_is_pinned_by_size_and_hash_in_its_own_folder() {
    let hex = |value: &str, length: usize| {
        value.len() == length && value.bytes().all(|byte| byte.is_ascii_hexdigit())
    };
    let earlier = V3.earlier.unwrap();
    assert_eq!(
        earlier.published.repository,
        "istupakov/parakeet-tdt-0.6b-v3-onnx"
    );
    assert!(hex(earlier.published.revision, 40));
    assert_eq!(total_size(earlier.files), 670_479_942);
    assert!(V3.ours.is_some() && ULTRA.ours.is_some() && ULTRA.is_available());
    assert!(ULTRA.earlier.is_none());
    assert_eq!((V3.size(), ULTRA.size()), (948_100_165, 948_100_405));
    // The names the ONNX session loads.
    let names = [
        "encoder-model.int8.onnx",
        "decoder_joint-model.int8.onnx",
        "vocab.txt",
    ];
    for model in MODELS {
        assert_eq!(super::model(model.id).map(|found| found.id), Some(model.id));
        if let Some(ours) = model.ours {
            assert!(ours.host.starts_with("https://"));
            assert!(hex(ours.revision, 40));
            assert!(!ours.repository.starts_with("istupakov/"));
        }
        assert_eq!(model.files.len(), names.len());
        for (file, name) in model.files.iter().zip(names) {
            assert_eq!(file.name, name);
            assert!(file.size > 0);
            assert!(hex(file.sha256, 64));
        }
    }
    for (file, name) in earlier.files.iter().zip(names) {
        assert_eq!(file.name, name);
        assert!(hex(file.sha256, 64));
    }
    assert_ne!(V3.files[0].sha256, ULTRA.files[0].sha256);
    assert_ne!(V3.files[1].sha256, ULTRA.files[1].sha256);
    assert_eq!(V3.files[2].sha256, ULTRA.files[2].sha256);
    let root = Path::new("models");
    assert_ne!(V3.directory(root), ULTRA.directory(root));
    assert!(super::model("parakeet-tdt-0.6b-v2").is_none());
}

const OLD_REVISION: &str = "0123456789abcdef0123456789abcdef01234567";
const NEW_REVISION: &str = "fedcba9876543210fedcba9876543210fedcba98";
// Every earlier file holds b"ol"; the test server serves it under /old/.
const OLD_FILES: [ModelFile; 3] = [
    ModelFile {
        name: "encoder-model.int8.onnx",
        size: 2,
        sha256: "e20882595488fa4f5a9ecf837ef7e2d220e9898cac625f1163dba2c1c7ec56f7",
    },
    ModelFile {
        name: "decoder_joint-model.int8.onnx",
        size: 2,
        sha256: "e20882595488fa4f5a9ecf837ef7e2d220e9898cac625f1163dba2c1c7ec56f7",
    },
    ModelFile {
        name: "vocab.txt",
        size: 2,
        sha256: "e20882595488fa4f5a9ecf837ef7e2d220e9898cac625f1163dba2c1c7ec56f7",
    },
];
/// V3's shape at test scale, once our export is published.
const MIGRATING: OnnxModel = OnnxModel {
    id: MODEL_ID,
    ours: Some(Published {
        host: "https://example.invalid",
        repository: "voicetypr/test",
        revision: NEW_REVISION,
    }),
    files: &TEST_FILES,
    earlier: Some(Release {
        published: Published {
            host: "https://example.invalid",
            repository: "earlier/test",
            revision: OLD_REVISION,
        },
        files: &OLD_FILES,
    }),
};
/// The same model before our export is published: today's behaviour.
const UNPUBLISHED: OnnxModel = OnnxModel {
    ours: None,
    ..MIGRATING
};

async fn write_earlier_download(directory: &Path) {
    fs::create_dir_all(directory).await.unwrap();
    for file in OLD_FILES {
        fs::write(directory.join(file.name), b"ol").await.unwrap();
    }
    fs::write(directory.join(MARKER), OLD_REVISION)
        .await
        .unwrap();
}

fn earlier_download_intact(directory: &Path) -> bool {
    is_downloaded(directory, OLD_REVISION, &OLD_FILES)
        && std::fs::read(directory.join(OLD_FILES[0].name)).unwrap() == b"ol"
}

async fn update(
    root: &Path,
    url: &str,
    cancel: Arc<AtomicBool>,
    stall: Duration,
    hook: impl Fn(PublishPoint),
) -> Result<(), String> {
    download_with_hook(
        DownloadRequest {
            client: &Client::new(),
            root,
            manifest: &MIGRATING.manifest().unwrap(),
            operation_lock: &tokio::sync::Mutex::new(()),
            gate: &tokio::sync::Mutex::new(()),
            cancel,
            stall,
        },
        |name| format!("{url}/{name}"),
        async {},
        |_, _| {},
        hook,
    )
    .await
}

fn no_transactions_left(root: &Path) -> bool {
    std::fs::read_dir(root).unwrap().flatten().all(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        !name.starts_with(".staging-") && !name.starts_with(".replaced-")
    })
}

#[test]
fn a_v3_folder_verified_at_the_istupakov_revision_is_still_downloaded() {
    let temp = tempfile::tempdir().unwrap();
    let directory = V3.directory(temp.path());
    std::fs::create_dir(&directory).unwrap();
    let earlier = V3.earlier.unwrap();
    for file in earlier.files {
        // Sparse files: only the marker and the sizes are checked offline.
        std::fs::File::create(directory.join(file.name))
            .unwrap()
            .set_len(file.size)
            .unwrap();
    }
    assert_eq!(V3.installed(temp.path()), Installed::Missing);
    std::fs::write(directory.join(MARKER), earlier.published.revision).unwrap();
    // The istupakov folder keeps working, with IdeaPlexa's build offered as the update.
    assert_eq!(V3.installed(temp.path()), Installed::Earlier);
    assert_eq!(V3.update_size(temp.path()), Some(948_100_165));
    // An earlier install is reported at the bytes it actually takes on disk.
    assert_eq!(V3.size_for_install(Installed::Earlier), 670_479_942);
    assert_eq!(V3.size_for_install(Installed::Current), 948_100_165);
    assert_eq!(V3.size_for_install(Installed::Missing), 948_100_165);
    assert_eq!(ULTRA.size_for_install(Installed::Earlier), 948_100_405);
    assert_eq!(ULTRA.installed(temp.path()), Installed::Missing);
    assert!(ULTRA.is_available());
}

#[tokio::test]
async fn an_earlier_download_stays_usable_with_the_update_offered() {
    let temp = tempfile::tempdir().unwrap();
    write_earlier_download(&MIGRATING.directory(temp.path())).await;
    assert_eq!(MIGRATING.installed(temp.path()), Installed::Earlier);
    assert_eq!(MIGRATING.update_size(temp.path()), Some(9));
    // Recovery at startup leaves a verified earlier folder alone.
    assert!(
        !reclaim_transactions(temp.path(), &MIGRATING.recovery_manifest())
            .await
            .unwrap()
    );
    assert!(earlier_download_intact(&MIGRATING.directory(temp.path())));
}

#[tokio::test]
async fn an_interrupted_update_leaves_the_earlier_download_working() {
    let stalled = server(None, true).await;
    let failing = server(Some(("vocab.txt", 500)), false).await;
    let healthy = server(None, false).await;
    for case in ["stall", "http", "cancel", "cancel-before-commit"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        write_earlier_download(&MIGRATING.directory(root)).await;
        let cancel = Arc::new(AtomicBool::new(false));
        let hook_cancel = Arc::clone(&cancel);
        let error = match case {
            "stall" => update(root, &stalled, cancel, Duration::from_millis(80), |_| {}).await,
            "http" => update(root, &failing, cancel, STALL, |_| {}).await,
            "cancel" => {
                let to_cancel = Arc::clone(&cancel);
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    to_cancel.store(true, Ordering::SeqCst);
                });
                update(root, &stalled, cancel, STALL, |_| {}).await
            }
            _ => {
                update(root, &healthy, cancel, STALL, move |point| {
                    if matches!(point, PublishPoint::BeforeCommit) {
                        hook_cancel.store(true, Ordering::SeqCst);
                    }
                })
                .await
            }
        }
        .unwrap_err();
        assert!(!error.is_empty(), "{case}");
        assert_eq!(MIGRATING.installed(root), Installed::Earlier, "{case}");
        assert_eq!(MIGRATING.update_size(root), Some(9), "{case}");
        assert!(
            earlier_download_intact(&MIGRATING.directory(root)),
            "{case}"
        );
        assert!(no_transactions_left(root), "{case}");
    }
}

#[tokio::test]
async fn an_update_cut_off_mid_publish_is_rolled_back_at_the_next_start() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let destination = MIGRATING.directory(root);
    // The earlier folder was moved aside and the new files moved in, but
    // the process ended before the marker was committed.
    write_earlier_download(&root.join(format!(".replaced-{MODEL_ID}-cut"))).await;
    write_complete_test_model(&destination).await;
    fs::remove_file(destination.join(MARKER)).await.unwrap();
    assert_eq!(MIGRATING.installed(root), Installed::Missing);
    assert!(reclaim_transactions(root, &MIGRATING.recovery_manifest())
        .await
        .unwrap());
    assert_eq!(MIGRATING.installed(root), Installed::Earlier);
    assert!(earlier_download_intact(&destination));
    assert!(no_transactions_left(root));
}

#[tokio::test]
async fn a_finished_update_replaces_the_earlier_download() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write_earlier_download(&MIGRATING.directory(root)).await;
    let url = server(None, false).await;
    update(root, &url, Arc::new(AtomicBool::new(false)), STALL, |_| {})
        .await
        .unwrap();
    assert_eq!(MIGRATING.installed(root), Installed::Current);
    assert_eq!(MIGRATING.update_size(root), None);
    let directory = MIGRATING.directory(root);
    assert_eq!(
        std::fs::read_to_string(directory.join(MARKER)).unwrap(),
        NEW_REVISION
    );
    assert_eq!(
        std::fs::read(directory.join(TEST_FILES[0].name)).unwrap(),
        b"abc"
    );
    assert!(no_transactions_left(root));
}

#[tokio::test]
async fn a_fresh_install_gets_only_the_current_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    assert_eq!(MIGRATING.installed(root), Installed::Missing);
    assert_eq!(MIGRATING.update_size(root), None);
    let url = server(None, false).await;
    update(root, &url, Arc::new(AtomicBool::new(false)), STALL, |_| {})
        .await
        .unwrap();
    assert_eq!(MIGRATING.installed(root), Installed::Current);
    assert_eq!(MIGRATING.update_size(root), None);
    assert_eq!(
        std::fs::read_to_string(MIGRATING.directory(root).join(MARKER)).unwrap(),
        NEW_REVISION
    );
}

#[tokio::test]
async fn before_our_export_is_published_v3_behaves_as_today() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    assert!(UNPUBLISHED.is_available());
    assert_eq!(UNPUBLISHED.size(), 6);
    assert_eq!(
        UNPUBLISHED.page_url().as_deref(),
        Some("https://example.invalid/earlier/test")
    );
    // A fresh install gets the earlier export.
    let url = server(None, false).await;
    download(
        DownloadRequest {
            client: &Client::new(),
            root,
            manifest: &UNPUBLISHED.manifest().unwrap(),
            operation_lock: &tokio::sync::Mutex::new(()),
            gate: &tokio::sync::Mutex::new(()),
            cancel: Arc::new(AtomicBool::new(false)),
            stall: STALL,
        },
        |name| format!("{url}/old/{name}"),
        async {},
        |_, _| {},
    )
    .await
    .unwrap();
    assert!(earlier_download_intact(&UNPUBLISHED.directory(root)));
    // That folder, or one an earlier version installed, is current: no update.
    assert_eq!(UNPUBLISHED.installed(root), Installed::Current);
    assert_eq!(UNPUBLISHED.update_size(root), None);
    // The same folder is offered the update once ours is published.
    assert_eq!(MIGRATING.installed(root), Installed::Earlier);
    assert_eq!(MIGRATING.update_size(root), Some(9));
}

#[tokio::test]
async fn a_model_with_nothing_published_is_not_offered_and_refuses_to_download() {
    let unpublished = OnnxModel {
        ours: None,
        earlier: None,
        ..MIGRATING
    };
    assert!(!unpublished.is_available());
    assert_eq!(unpublished.page_url(), None);
    assert!(unpublished.manifest().is_none());
    let temp = tempfile::tempdir().unwrap();
    let error = download_published(
        &unpublished,
        &Client::new(),
        temp.path(),
        &tokio::sync::Mutex::new(()),
        &tokio::sync::Mutex::new(()),
        async { panic!("an unpublished model must not unload the active one") },
        Arc::new(AtomicBool::new(false)),
        |_, _| {},
    )
    .await
    .unwrap_err();
    assert!(error.contains("can't be downloaded yet"), "{error}");
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn delete_waits_for_gate_and_unloads_before_removing_files() {
    let temp = tempfile::tempdir().unwrap();
    let directory = model_directory(temp.path(), MODEL_ID);
    fs::create_dir(&directory).await.unwrap();
    fs::write(directory.join(MARKER), "test-revision")
        .await
        .unwrap();
    let gate = Arc::new(tokio::sync::Mutex::new(()));
    let operation_lock = Arc::new(tokio::sync::Mutex::new(()));
    let held = gate.lock().await;
    let calls = Arc::new(AtomicUsize::new(0));
    let gate_for_delete = Arc::clone(&gate);
    let operation_for_delete = Arc::clone(&operation_lock);
    let calls_for_delete = Arc::clone(&calls);
    let directory_for_delete = directory.clone();
    let root = temp.path().to_path_buf();
    let task = tokio::spawn(async move {
        delete(&operation_for_delete, &gate_for_delete, &root, &V3, async {
            assert!(directory_for_delete.exists());
            calls_for_delete.fetch_add(1, Ordering::SeqCst);
        })
        .await
        .unwrap();
    });
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(directory.exists());
    drop(held);
    task.await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(!directory.exists());
}
