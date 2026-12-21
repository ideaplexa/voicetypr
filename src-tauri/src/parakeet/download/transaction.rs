use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use reqwest::Client;
use sha2::{Digest, Sha256};
use tokio::fs;
use tokio::io::AsyncWriteExt;

use super::recovery::{available_space, reclaim_transactions, remove_directory};
use super::types::{is_downloaded, model_directory, total_size, Manifest, MARKER};
use super::verify::verify_installed;

#[derive(Clone, Copy)]
pub(crate) enum PublishPoint {
    BeforeCommit,
    AfterCommit,
    BeforeRollback,
}

fn cancelled(flag: &AtomicBool) -> Result<(), String> {
    if flag.load(Ordering::SeqCst) {
        Err("Download cancelled by user".into())
    } else {
        Ok(())
    }
}

async fn lock_gate_with_cancel<'a>(
    gate: &'a tokio::sync::Mutex<()>,
    cancel: &AtomicBool,
) -> Result<tokio::sync::MutexGuard<'a, ()>, String> {
    loop {
        cancelled(cancel)?;
        tokio::select! {
            guard = gate.lock() => {
                cancelled(cancel)?;
                return Ok(guard);
            }
            () = tokio::time::sleep(Duration::from_millis(50)) => {}
        }
    }
}

async fn rollback(
    destination: &Path,
    backup: &Path,
    old_exists: bool,
    label: &str,
) -> Result<(), String> {
    // Invalidate first, even if Windows refuses to remove the new directory.
    match fs::remove_file(destination.join(MARKER)).await {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => {
            return Err(format!(
                "Rollback failed to invalidate the {label} model marker"
            ))
        }
    }
    remove_directory(destination, label, "uncommitted model during rollback")
        .await
        .map_err(|error| format!("Rollback failed: {error}"))?;
    if old_exists {
        fs::rename(backup, destination)
            .await
            .map_err(|_| format!("Rollback failed to restore the previous {label} model"))?;
    }
    Ok(())
}

async fn with_cancel<T>(
    flag: &AtomicBool,
    operation: impl std::future::Future<Output = Result<T, reqwest::Error>>,
    stall: Duration,
    label: &str,
) -> Result<T, String> {
    let mut operation = Box::pin(operation);
    let deadline = tokio::time::sleep(stall);
    tokio::pin!(deadline);
    loop {
        cancelled(flag)?;
        tokio::select! {
            result = &mut operation => return result.map_err(|_| format!("{label} download failed. Check your connection and try again.")),
            () = &mut deadline => return Err(format!("{label} download stalled. Check your connection and try again.")),
            () = tokio::time::sleep(Duration::from_millis(100)) => {}
        }
    }
}

/// Downloads to a sibling staging directory and publishes only a fully verified set.
/// `url_for` is injected so tests can use a local HTTP server.
pub struct DownloadRequest<'a> {
    pub client: &'a Client,
    pub root: &'a Path,
    pub manifest: &'a Manifest<'a>,
    pub operation_lock: &'a tokio::sync::Mutex<()>,
    pub gate: &'a tokio::sync::Mutex<()>,
    pub cancel: Arc<AtomicBool>,
    pub stall: Duration,
}

pub async fn download(
    request: DownloadRequest<'_>,
    url_for: impl Fn(&str) -> String,
    unload: impl std::future::Future<Output = ()>,
    progress: impl FnMut(u64, u64),
) -> Result<(), String> {
    download_with_hook(request, url_for, unload, progress, |_| {}).await
}

pub(crate) async fn download_with_hook(
    request: DownloadRequest<'_>,
    url_for: impl Fn(&str) -> String,
    unload: impl std::future::Future<Output = ()>,
    progress: impl FnMut(u64, u64),
    hook: impl Fn(PublishPoint),
) -> Result<(), String> {
    download_inner(request, url_for, unload, progress, hook, false, None).await
}

pub(crate) async fn download_verified(
    request: DownloadRequest<'_>,
    url_for: impl Fn(&str) -> String,
    progress: impl FnMut(u64, u64),
    install_lock: Option<&tokio::sync::RwLock<()>>,
) -> Result<(), String> {
    download_verified_with_unload(
        request,
        url_for,
        std::future::ready(()),
        progress,
        install_lock,
    )
    .await
}

/// Fully hash-verifying download whose caller may drop a resident runtime
/// inside the publication gate, immediately before the pinned tree is replaced.
pub(crate) async fn download_verified_with_unload(
    request: DownloadRequest<'_>,
    url_for: impl Fn(&str) -> String,
    unload: impl std::future::Future<Output = ()>,
    progress: impl FnMut(u64, u64),
    install_lock: Option<&tokio::sync::RwLock<()>>,
) -> Result<(), String> {
    download_inner(
        request,
        url_for,
        unload,
        progress,
        |_| {},
        true,
        install_lock,
    )
    .await
}

async fn write_lock_with_cancel<'a>(
    lock: &'a tokio::sync::RwLock<()>,
    cancel: &AtomicBool,
) -> Result<tokio::sync::RwLockWriteGuard<'a, ()>, String> {
    loop {
        cancelled(cancel)?;
        tokio::select! {
            guard = lock.write() => {
                cancelled(cancel)?;
                return Ok(guard);
            }
            () = tokio::time::sleep(Duration::from_millis(50)) => {}
        }
    }
}

async fn download_inner(
    request: DownloadRequest<'_>,
    url_for: impl Fn(&str) -> String,
    unload: impl std::future::Future<Output = ()>,
    mut progress: impl FnMut(u64, u64),
    hook: impl Fn(PublishPoint),
    verify_existing: bool,
    install_lock: Option<&tokio::sync::RwLock<()>>,
) -> Result<(), String> {
    let DownloadRequest {
        client,
        root,
        manifest,
        operation_lock,
        gate,
        cancel,
        stall,
    } = request;
    let label = manifest.label;
    let _operation = lock_gate_with_cancel(operation_lock, &cancel).await?;
    let destination = model_directory(root, manifest.model);
    let total = total_size(manifest.files);
    let is_valid = || async {
        if verify_existing {
            let valid = verify_installed(&destination, manifest, Some(&cancel)).await;
            cancelled(&cancel)?;
            Ok::<_, String>(valid)
        } else {
            Ok(is_downloaded(
                &destination,
                manifest.revision,
                manifest.files,
            ))
        }
    };
    fs::create_dir_all(root)
        .await
        .map_err(|_| format!("Cannot create the {label} model directory"))?;
    reclaim_transactions(root, manifest).await?;
    cancelled(&cancel)?;
    if is_valid().await? {
        progress(total, total);
        return Ok(());
    }
    let required = total.saturating_mul(2);
    if available_space(root, label)? < required {
        return Err(format!(
            "{label} needs about {} MB of free disk space to download and install. Free space and try again.",
            required.div_ceil(1_000_000)
        ));
    }
    let nonce = uuid::Uuid::new_v4();
    let staging = root.join(format!(".staging-{}-{nonce}", manifest.model));
    fs::create_dir(&staging)
        .await
        .map_err(|_| format!("Cannot create the {label} download staging directory"))?;
    let mut committed = false;
    let result = async {
        let mut downloaded = 0u64;
        for file in manifest.files {
            cancelled(&cancel)?;
            let response =
                with_cancel(&cancel, client.get(url_for(file.name)).send(), stall, label).await?;
            if !response.status().is_success() {
                return Err(format!(
                    "{label} download returned HTTP {}. Try again later.",
                    response.status().as_u16()
                ));
            }
            if response
                .content_length()
                .is_some_and(|length| length != file.size)
            {
                return Err(format!(
                    "{label} file {} has the wrong size. Try again.",
                    file.name
                ));
            }
            let mut response = response;
            let target = staging.join(file.name);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).await.map_err(|_| {
                    format!("Cannot write the {label} download. Check free disk space.")
                })?;
            }
            let mut output = fs::File::create(&target).await.map_err(|_| {
                format!("Cannot write the {label} download. Check free disk space.")
            })?;
            let mut size = 0u64;
            let mut hash = Sha256::new();
            while let Some(chunk) = with_cancel(&cancel, response.chunk(), stall, label).await? {
                cancelled(&cancel)?;
                size = size.saturating_add(chunk.len() as u64);
                if size > file.size {
                    return Err(format!(
                        "{label} file {} has the wrong size. Try again.",
                        file.name
                    ));
                }
                output.write_all(&chunk).await.map_err(|_| {
                    format!("Cannot write the {label} download. Check free disk space.")
                })?;
                hash.update(&chunk);
                downloaded += chunk.len() as u64;
                progress(downloaded, total);
            }
            cancelled(&cancel)?;
            // tokio's sync_all can succeed while an earlier buffered write failed;
            // flush first so a disk-full error surfaces here.
            output
                .flush()
                .await
                .map_err(|_| format!("Cannot save the {label} download. Check free disk space."))?;
            output
                .sync_all()
                .await
                .map_err(|_| format!("Cannot save the {label} download. Check free disk space."))?;
            if size != file.size {
                return Err(format!(
                    "{label} file {} has the wrong size. Try again.",
                    file.name
                ));
            }
            if format!("{:x}", hash.finalize()) != file.sha256 {
                return Err(format!(
                    "{label} file {} failed verification. Try again.",
                    file.name
                ));
            }
        }
        cancelled(&cancel)?;
        let _gate = lock_gate_with_cancel(gate, &cancel).await?;
        let install_guard = if let Some(lock) = install_lock {
            Some(write_lock_with_cancel(lock, &cancel).await?)
        } else {
            None
        };
        unload.await;
        // Another operation or process may have installed a complete revision
        // while bytes were in flight. Recheck while publication is protected.
        if is_valid().await? {
            progress(total, total);
            return Ok(());
        }
        cancelled(&cancel)?;
        let backup = root.join(format!(".replaced-{}-{nonce}", manifest.model));
        let old_exists = destination.exists();
        if old_exists {
            fs::rename(&destination, &backup).await.map_err(|_| {
                format!("Cannot replace the old {label} model. Close the app and try again.")
            })?;
        }
        let publish_result = async {
            fs::rename(&staging, &destination)
                .await
                .map_err(|_| format!("Cannot install the {label} model. Try again."))?;
            let temporary_marker = destination.join(format!("{MARKER}.tmp-{nonce}"));
            let mut marker = fs::File::create(&temporary_marker)
                .await
                .map_err(|_| format!("Cannot write the {label} model marker"))?;
            marker
                .write_all(manifest.revision.as_bytes())
                .await
                .map_err(|_| format!("Cannot write the {label} model marker"))?;
            marker
                .flush()
                .await
                .map_err(|_| format!("Cannot write the {label} model marker"))?;
            marker
                .sync_all()
                .await
                .map_err(|_| format!("Cannot sync the {label} model marker"))?;
            drop(marker);
            hook(PublishPoint::BeforeCommit);
            cancelled(&cancel)?;
            fs::rename(&temporary_marker, destination.join(MARKER))
                .await
                .map_err(|_| format!("Cannot commit the {label} model marker"))?;
            committed = true;
            Ok::<(), String>(())
        }
        .await;
        if let Err(error) = publish_result {
            hook(PublishPoint::BeforeRollback);
            if let Err(rollback_error) = rollback(&destination, &backup, old_exists, label).await {
                return Err(format!("{error}; {rollback_error}"));
            }
            return Err(error);
        }
        drop(install_guard);
        drop(_gate);
        hook(PublishPoint::AfterCommit);
        // The marker rename committed the install. Cleanup cannot turn success
        // into a reported failure; restart recovery will retry any leftover backup.
        if old_exists {
            if let Err(error) = remove_directory(&backup, label, "previous model backup").await {
                log::warn!("{error}");
            }
        }
        Ok(())
    }
    .await;
    let cleanup = remove_directory(&staging, label, "download staging directory").await;
    if committed {
        if let Err(error) = cleanup {
            log::warn!("{error}");
        }
        return Ok(());
    }
    match (result, cleanup) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) => Err(error),
        (Ok(()), Err(error)) => Err(error),
        (Err(error), Err(cleanup_error)) => Err(format!("{error}; {cleanup_error}")),
    }
}

/// Serialize against download, then hold the shared model gate only while
/// unloading and removing the active model.
pub async fn delete(
    operation_lock: &tokio::sync::Mutex<()>,
    gate: &tokio::sync::Mutex<()>,
    root: &Path,
    manifest: &Manifest<'_>,
    unload: impl std::future::Future<Output = ()>,
) -> Result<(), String> {
    let _operation = operation_lock.lock().await;
    delete_locked(gate, root, manifest, unload).await
}

pub(crate) async fn delete_locked(
    gate: &tokio::sync::Mutex<()>,
    root: &Path,
    manifest: &Manifest<'_>,
    unload: impl std::future::Future<Output = ()>,
) -> Result<(), String> {
    reclaim_transactions(root, manifest).await?;
    {
        let _guard = gate.lock().await;
        unload.await;
        remove_directory(
            &model_directory(root, manifest.model),
            manifest.label,
            "model directory",
        )
        .await?;
    }
    Ok(())
}
