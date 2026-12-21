use super::test_support::{server, write_complete_test_model, TEST_FILES};
use super::*;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use reqwest::Client;
use tokio::fs;

const MODEL_ID: &str = "parakeet-tdt-0.6b-v3";

#[tokio::test]
async fn startup_recovery_restores_complete_backup_and_preserves_commits() {
    let manifest = Manifest {
        model: MODEL_ID,
        label: "Parakeet",
        revision: "test-revision",
        files: &TEST_FILES,
    };
    for committed in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let destination = model_directory(temp.path(), MODEL_ID);
        let staging = temp.path().join(format!(".staging-{MODEL_ID}-abandoned"));
        let backup = temp.path().join(format!(".replaced-{MODEL_ID}-abandoned"));
        fs::create_dir(&staging).await.unwrap();
        write_complete_test_model(&backup).await;
        if committed {
            write_complete_test_model(&destination).await;
            fs::write(destination.join("keep"), b"yes").await.unwrap();
        } else {
            fs::create_dir(&destination).await.unwrap();
            fs::write(destination.join("partial"), b"bad")
                .await
                .unwrap();
        }
        reclaim_transactions(temp.path(), &manifest).await.unwrap();
        assert!(is_downloaded(&destination, "test-revision", &TEST_FILES));
        assert!(!staging.exists());
        assert!(!backup.exists());
        assert_eq!(destination.join("keep").exists(), committed);
        assert!(!destination.join("partial").exists());
    }
}

#[tokio::test]
async fn startup_recovery_removes_uncommitted_without_complete_backup() {
    let temp = tempfile::tempdir().unwrap();
    let destination = model_directory(temp.path(), MODEL_ID);
    let backup = temp.path().join(format!(".replaced-{MODEL_ID}-incomplete"));
    fs::create_dir(&destination).await.unwrap();
    fs::create_dir(&backup).await.unwrap();
    fs::write(
        backup.join(MARKER),
        "0123456789abcdef0123456789abcdef01234567",
    )
    .await
    .unwrap();
    fs::write(backup.join(TEST_FILES[0].name), b"partial")
        .await
        .unwrap();
    reclaim_transactions(
        temp.path(),
        &Manifest {
            model: MODEL_ID,
            label: "Parakeet",
            revision: "test-revision",
            files: &TEST_FILES,
        },
    )
    .await
    .unwrap();
    assert!(!destination.exists());
    assert!(!backup.exists());
}

#[tokio::test]
async fn startup_recovery_restores_older_committed_revision() {
    let temp = tempfile::tempdir().unwrap();
    let destination = model_directory(temp.path(), MODEL_ID);
    let backup = temp.path().join(format!(".replaced-{MODEL_ID}-older"));
    fs::create_dir(&destination).await.unwrap();
    fs::write(destination.join("partial"), b"bad")
        .await
        .unwrap();
    write_complete_test_model(&backup).await;
    fs::write(
        backup.join(MARKER),
        "0123456789abcdef0123456789abcdef01234567",
    )
    .await
    .unwrap();
    // The previous revision's file size need not match the current pin.
    fs::write(backup.join(TEST_FILES[0].name), b"older-bytes")
        .await
        .unwrap();
    reclaim_transactions(
        temp.path(),
        &Manifest {
            model: MODEL_ID,
            label: "Parakeet",
            revision: "test-revision",
            files: &TEST_FILES,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        fs::read_to_string(destination.join(MARKER)).await.unwrap(),
        "0123456789abcdef0123456789abcdef01234567"
    );
    assert!(!is_downloaded(&destination, "test-revision", &TEST_FILES));
    assert!(!destination.join("partial").exists());
    assert!(!backup.exists());
}

#[tokio::test]
async fn startup_recovery_preserves_unreadable_backup() {
    let temp = tempfile::tempdir().unwrap();
    let destination = model_directory(temp.path(), MODEL_ID);
    let backup = temp.path().join(format!(".replaced-{MODEL_ID}-unreadable"));
    let staging = temp.path().join(format!(".staging-{MODEL_ID}-pending"));
    fs::create_dir(&destination).await.unwrap();
    fs::create_dir(&staging).await.unwrap();
    fs::write(destination.join("partial"), b"keep")
        .await
        .unwrap();
    fs::create_dir(&backup).await.unwrap();
    // A directory at the marker path produces a read error on every host,
    // unlike permission bits that an elevated test runner may bypass.
    fs::create_dir(backup.join(MARKER)).await.unwrap();
    let changed = reclaim_transactions(
        temp.path(),
        &Manifest {
            model: MODEL_ID,
            label: "Parakeet",
            revision: "test-revision",
            files: &TEST_FILES,
        },
    )
    .await
    .unwrap();
    assert!(!changed);
    assert!(backup.join(MARKER).is_dir());
    assert!(staging.is_dir());
    assert_eq!(
        fs::read(destination.join("partial")).await.unwrap(),
        b"keep"
    );
}

#[tokio::test]
async fn startup_recovery_preserves_unreadable_destination_marker() {
    let temp = tempfile::tempdir().unwrap();
    let destination = model_directory(temp.path(), MODEL_ID);
    let backup = temp.path().join(format!(".replaced-{MODEL_ID}-complete"));
    fs::create_dir(&destination).await.unwrap();
    fs::create_dir(destination.join(MARKER)).await.unwrap();
    write_complete_test_model(&backup).await;
    let changed = reclaim_transactions(
        temp.path(),
        &Manifest {
            model: MODEL_ID,
            label: "Parakeet",
            revision: "test-revision",
            files: &TEST_FILES,
        },
    )
    .await
    .unwrap();
    assert!(!changed);
    assert!(destination.join(MARKER).is_dir());
    assert!(backup.is_dir());
}

#[tokio::test]
async fn queued_download_cancels_without_waiting_for_another_operation() {
    let temp = tempfile::tempdir().unwrap();
    let operation = tokio::sync::Mutex::new(());
    let held = operation.lock().await;
    let gate = tokio::sync::Mutex::new(());
    let cancel = Arc::new(AtomicBool::new(false));
    let client = Client::new();
    let manifest = Manifest {
        model: MODEL_ID,
        label: "Parakeet",
        revision: "test-revision",
        files: &TEST_FILES,
    };
    let pending = download(
        DownloadRequest {
            client: &client,
            root: temp.path(),
            manifest: &manifest,
            operation_lock: &operation,
            gate: &gate,
            cancel: Arc::clone(&cancel),
            stall: STALL,
        },
        |_| panic!("cancelled queued download must not start HTTP"),
        async { panic!("cancelled queued download must not unload a model") },
        |_, _| {},
    );
    let cancellation = async {
        tokio::task::yield_now().await;
        cancel.store(true, Ordering::SeqCst);
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(1), async {
        tokio::join!(pending, cancellation)
    })
    .await
    .expect("cancel must not wait for the other download/delete");
    assert!(result.unwrap_err().contains("cancelled"));
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 0);
    drop(held);
}

async fn run(
    root: &Path,
    url: &str,
    files: &[ModelFile],
    cancel: Arc<AtomicBool>,
    stall: Duration,
    progress: impl FnMut(u64, u64),
) -> Result<(), String> {
    let operation_lock = tokio::sync::Mutex::new(());
    let gate = tokio::sync::Mutex::new(());
    download(
        DownloadRequest {
            client: &Client::new(),
            root,
            manifest: &Manifest {
                model: MODEL_ID,
                label: "Parakeet",
                revision: "test-revision",
                files,
            },
            operation_lock: &operation_lock,
            gate: &gate,
            cancel,
            stall,
        },
        |name| format!("{url}/{name}"),
        async {},
        progress,
    )
    .await
}

fn staging_empty(root: &Path) -> bool {
    std::fs::read_dir(root)
        .unwrap()
        .flatten()
        .all(|entry| !entry.file_name().to_string_lossy().starts_with(".staging-"))
}

#[tokio::test]
async fn success_marker_last_and_corrupt_marker_redownloads() {
    let temp = tempfile::tempdir().unwrap();
    let url = server(None, false).await;
    let destination = model_directory(temp.path(), MODEL_ID);
    let mut progress = Vec::new();
    run(
        temp.path(),
        &url,
        &TEST_FILES,
        Arc::new(AtomicBool::new(false)),
        STALL,
        |done, total| {
            assert!(!destination.join(MARKER).exists());
            progress.push((done, total));
        },
    )
    .await
    .unwrap();
    assert_eq!(progress.last(), Some(&(9, 9)));
    assert!(is_downloaded(&destination, "test-revision", &TEST_FILES));
    assert!(staging_empty(temp.path()));
    fs::write(destination.join(TEST_FILES[0].name), b"short")
        .await
        .unwrap();
    assert!(!is_downloaded(&destination, "test-revision", &TEST_FILES));
    fs::write(destination.join(MARKER), b"corrupt")
        .await
        .unwrap();
    assert!(!is_downloaded(&destination, "test-revision", &TEST_FILES));
    run(
        temp.path(),
        &url,
        &TEST_FILES,
        Arc::new(AtomicBool::new(false)),
        STALL,
        |_, _| {},
    )
    .await
    .unwrap();
    assert!(is_downloaded(&destination, "test-revision", &TEST_FILES));
    assert!(staging_empty(temp.path()));
}

#[tokio::test]
async fn wrong_size_hash_and_http_errors_leave_no_install_or_staging() {
    let url = server(None, false).await;
    let mut wrong_size = TEST_FILES;
    wrong_size[1].size = 4;
    let mut wrong_hash = TEST_FILES;
    wrong_hash[1].sha256 = TEST_FILES[0].sha256;
    for (base, files, expected) in [
        (&url, &wrong_size[..], "wrong size"),
        (&url, &wrong_hash[..], "verification"),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let error = run(
            temp.path(),
            base,
            files,
            Arc::new(AtomicBool::new(false)),
            STALL,
            |_, _| {},
        )
        .await
        .unwrap_err();
        assert!(error.contains(expected), "{error}");
        assert!(!model_directory(temp.path(), MODEL_ID).exists());
        assert!(staging_empty(temp.path()));
    }
    for status in [404, 500] {
        let temp = tempfile::tempdir().unwrap();
        let url = server(Some(("decoder_joint-model.int8.onnx", status)), false).await;
        let error = run(
            temp.path(),
            &url,
            &TEST_FILES,
            Arc::new(AtomicBool::new(false)),
            STALL,
            |_, _| {},
        )
        .await
        .unwrap_err();
        assert!(error.contains(&format!("HTTP {status}")));
        assert!(!model_directory(temp.path(), MODEL_ID).exists());
        assert!(staging_empty(temp.path()));
    }
}

#[tokio::test]
async fn stalled_and_user_cancelled_downloads_clean_partial_staging() {
    let url = server(None, true).await;
    let temp = tempfile::tempdir().unwrap();
    let error = run(
        temp.path(),
        &url,
        &TEST_FILES,
        Arc::new(AtomicBool::new(false)),
        Duration::from_millis(80),
        |_, _| {},
    )
    .await
    .unwrap_err();
    assert!(error.contains("stalled"));
    assert!(staging_empty(temp.path()));
    let cancel = Arc::new(AtomicBool::new(false));
    let to_cancel = Arc::clone(&cancel);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        to_cancel.store(true, Ordering::SeqCst);
    });
    let error = run(temp.path(), &url, &TEST_FILES, cancel, STALL, |_, _| {})
        .await
        .unwrap_err();
    assert!(error.contains("cancelled"));
    assert!(staging_empty(temp.path()));
}

#[tokio::test]
async fn slow_download_does_not_block_a_transcription_gate_user() {
    let temp = tempfile::tempdir().unwrap();
    let url = server(None, true).await;
    let gate = Arc::new(tokio::sync::Mutex::new(()));
    let operation = Arc::new(tokio::sync::Mutex::new(()));
    let cancel = Arc::new(AtomicBool::new(false));
    let root = temp.path().to_path_buf();
    let task_cancel = Arc::clone(&cancel);
    let task_gate = Arc::clone(&gate);
    let task_operation = Arc::clone(&operation);
    let task = tokio::spawn(async move {
        download(
            DownloadRequest {
                client: &Client::new(),
                root: &root,
                manifest: &Manifest {
                    model: MODEL_ID,
                    label: "Parakeet",
                    revision: "test-revision",
                    files: &TEST_FILES,
                },
                operation_lock: &task_operation,
                gate: &task_gate,
                cancel: task_cancel,
                stall: STALL,
            },
            |name| format!("{url}/{name}"),
            async {},
            |_, _| {},
        )
        .await
    });
    for _ in 0..100 {
        if !staging_empty(temp.path()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!staging_empty(temp.path()));
    assert!(!task.is_finished());
    let transcription_guard = tokio::time::timeout(Duration::from_millis(200), gate.lock())
        .await
        .expect("transcription must acquire the shared gate during network transfer");
    drop(transcription_guard);
    cancel.store(true, Ordering::SeqCst);
    assert!(task.await.unwrap().unwrap_err().contains("cancelled"));
}

#[tokio::test]
async fn reclaims_owned_transactions_before_disk_space_check() {
    let temp = tempfile::tempdir().unwrap();
    for name in [
        format!(".staging-{MODEL_ID}-abandoned"),
        format!(".replaced-{MODEL_ID}-abandoned"),
    ] {
        fs::create_dir(temp.path().join(name)).await.unwrap();
    }
    let unrelated = temp.path().join(".staging-other-model-abandoned");
    fs::create_dir(&unrelated).await.unwrap();
    let huge = [ModelFile {
        name: "huge.onnx",
        size: u64::MAX / 4,
        sha256: "unused",
    }];
    let error = run(
        temp.path(),
        "http://127.0.0.1:1",
        &huge,
        Arc::new(AtomicBool::new(false)),
        STALL,
        |_, _| {},
    )
    .await
    .unwrap_err();
    assert!(error.contains("free disk space"), "{error}");
    assert!(std::fs::read_dir(temp.path())
        .unwrap()
        .flatten()
        .all(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            !name.starts_with(&format!(".staging-{MODEL_ID}-"))
                && !name.starts_with(&format!(".replaced-{MODEL_ID}-"))
        }));
    assert!(unrelated.exists());
}

#[tokio::test]
async fn failed_transaction_removal_is_reported() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join(format!(".staging-{MODEL_ID}-blocked")),
        b"file",
    )
    .await
    .unwrap();
    let error = run(
        temp.path(),
        "http://127.0.0.1:1",
        &TEST_FILES,
        Arc::new(AtomicBool::new(false)),
        STALL,
        |_, _| {},
    )
    .await
    .unwrap_err();
    assert!(error.contains("Cannot remove the Parakeet leftover download transaction"));
}

#[tokio::test]
async fn cancellation_before_marker_commit_leaves_no_download() {
    let temp = tempfile::tempdir().unwrap();
    let url = server(None, false).await;
    let cancel = Arc::new(AtomicBool::new(false));
    let hook_cancel = Arc::clone(&cancel);
    let error = download_with_hook(
        DownloadRequest {
            client: &Client::new(),
            root: temp.path(),
            manifest: &Manifest {
                model: MODEL_ID,
                label: "Parakeet",
                revision: "test-revision",
                files: &TEST_FILES,
            },
            operation_lock: &tokio::sync::Mutex::new(()),
            gate: &tokio::sync::Mutex::new(()),
            cancel,
            stall: STALL,
        },
        |name| format!("{url}/{name}"),
        async {},
        |_, _| {},
        |point| {
            if matches!(point, PublishPoint::BeforeCommit) {
                hook_cancel.store(true, Ordering::SeqCst);
            }
        },
    )
    .await
    .unwrap_err();
    assert!(error.contains("cancelled"), "{error}");
    assert!(!is_downloaded(
        &model_directory(temp.path(), MODEL_ID),
        "test-revision",
        &TEST_FILES
    ));
}

#[tokio::test]
async fn cancellation_after_marker_commit_reports_success() {
    let temp = tempfile::tempdir().unwrap();
    let url = server(None, false).await;
    let cancel = Arc::new(AtomicBool::new(false));
    let hook_cancel = Arc::clone(&cancel);
    download_with_hook(
        DownloadRequest {
            client: &Client::new(),
            root: temp.path(),
            manifest: &Manifest {
                model: MODEL_ID,
                label: "Parakeet",
                revision: "test-revision",
                files: &TEST_FILES,
            },
            operation_lock: &tokio::sync::Mutex::new(()),
            gate: &tokio::sync::Mutex::new(()),
            cancel,
            stall: STALL,
        },
        |name| format!("{url}/{name}"),
        async {},
        |_, _| {},
        |point| {
            if matches!(point, PublishPoint::AfterCommit) {
                hook_cancel.store(true, Ordering::SeqCst);
            }
        },
    )
    .await
    .unwrap();
    assert!(is_downloaded(
        &model_directory(temp.path(), MODEL_ID),
        "test-revision",
        &TEST_FILES
    ));
}

#[tokio::test]
async fn failed_rollback_is_explicit_and_leaves_no_committed_download() {
    let temp = tempfile::tempdir().unwrap();
    let destination = model_directory(temp.path(), MODEL_ID);
    fs::create_dir(&destination).await.unwrap();
    fs::write(destination.join("old"), b"old").await.unwrap();
    fs::write(destination.join(MARKER), "old-revision")
        .await
        .unwrap();
    let url = server(None, false).await;
    let cancel = Arc::new(AtomicBool::new(false));
    let hook_cancel = Arc::clone(&cancel);
    let root = temp.path().to_path_buf();
    let error = download_with_hook(
        DownloadRequest {
            client: &Client::new(),
            root: temp.path(),
            manifest: &Manifest {
                model: MODEL_ID,
                label: "Parakeet",
                revision: "test-revision",
                files: &TEST_FILES,
            },
            operation_lock: &tokio::sync::Mutex::new(()),
            gate: &tokio::sync::Mutex::new(()),
            cancel,
            stall: STALL,
        },
        |name| format!("{url}/{name}"),
        async {},
        |_, _| {},
        |point| match point {
            PublishPoint::BeforeCommit => hook_cancel.store(true, Ordering::SeqCst),
            PublishPoint::BeforeRollback => {
                let backup = std::fs::read_dir(&root)
                    .unwrap()
                    .flatten()
                    .find(|entry| {
                        entry
                            .file_name()
                            .to_string_lossy()
                            .starts_with(&format!(".replaced-{MODEL_ID}-"))
                    })
                    .unwrap();
                std::fs::remove_dir_all(backup.path()).unwrap();
            }
            PublishPoint::AfterCommit => {}
        },
    )
    .await
    .unwrap_err();
    assert!(error.contains("Rollback failed"), "{error}");
    assert!(!is_downloaded(&destination, "test-revision", &TEST_FILES));
}
