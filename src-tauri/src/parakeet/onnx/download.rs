//! Transactional, platform-neutral ONNX model download.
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

pub const MODEL_ID: &str = "parakeet-tdt-0.6b-v3";
pub const ULTRA_ID: &str = "parakeet-ultra";
const MARKER: &str = ".verified-revision";
const STALL: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug)]
pub struct ModelFile {
    pub name: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

#[derive(Clone, Copy, Debug)]
pub struct Manifest<'a> {
    /// The model id, which is also its folder under the ONNX models root.
    pub model: &'a str,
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
    fn page_url(&self) -> String {
        format!("{}/{}", self.host, self.repository)
    }

    fn file_url(&self, name: &str) -> String {
        format!(
            "{}/{}/resolve/{}/{name}",
            self.host, self.repository, self.revision
        )
    }
}

// MOI-1455: where Voicetypr's own Windows exports are published. While V3's is
// None, V3 keeps downloading istupakov's export as before; while Ultra's is
// None, Ultra is not offered on Windows.
const V3_PUBLISHED: Option<Published> = None;
const ULTRA_PUBLISHED: Option<Published> = None;

/// NVIDIA Parakeet TDT V3, exported to ONNX and quantized by Voicetypr (MOI-1438).
const V3_FILES: [ModelFile; 3] = [
    ModelFile {
        name: "encoder-model.int8.onnx",
        size: 894_357_607,
        sha256: "0874bc2b15de1b2211c73778b3529d53cf7ee9d2fbde7679951857a64eae59c8",
    },
    ModelFile {
        name: "decoder_joint-model.int8.onnx",
        size: 53_648_619,
        sha256: "4b26676750d249071b24824d81744439e157a1771509d281403a4598db12be8d",
    },
    VOCAB,
];

/// Parakeet Ultra by Moondream, converted and quantized the same way.
const ULTRA_FILES: [ModelFile; 3] = [
    ModelFile {
        name: "encoder-model.int8.onnx",
        size: 894_357_844,
        sha256: "99b3a2b1616e33638c2c42e80f4af14dad4d92e2966869d5d24012d928dacc1b",
    },
    ModelFile {
        name: "decoder_joint-model.int8.onnx",
        size: 53_648_622,
        sha256: "7115c12838436296aefc3f2126b4ba1f54f55a8fcf13c9f0637103a60455141c",
    },
    VOCAB,
];

const VOCAB: ModelFile = ModelFile {
    name: "vocab.txt",
    size: 93_939,
    sha256: "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d",
};

/// A set of files and where they are published.
#[derive(Clone, Copy, Debug)]
pub struct Release {
    pub published: Published,
    pub files: &'static [ModelFile],
}

/// The V3 export earlier versions downloaded.
const ISTUPAKOV_V3: Release = Release {
    published: Published {
        host: "https://huggingface.co",
        repository: "istupakov/parakeet-tdt-0.6b-v3-onnx",
        revision: "8f23f0c03c8761650bdb5b40aaf3e40d2c15f1ce",
    },
    files: &[
        ModelFile {
            name: "encoder-model.int8.onnx",
            size: 652_183_999,
            sha256: "6139d2fa7e1b086097b277c7149725edbab89cc7c7ae64b23c741be4055aff09",
        },
        ModelFile {
            name: "decoder_joint-model.int8.onnx",
            size: 18_202_004,
            sha256: "eea7483ee3d1a30375daedc8ed83e3960c91b098812127a0d99d1c8977667a70",
        },
        VOCAB,
    ],
};

/// One Windows ONNX model: Voicetypr's own export, and the export earlier
/// versions downloaded. The earlier one stays the download until ours is
/// published; after that a folder verified at it keeps working, with ours
/// offered as an update.
pub struct OnnxModel {
    pub id: &'static str,
    ours: Option<Published>,
    files: &'static [ModelFile],
    earlier: Option<Release>,
}

pub static V3: OnnxModel = OnnxModel {
    id: MODEL_ID,
    ours: V3_PUBLISHED,
    files: &V3_FILES,
    earlier: Some(ISTUPAKOV_V3),
};

pub static ULTRA: OnnxModel = OnnxModel {
    id: ULTRA_ID,
    ours: ULTRA_PUBLISHED,
    files: &ULTRA_FILES,
    earlier: None,
};

pub static MODELS: [&OnnxModel; 2] = [&V3, &ULTRA];

pub fn model(id: &str) -> Option<&'static OnnxModel> {
    MODELS.iter().copied().find(|model| model.id == id)
}

/// What is in a model's folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Installed {
    /// Verified at the revision a download installs now.
    Current,
    /// Verified at the earlier export: usable, with ours offered as an update.
    Earlier,
    Missing,
}

impl OnnxModel {
    /// What a download installs now, if anything can be downloaded.
    pub fn current(&self) -> Option<Release> {
        self.ours
            .map(|published| Release {
                published,
                files: self.files,
            })
            .or(self.earlier)
    }

    /// Whether the model is offered at all.
    pub fn is_available(&self) -> bool {
        self.current().is_some()
    }

    pub fn manifest(&self) -> Option<Manifest<'static>> {
        self.current().map(|release| Manifest {
            model: self.id,
            revision: release.published.revision,
            files: release.files,
        })
    }

    pub fn page_url(&self) -> Option<String> {
        self.current().map(|release| release.published.page_url())
    }

    /// The download size of what a download installs now.
    pub fn size(&self) -> u64 {
        total_size(self.current().map_or(self.files, |release| release.files))
    }

    pub fn directory(&self, root: &Path) -> PathBuf {
        model_directory(root, self.id)
    }

    pub fn installed(&self, root: &Path) -> Installed {
        let directory = self.directory(root);
        if self
            .manifest()
            .is_some_and(|manifest| is_downloaded(&directory, manifest.revision, manifest.files))
        {
            return Installed::Current;
        }
        match (self.ours, self.earlier) {
            (Some(_), Some(earlier))
                if is_downloaded(&directory, earlier.published.revision, earlier.files) =>
            {
                Installed::Earlier
            }
            _ => Installed::Missing,
        }
    }

    /// The size of the update offered over an earlier verified folder, if any.
    pub fn update_size(&self, root: &Path) -> Option<u64> {
        (self.installed(root) == Installed::Earlier).then(|| self.size())
    }

    // Recovery compares a backup with the current pin when there is one; an
    // earlier revision is accepted by its marker and non-empty files.
    fn recovery_manifest(&self) -> Manifest<'static> {
        self.manifest().unwrap_or(Manifest {
            model: self.id,
            revision: "",
            files: self.files,
        })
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

fn available_space(parent: &Path) -> Result<u64, String> {
    let canonical = parent
        .canonicalize()
        .map_err(|_| "Cannot check free disk space for the Parakeet model directory".to_string())?;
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
        .ok_or_else(|| "Cannot check free disk space for the Parakeet model directory".into())
}

async fn remove_directory(path: &Path, purpose: &str) -> Result<(), String> {
    for attempt in 0..3 {
        match fs::remove_dir_all(path).await {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) if attempt < 2 => {
                tokio::time::sleep(Duration::from_millis(50 * (attempt + 1))).await;
            }
            Err(_) => {
                return Err(format!(
                    "Cannot remove the Parakeet {purpose}. Close programs using the model files and try again."
                ));
            }
        }
    }
    unreachable!()
}

async fn reclaim_transactions(root: &Path, manifest: &Manifest<'_>) -> Result<bool, String> {
    let destination = model_directory(root, manifest.model);
    let mut entries = fs::read_dir(root)
        .await
        .map_err(|_| "Cannot inspect the Parakeet model directory".to_string())?;
    let staging_prefix = format!(".staging-{}-", manifest.model);
    let replaced_prefix = format!(".replaced-{}-", manifest.model);
    let mut staging = Vec::new();
    let mut backups = Vec::new();
    while let Some(entry) = entries
        .next_entry()
        .await
        .map_err(|_| "Cannot inspect the Parakeet model directory".to_string())?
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
            "Parakeet recovery could not inspect a transaction; preserving it for the next start"
        );
        return Ok(false);
    }
    let mut changed = false;
    for path in staging {
        remove_directory(&path, "leftover download transaction").await?;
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
            remove_directory(&destination, "uncommitted model").await?;
            changed = true;
        }
        if let Some(backup) = backup {
            fs::rename(backup, &destination).await.map_err(|_| {
                "Cannot restore the previous Parakeet model. Try downloading again.".to_string()
            })?;
            changed = true;
        }
    }
    for path in backups {
        match inspect_entry_exists(&path) {
            Ok(true) => {
                remove_directory(&path, "leftover download transaction").await?;
                changed = true;
            }
            Ok(false) => {}
            Err(()) => log::warn!("Parakeet recovery could not inspect a transaction; preserving it for the next start"),
        }
    }
    Ok(changed)
}

pub async fn recover_on_startup(
    root: &Path,
    operation_lock: &tokio::sync::Mutex<()>,
) -> Result<bool, String> {
    let _guard = operation_lock.lock().await;
    fs::create_dir_all(root)
        .await
        .map_err(|_| "Cannot inspect the Parakeet model directory".to_string())?;
    let mut changed = false;
    for model in MODELS {
        changed |= reclaim_transactions(root, &model.recovery_manifest()).await?;
    }
    Ok(changed)
}

#[derive(Clone, Copy)]
enum PublishPoint {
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

async fn rollback(destination: &Path, backup: &Path, old_exists: bool) -> Result<(), String> {
    // Invalidate first, even if Windows refuses to remove the new directory.
    match fs::remove_file(destination.join(MARKER)).await {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err("Rollback failed to invalidate the Parakeet model marker".into()),
    }
    remove_directory(destination, "uncommitted model during rollback")
        .await
        .map_err(|error| format!("Rollback failed: {error}"))?;
    if old_exists {
        fs::rename(backup, destination)
            .await
            .map_err(|_| "Rollback failed to restore the previous Parakeet model".to_string())?;
    }
    Ok(())
}

async fn with_cancel<T>(
    flag: &AtomicBool,
    operation: impl std::future::Future<Output = Result<T, reqwest::Error>>,
    stall: Duration,
) -> Result<T, String> {
    let mut operation = Box::pin(operation);
    let deadline = tokio::time::sleep(stall);
    tokio::pin!(deadline);
    loop {
        cancelled(flag)?;
        tokio::select! {
            result = &mut operation => return result.map_err(|_| "Parakeet download failed. Check your connection and try again.".into()),
            () = &mut deadline => return Err("Parakeet download stalled. Check your connection and try again.".into()),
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

async fn download_with_hook(
    request: DownloadRequest<'_>,
    url_for: impl Fn(&str) -> String,
    unload: impl std::future::Future<Output = ()>,
    mut progress: impl FnMut(u64, u64),
    hook: impl Fn(PublishPoint),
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
    let _operation = lock_gate_with_cancel(operation_lock, &cancel).await?;
    let destination = model_directory(root, manifest.model);
    let total = total_size(manifest.files);
    fs::create_dir_all(root)
        .await
        .map_err(|_| "Cannot create the Parakeet model directory".to_string())?;
    reclaim_transactions(root, manifest).await?;
    cancelled(&cancel)?;
    if is_downloaded(&destination, manifest.revision, manifest.files) {
        progress(total, total);
        return Ok(());
    }
    let required = total.saturating_mul(2);
    if available_space(root)? < required {
        return Err(format!(
            "Parakeet needs about {} MB of free disk space to download and install. Free space and try again.",
            required.div_ceil(1_000_000)
        ));
    }
    let nonce = uuid::Uuid::new_v4();
    let staging = root.join(format!(".staging-{}-{nonce}", manifest.model));
    fs::create_dir(&staging)
        .await
        .map_err(|_| "Cannot create the Parakeet download staging directory".to_string())?;
    let mut committed = false;
    let result = async {
        let mut downloaded = 0u64;
        for file in manifest.files {
            cancelled(&cancel)?;
            let response =
                with_cancel(&cancel, client.get(url_for(file.name)).send(), stall).await?;
            if !response.status().is_success() {
                return Err(format!(
                    "Parakeet download returned HTTP {}. Try again later.",
                    response.status().as_u16()
                ));
            }
            if response
                .content_length()
                .is_some_and(|length| length != file.size)
            {
                return Err(format!(
                    "Parakeet file {} has the wrong size. Try again.",
                    file.name
                ));
            }
            let mut response = response;
            let mut output = fs::File::create(staging.join(file.name))
                .await
                .map_err(|_| {
                    "Cannot write the Parakeet download. Check free disk space.".to_string()
                })?;
            let mut size = 0u64;
            let mut hash = Sha256::new();
            while let Some(chunk) = with_cancel(&cancel, response.chunk(), stall).await? {
                cancelled(&cancel)?;
                size = size.saturating_add(chunk.len() as u64);
                if size > file.size {
                    return Err(format!(
                        "Parakeet file {} has the wrong size. Try again.",
                        file.name
                    ));
                }
                output.write_all(&chunk).await.map_err(|_| {
                    "Cannot write the Parakeet download. Check free disk space.".to_string()
                })?;
                hash.update(&chunk);
                downloaded += chunk.len() as u64;
                progress(downloaded, total);
            }
            cancelled(&cancel)?;
            // tokio's sync_all can succeed while an earlier buffered write failed;
            // flush first so a disk-full error surfaces here.
            output.flush().await.map_err(|_| {
                "Cannot save the Parakeet download. Check free disk space.".to_string()
            })?;
            output.sync_all().await.map_err(|_| {
                "Cannot save the Parakeet download. Check free disk space.".to_string()
            })?;
            if size != file.size {
                return Err(format!(
                    "Parakeet file {} has the wrong size. Try again.",
                    file.name
                ));
            }
            if format!("{:x}", hash.finalize()) != file.sha256 {
                return Err(format!(
                    "Parakeet file {} failed verification. Try again.",
                    file.name
                ));
            }
        }
        cancelled(&cancel)?;
        let _gate = lock_gate_with_cancel(gate, &cancel).await?;
        unload.await;
        // Another operation or process may have installed a complete revision
        // while bytes were in flight. Recheck while publication is protected.
        if is_downloaded(&destination, manifest.revision, manifest.files) {
            progress(total, total);
            return Ok(());
        }
        cancelled(&cancel)?;
        let backup = root.join(format!(".replaced-{}-{nonce}", manifest.model));
        let old_exists = destination.exists();
        if old_exists {
            fs::rename(&destination, &backup).await.map_err(|_| {
                "Cannot replace the old Parakeet model. Close the app and try again.".to_string()
            })?;
        }
        let publish_result = async {
            fs::rename(&staging, &destination)
                .await
                .map_err(|_| "Cannot install the Parakeet model. Try again.".to_string())?;
            let temporary_marker = destination.join(format!("{MARKER}.tmp-{nonce}"));
            let mut marker = fs::File::create(&temporary_marker)
                .await
                .map_err(|_| "Cannot write the Parakeet model marker".to_string())?;
            marker
                .write_all(manifest.revision.as_bytes())
                .await
                .map_err(|_| "Cannot write the Parakeet model marker".to_string())?;
            marker
                .flush()
                .await
                .map_err(|_| "Cannot write the Parakeet model marker".to_string())?;
            marker
                .sync_all()
                .await
                .map_err(|_| "Cannot sync the Parakeet model marker".to_string())?;
            drop(marker);
            hook(PublishPoint::BeforeCommit);
            cancelled(&cancel)?;
            fs::rename(&temporary_marker, destination.join(MARKER))
                .await
                .map_err(|_| "Cannot commit the Parakeet model marker".to_string())?;
            committed = true;
            Ok::<(), String>(())
        }
        .await;
        if let Err(error) = publish_result {
            hook(PublishPoint::BeforeRollback);
            if let Err(rollback_error) = rollback(&destination, &backup, old_exists).await {
                return Err(format!("{error}; {rollback_error}"));
            }
            return Err(error);
        }
        drop(_gate);
        hook(PublishPoint::AfterCommit);
        // The marker rename committed the install. Cleanup cannot turn success
        // into a reported failure; restart recovery will retry any leftover backup.
        if old_exists {
            if let Err(error) = remove_directory(&backup, "previous model backup").await {
                log::warn!("{error}");
            }
        }
        Ok(())
    }
    .await;
    let cleanup = remove_directory(&staging, "download staging directory").await;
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

/// Installs the model's current files. Over an earlier verified folder this is
/// the update: the old files keep working until the new set is verified and
/// published, and a failed or cancelled update leaves them in place.
#[allow(clippy::too_many_arguments)]
pub async fn download_published(
    model: &OnnxModel,
    client: &Client,
    root: &Path,
    operation_lock: &tokio::sync::Mutex<()>,
    gate: &tokio::sync::Mutex<()>,
    unload: impl std::future::Future<Output = ()>,
    cancel: Arc<AtomicBool>,
    progress: impl FnMut(u64, u64),
) -> Result<(), String> {
    let Some(release) = model.current() else {
        return Err("This Parakeet model can't be downloaded yet.".into());
    };
    let manifest = Manifest {
        model: model.id,
        revision: release.published.revision,
        files: release.files,
    };
    download(
        DownloadRequest {
            client,
            root,
            manifest: &manifest,
            operation_lock,
            gate,
            cancel,
            stall: STALL,
        },
        |name| release.published.file_url(name),
        unload,
        progress,
    )
    .await
}

/// Serialize against download, then hold the shared model gate only while
/// unloading and removing the active model.
pub async fn delete(
    operation_lock: &tokio::sync::Mutex<()>,
    gate: &tokio::sync::Mutex<()>,
    root: &Path,
    model: &OnnxModel,
    unload: impl std::future::Future<Output = ()>,
) -> Result<(), String> {
    let _operation = operation_lock.lock().await;
    reclaim_transactions(root, &model.recovery_manifest()).await?;
    {
        let _guard = gate.lock().await;
        unload.await;
        remove_directory(&model.directory(root), "model directory").await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    const TEST_FILES: [ModelFile; 3] = [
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

    async fn write_complete_test_model(path: &Path) {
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

    #[tokio::test]
    async fn startup_recovery_restores_complete_backup_and_preserves_commits() {
        let manifest = Manifest {
            model: MODEL_ID,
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

    async fn server(fail: Option<(&'static str, u16)>, stall: bool) -> String {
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
        assert_eq!(total_size(V3.files), 948_100_165);
        assert_eq!(total_size(ULTRA.files), 948_100_405);
        assert!(ULTRA.earlier.is_none());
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
        // Today the istupakov export is still the download, so the folder is
        // current; once ours is published it is the earlier one, with ours offered.
        if V3.ours.is_some() {
            assert_eq!(V3.installed(temp.path()), Installed::Earlier);
            assert_eq!(V3.update_size(temp.path()), Some(948_100_165));
        } else {
            assert_eq!(V3.installed(temp.path()), Installed::Current);
            assert_eq!(V3.update_size(temp.path()), None);
            assert_eq!(V3.size(), 670_479_942);
        }
        assert_eq!(ULTRA.installed(temp.path()), Installed::Missing);
        assert_eq!(ULTRA.is_available(), ULTRA.ours.is_some());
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
}
