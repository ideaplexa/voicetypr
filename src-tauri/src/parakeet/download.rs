//! Transactional, platform-neutral model download: files pinned by size and
//! SHA-256, staged beside the model folder, published by a marker, and
//! recovered after an interrupted run.
#![cfg_attr(
    not(all(target_os = "windows", target_arch = "x86_64")),
    allow(dead_code)
)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use reqwest::Client;
use sha2::{Digest, Sha256};
use sysinfo::Disks;
use tokio::fs;
use tokio::io::AsyncWriteExt;

pub(crate) const MARKER: &str = ".verified-revision";
pub(crate) const STALL: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug)]
pub struct ModelFile {
    pub name: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

#[derive(Clone, Copy, Debug)]
pub struct Manifest<'a> {
    /// The model id, which is also its folder under the models root.
    pub model: &'a str,
    /// The model family as user-facing errors name it, such as "Parakeet".
    pub label: &'a str,
    pub revision: &'a str,
    pub files: &'a [ModelFile],
}

/// Where a set of files is published: `{host}/{repository}/resolve/{revision}/{file}`.
#[derive(Clone, Copy, Debug)]
pub struct Published {
    pub host: &'static str,
    pub repository: &'static str,
    pub revision: &'static str,
}

impl Published {
    pub(crate) fn page_url(&self) -> String {
        format!("{}/{}", self.host, self.repository)
    }

    pub(crate) fn file_url(&self, name: &str) -> String {
        format!(
            "{}/{}/resolve/{}/{name}",
            self.host, self.repository, self.revision
        )
    }
}

pub fn total_size(files: &[ModelFile]) -> u64 {
    files.iter().map(|file| file.size).sum()
}

pub fn model_directory(root: &Path, model: &str) -> PathBuf {
    root.join(model)
}

pub fn is_downloaded(directory: &Path, revision: &str, files: &[ModelFile]) -> bool {
    if !directory.is_dir()
        || std::fs::read_to_string(directory.join(MARKER))
            .ok()
            .as_deref()
            != Some(revision)
    {
        return false;
    }
    files.iter().all(|file| {
        directory
            .join(file.name)
            .metadata()
            .is_ok_and(|metadata| metadata.is_file() && metadata.len() == file.size)
    })
}

/// Full SHA-256 verification of one pinned file set. Unlike
/// [`verify_installed`], this does not require a committed revision marker,
/// which lets delivery promote a manually copied install only after every
/// byte verifies.
pub(crate) async fn verify_files(
    directory: &Path,
    files: &[ModelFile],
    cancel: Option<&AtomicBool>,
) -> bool {
    use tokio::io::AsyncReadExt;

    if !fs::symlink_metadata(directory)
        .await
        .is_ok_and(|meta| meta.is_dir())
    {
        return false;
    }
    let mut buffer = vec![0; 128 * 1024];
    for file in files {
        let path = directory.join(file.name);
        if !fs::symlink_metadata(&path)
            .await
            .is_ok_and(|meta| meta.is_file())
        {
            return false;
        }
        let Ok(input) = fs::File::open(path).await else {
            return false;
        };
        let mut input = input.take(file.size.saturating_add(1));
        let mut hash = Sha256::new();
        let mut length = 0;
        loop {
            if cancel.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
                return false;
            }
            match input.read(&mut buffer).await {
                Ok(0) => break,
                Ok(n) => {
                    length += n as u64;
                    hash.update(&buffer[..n]);
                }
                Err(_) => return false,
            }
        }
        if length != file.size || format!("{:x}", hash.finalize()) != file.sha256 {
            return false;
        }
    }
    true
}

pub(crate) async fn verify_installed(
    directory: &Path,
    manifest: &Manifest<'_>,
    cancel: Option<&AtomicBool>,
) -> bool {
    if !fs::symlink_metadata(directory.join(MARKER))
        .await
        .is_ok_and(|meta| meta.is_file())
        || !is_downloaded(directory, manifest.revision, manifest.files)
    {
        return false;
    }
    verify_files(directory, manifest.files, cancel).await
}

// A backup's marker was written only after its files were verified. An older
// revision may have different file sizes, so do not compare it to today's pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Inspection {
    Committed,
    Uncommitted,
    Unknown,
}

fn inspect_marker(directory: &Path) -> Result<Option<String>, ()> {
    match std::fs::read_to_string(directory.join(MARKER)) {
        Ok(revision) => Ok(Some(revision)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(()),
    }
}

fn inspect_entry_exists(path: &Path) -> Result<bool, ()> {
    match path.metadata() {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(()),
    }
}

fn inspect_file(directory: &Path, file: &ModelFile, exact_size: bool) -> Inspection {
    match directory.join(file.name).metadata() {
        Ok(metadata)
            if metadata.is_file()
                && (!exact_size || metadata.len() == file.size)
                && metadata.len() > 0 =>
        {
            Inspection::Committed
        }
        Ok(_) => Inspection::Uncommitted,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Inspection::Uncommitted,
        Err(_) => Inspection::Unknown,
    }
}

fn is_committed_backup(directory: &Path, manifest: &Manifest<'_>) -> Inspection {
    let revision = match inspect_marker(directory) {
        Ok(Some(revision)) => revision,
        Ok(None) => return Inspection::Uncommitted,
        Err(()) => return Inspection::Unknown,
    };
    if revision.is_empty() || revision.chars().any(char::is_whitespace) {
        return Inspection::Uncommitted;
    }
    // Published revisions are Hugging Face commit hashes. A stray marker is
    // not enough to make an uncommitted backup recoverable.
    if revision != manifest.revision
        && (revision.len() != 40 || !revision.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {
        return Inspection::Uncommitted;
    }
    let mut result = Inspection::Committed;
    for file in manifest.files {
        match inspect_file(directory, file, revision == manifest.revision) {
            Inspection::Unknown => result = Inspection::Unknown,
            Inspection::Uncommitted if result != Inspection::Unknown => {
                result = Inspection::Uncommitted;
            }
            _ => {}
        }
    }
    result
}

pub(crate) fn available_space(parent: &Path, label: &str) -> Result<u64, String> {
    let canonical = parent
        .canonicalize()
        .map_err(|_| format!("Cannot check free disk space for the {label} model directory"))?;
    // Windows canonical paths may carry a verbatim `\\?\` prefix while
    // sysinfo reports drive mount points as ordinary `C:\` paths.
    #[cfg(windows)]
    let canonical_match = canonical
        .to_string_lossy()
        .trim_start_matches("\\\\?\\")
        .to_ascii_lowercase();
    Disks::new_with_refreshed_list()
        .list()
        .iter()
        .filter(|disk| {
            #[cfg(windows)]
            {
                let mount = disk.mount_point().to_string_lossy().to_ascii_lowercase();
                canonical_match.starts_with(mount.as_str())
            }
            #[cfg(not(windows))]
            {
                canonical.starts_with(disk.mount_point())
            }
        })
        .max_by_key(|disk| disk.mount_point().components().count())
        .map(|disk| disk.available_space())
        .ok_or_else(|| format!("Cannot check free disk space for the {label} model directory"))
}

async fn remove_directory(path: &Path, label: &str, purpose: &str) -> Result<(), String> {
    for attempt in 0..3 {
        match fs::remove_dir_all(path).await {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) if attempt < 2 => {
                tokio::time::sleep(Duration::from_millis(50 * (attempt + 1))).await;
            }
            Err(_) => {
                return Err(format!(
                    "Cannot remove the {label} {purpose}. Close programs using the model files and try again."
                ));
            }
        }
    }
    unreachable!()
}

pub(crate) async fn reclaim_transactions(
    root: &Path,
    manifest: &Manifest<'_>,
) -> Result<bool, String> {
    let label = manifest.label;
    let destination = model_directory(root, manifest.model);
    let mut entries = fs::read_dir(root)
        .await
        .map_err(|_| format!("Cannot inspect the {label} model directory"))?;
    let staging_prefix = format!(".staging-{}-", manifest.model);
    let replaced_prefix = format!(".replaced-{}-", manifest.model);
    let mut staging = Vec::new();
    let mut backups = Vec::new();
    while let Some(entry) = entries
        .next_entry()
        .await
        .map_err(|_| format!("Cannot inspect the {label} model directory"))?
    {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(&staging_prefix) {
            staging.push(entry.path());
        } else if name.starts_with(&replaced_prefix) {
            backups.push(entry.path());
        }
    }
    // A marker is the publication point. Never replace a committed destination.
    let destination_state = match inspect_marker(&destination) {
        Ok(Some(_)) => Inspection::Committed,
        Ok(None) => Inspection::Uncommitted,
        Err(()) => Inspection::Unknown,
    };
    backups.sort();
    let inspections: Vec<_> = backups
        .iter()
        .map(|path| is_committed_backup(path, manifest))
        .collect();
    let destination_exists = inspect_entry_exists(&destination);
    if destination_state == Inspection::Unknown
        || destination_exists.is_err()
        || inspections.contains(&Inspection::Unknown)
    {
        log::warn!(
            "{label} recovery could not inspect a transaction; preserving it for the next start"
        );
        return Ok(false);
    }
    let mut changed = false;
    for path in staging {
        remove_directory(&path, label, "leftover download transaction").await?;
        changed = true;
    }
    if destination_state == Inspection::Uncommitted {
        let backup = backups
            .iter()
            .zip(&inspections)
            .rev()
            .find(|(_, state)| **state == Inspection::Committed)
            .map(|(path, _)| path);
        if destination_exists == Ok(true) {
            remove_directory(&destination, label, "uncommitted model").await?;
            changed = true;
        }
        if let Some(backup) = backup {
            fs::rename(backup, &destination).await.map_err(|_| {
                format!("Cannot restore the previous {label} model. Try downloading again.")
            })?;
            changed = true;
        }
    }
    for path in backups {
        match inspect_entry_exists(&path) {
            Ok(true) => {
                remove_directory(&path, label, "leftover download transaction").await?;
                changed = true;
            }
            Ok(false) => {}
            Err(()) => log::warn!("{label} recovery could not inspect a transaction; preserving it for the next start"),
        }
    }
    Ok(changed)
}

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

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    pub(crate) const TEST_FILES: [ModelFile; 3] = [
        ModelFile {
            name: "encoder-model.int8.onnx",
            size: 3,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        },
        ModelFile {
            name: "decoder_joint-model.int8.onnx",
            size: 3,
            sha256: "cb8379ac2098aa165029e3938a51da0bcecfc008fd6795f401178647f96c5b34",
        },
        ModelFile {
            name: "vocab.txt",
            size: 3,
            sha256: "50ae61e841fac4e8f9e40baf2ad36ec868922ea48368c18f9535e47db56dd7fb",
        },
    ];

    pub(crate) async fn write_complete_test_model(path: &Path) {
        fs::create_dir_all(path).await.unwrap();
        for (name, bytes) in [
            ("encoder-model.int8.onnx", b"abc".as_slice()),
            ("decoder_joint-model.int8.onnx", b"def".as_slice()),
            ("vocab.txt", b"ghi".as_slice()),
        ] {
            fs::write(path.join(name), bytes).await.unwrap();
        }
        fs::write(path.join(MARKER), "test-revision").await.unwrap();
    }

    pub(crate) async fn server(fail: Option<(&'static str, u16)>, stall: bool) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut request = [0u8; 2048];
                    let count = socket.read(&mut request).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&request[..count]);
                    let name = request.split_whitespace().nth(1).unwrap_or("");
                    let (status, body) = if let Some((_, status)) =
                        fail.filter(|(failed, _)| name.ends_with(failed))
                    {
                        (status, b"error".as_slice())
                    } else if name.contains("/old/") {
                        (200, b"ol".as_slice())
                    } else if name.ends_with("encoder-model.int8.onnx") {
                        (200, b"abc".as_slice())
                    } else if name.ends_with("decoder_joint-model.int8.onnx") {
                        (200, b"def".as_slice())
                    } else {
                        (200, b"ghi".as_slice())
                    };
                    let header = format!(
                        "HTTP/1.1 {status} OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    if socket.write_all(header.as_bytes()).await.is_err() {
                        return;
                    }
                    if stall {
                        tokio::time::sleep(Duration::from_secs(2)).await;
                    } else {
                        let _ = socket.write_all(body).await;
                    }
                });
            }
        });
        url
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{server, write_complete_test_model, TEST_FILES};
    use super::*;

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
}
