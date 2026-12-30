use crate::parakeet::download::{self, DownloadRequest, Manifest, ModelFile};
use reqwest::{redirect, Client, Url};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{watch, Mutex as AsyncMutex, OwnedRwLockReadGuard, RwLock};

const MODEL: &str = "lfm25-350m-r3-q8";
const DIRECTORY: &str = "local-polish";
const WEIGHTS: &str = "r3-q8.gguf";
const LICENCE: &str = "LICENSE";
const MODIFIED: &str = "MODIFIED-WEIGHTS.txt";
const RUNTIME: &str = "b1b770d90d94cad9e9ea5b993bdbc383a522fb28";
const PROMPT_SHA256: &str = "af70c90430ea1f0b8b54fbf119ef8886bb17fca36fefd3f3992ec3457230b331";
const LICENCE_SHA256: &str = "4d28ca14dedc0b3d0fcc2b3339f0e79931faa33874f3d24f522183a8fc70068c";
const RELEASE: &str = include_str!("../../models/local-polish/artifact.json");

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum DeliveryState {
    Unsupported,
    Unavailable,
    Unchecked,
    NotInstalled,
    Downloading { received: u64, total: u64 },
    Ready,
    NeedsRepair,
    Cancelled,
    Failed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum DeliveryError {
    #[error("Local Polish is not available for download")]
    Unavailable,
    #[error("Another Local Polish model operation is in progress")]
    Busy,
    #[error("The Local Polish download was cancelled")]
    Cancelled,
    #[error("Local Polish could not finish installing. Check your connection and free space, then try again")]
    Install,
    #[error("The Local Polish model is not installed")]
    NotInstalled,
    #[error("The Local Polish model did not verify. Repair the download before using it")]
    Corrupt,
    #[error("Local Polish could not remove its model. Close the helper and try again")]
    Delete,
    #[error("Local Polish has an invalid release manifest")]
    Manifest,
}

use DeliveryError as Error;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReleaseManifest<'a> {
    artifact_revision: &'a str,
    runtime_commit: &'a str,
    prompt_sha256: &'a str,
    #[serde(borrow)]
    source: Option<Source<'a>>,
    #[serde(borrow)]
    files: [ReleaseFile<'a>; 3],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReleaseFile<'a> {
    name: &'a str,
    size: u64,
    sha256: &'a str,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source<'a> {
    host: &'a str,
    repository: &'a str,
    revision: &'a str,
}

fn hex_id(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn valid_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= 96
        && slug
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn allowed_host(host: &str) -> bool {
    host == "https://huggingface.co"
        || cfg!(test)
            && Url::parse(host).is_ok_and(|url| {
                url.scheme() == "http"
                    && url.host_str() == Some("127.0.0.1")
                    && url.port().is_some()
                    && url.path() == "/"
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.query().is_none()
                    && url.fragment().is_none()
            })
}

fn accepted_redirect(url: &Url) -> bool {
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port_or_known_default() != Some(443)
    {
        return false;
    }
    url.host_str().is_some_and(|host| {
        matches!(
            host,
            "huggingface.co" | "cdn-lfs.huggingface.co" | "cas-bridge.xethub.hf.co"
        ) || host
            .strip_suffix(".hf.co")
            .is_some_and(|sub| sub.starts_with("cdn-lfs-") && !sub.contains('.'))
            || host.strip_suffix(".cdn.hf.co").is_some_and(|sub| {
                !sub.is_empty()
                    && sub.split('.').all(|label| {
                        !label.is_empty()
                            && label
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                            && !label.starts_with('-')
                            && !label.ends_with('-')
                    })
            })
    })
}

impl ReleaseManifest<'static> {
    fn parse(text: &'static str) -> Result<Self, Error> {
        let manifest: Self = serde_json::from_str(text).map_err(|_| Error::Manifest)?;
        if !hex_id(manifest.artifact_revision, 40)
            || manifest.runtime_commit != RUNTIME
            || manifest.prompt_sha256 != PROMPT_SHA256
            || manifest.files[1].sha256 != LICENCE_SHA256
            || manifest
                .files
                .iter()
                .try_fold(0u64, |total, file| total.checked_add(file.size))
                .is_none()
            || manifest
                .files
                .iter()
                .zip([WEIGHTS, LICENCE, MODIFIED])
                .any(|(file, expected)| {
                    file.name != expected || file.size == 0 || !hex_id(file.sha256, 64)
                })
            || manifest.source.as_ref().is_some_and(|source| {
                !allowed_host(source.host)
                    || !hex_id(source.revision, 40)
                    || !source
                        .repository
                        .split_once('/')
                        .is_some_and(|(owner, name)| {
                            owner.eq_ignore_ascii_case("IdeaPlexa") && valid_slug(name)
                        })
            })
        {
            return Err(Error::Manifest);
        }
        Ok(manifest)
    }

    fn files(&self) -> [ModelFile; 3] {
        self.files.each_ref().map(|file| ModelFile {
            name: file.name,
            size: file.size,
            sha256: file.sha256,
        })
    }

    fn transaction<'a>(&'a self, files: &'a [ModelFile]) -> Manifest<'a> {
        Manifest {
            model: MODEL,
            label: "Local Polish",
            revision: self.artifact_revision,
            files,
        }
    }
}

struct Admission {
    enabled: bool,
    pending: Option<Arc<AtomicBool>>,
}

pub struct LocalPolishDelivery {
    root: PathBuf,
    manifest: ReleaseManifest<'static>,
    client: Client,
    state: watch::Sender<DeliveryState>,
    admission: Mutex<Admission>,
    operations: AsyncMutex<()>,
    publication: AsyncMutex<()>,
    installed: Arc<RwLock<()>>,
    worker: Option<Arc<super::labs::Worker>>,
}

pub struct VerifiedModel {
    path: PathBuf,
    _lease: OwnedRwLockReadGuard<()>,
}

impl VerifiedModel {
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[cfg(test)]
    pub(super) fn fixture(path: PathBuf, lease: OwnedRwLockReadGuard<()>) -> Self {
        Self {
            path,
            _lease: lease,
        }
    }
}

struct Pending {
    delivery: Arc<LocalPolishDelivery>,
    cancel: Arc<AtomicBool>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        let mut admission = self.delivery.admission.lock().unwrap();
        if !admission
            .pending
            .as_ref()
            .is_some_and(|flag| Arc::ptr_eq(flag, &self.cancel))
        {
            return;
        }
        admission.pending = None;
        if matches!(
            *self.delivery.state.borrow(),
            DeliveryState::Downloading { .. }
        ) {
            self.delivery.set_state(DeliveryState::Cancelled);
        }
    }
}

impl LocalPolishDelivery {
    #[cfg(test)]
    pub(super) async fn fixture_lease(&self) -> VerifiedModel {
        VerifiedModel::fixture(
            self.destination().join(WEIGHTS),
            self.installed.clone().read_owned().await,
        )
    }

    #[cfg(test)]
    pub(super) fn fixture_can_write(&self) -> bool {
        self.installed.try_write().is_ok()
    }

    pub fn new(app_local_data: &Path) -> Result<Self, Error> {
        Self::from_manifest(app_local_data, RELEASE)
    }

    fn from_manifest(app_local_data: &Path, manifest: &'static str) -> Result<Self, Error> {
        let manifest = ReleaseManifest::parse(manifest)?;
        let client = Client::builder()
            .connect_timeout(download::STALL)
            .redirect(redirect::Policy::custom(|attempt| {
                if attempt.previous().len() >= 4 || !accepted_redirect(attempt.url()) {
                    attempt.stop()
                } else {
                    attempt.follow()
                }
            }))
            .build()
            .map_err(|_| Error::Manifest)?;
        Ok(Self {
            root: app_local_data.join(DIRECTORY),
            manifest,
            client,
            state: watch::Sender::new(DeliveryState::Unavailable),
            admission: Mutex::new(Admission {
                enabled: false,
                pending: None,
            }),
            operations: AsyncMutex::new(()),
            publication: AsyncMutex::new(()),
            installed: Arc::new(RwLock::new(())),
            worker: None,
        })
    }

    pub(super) fn with_worker(mut self, worker: Arc<super::labs::Worker>) -> Self {
        self.worker = Some(worker);
        self
    }

    async fn pause_worker(&self) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        match &self.worker {
            Some(worker) => Some(worker.pause().await),
            None => None,
        }
    }

    pub fn subscribe(&self) -> watch::Receiver<DeliveryState> {
        self.state.subscribe()
    }

    pub fn set_admitted(&self, admitted: bool) {
        let mut admission = self.admission.lock().unwrap();
        if admission.enabled == admitted {
            return;
        }
        admission.enabled = admitted;
        if admitted {
            self.set_state(DeliveryState::Unchecked);
        } else {
            if let Some(flag) = &admission.pending {
                flag.store(true, Ordering::SeqCst);
            }
            self.set_state(DeliveryState::Unavailable);
        }
    }

    pub fn cancel(&self) {
        if let Some(flag) = &self.admission.lock().unwrap().pending {
            flag.store(true, Ordering::SeqCst);
        }
    }

    fn set_state(&self, state: DeliveryState) {
        self.state.send_if_modified(|current| {
            if *current == state {
                false
            } else {
                *current = state;
                true
            }
        });
    }

    fn publish_state(&self, state: DeliveryState) {
        let admission = self.admission.lock().unwrap();
        if admission.enabled {
            self.set_state(state);
        }
    }

    fn destination(&self) -> PathBuf {
        download::model_directory(&self.root, MODEL)
    }

    pub fn install_or_repair(
        self: &Arc<Self>,
    ) -> impl std::future::Future<Output = Result<(), Error>> + use<> {
        let task = self.start_install();
        async move { task?.await.map_err(|_| Error::Install)? }
    }

    fn start_install(
        self: &Arc<Self>,
    ) -> Result<tokio::task::JoinHandle<Result<(), Error>>, Error> {
        if self.manifest.source.is_none() {
            return Err(Error::Unavailable);
        }
        let _runtime = tokio::runtime::Handle::try_current().map_err(|_| Error::Install)?;
        if self.installed.try_write().is_err() {
            return Err(Error::Busy);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let total = download::total_size(&self.manifest.files());
        {
            let mut admission = self.admission.lock().unwrap();
            if !admission.enabled {
                return Err(Error::Unavailable);
            }
            if admission.pending.is_some() {
                return Err(Error::Busy);
            }
            admission.pending = Some(cancel.clone());
            self.set_state(DeliveryState::Downloading { received: 0, total });
        }
        let pending = Pending {
            delivery: self.clone(),
            cancel,
        };
        Ok(tokio::spawn(async move {
            pending.delivery.install_transaction(&pending.cancel).await
        }))
    }

    async fn install_transaction(&self, cancel: &Arc<AtomicBool>) -> Result<(), Error> {
        let _pause = self.pause_worker().await;
        if cancel.load(Ordering::SeqCst) {
            self.publish_state(DeliveryState::Cancelled);
            return Err(Error::Cancelled);
        }
        let source = self.manifest.source.as_ref().ok_or(Error::Unavailable)?;
        let files = self.manifest.files();
        let manifest = self.manifest.transaction(&files);
        let result = download::download_verified(
            DownloadRequest {
                client: &self.client,
                root: &self.root,
                manifest: &manifest,
                operation_lock: &self.operations,
                gate: &self.publication,
                cancel: cancel.clone(),
                stall: download::STALL,
            },
            |name| {
                format!(
                    "{}/{}/resolve/{}/{name}",
                    source.host, source.repository, source.revision
                )
            },
            |received, total| self.publish_state(DeliveryState::Downloading { received, total }),
            Some(&self.installed),
        )
        .await;
        match result {
            Ok(()) => {
                self.publish_state(DeliveryState::Ready);
                Ok(())
            }
            Err(_) if cancel.load(Ordering::SeqCst) => {
                self.publish_state(DeliveryState::Cancelled);
                Err(Error::Cancelled)
            }
            Err(_) => {
                self.publish_state(DeliveryState::Failed);
                Err(Error::Install)
            }
        }
    }

    pub(crate) fn prompt_digest(&self) -> &'static str {
        self.manifest.prompt_sha256
    }

    pub async fn verify_for_use(&self) -> Result<VerifiedModel, Error> {
        if !self.admission.lock().unwrap().enabled {
            return Err(Error::Unavailable);
        }
        let lease = self
            .installed
            .clone()
            .try_read_owned()
            .map_err(|_| Error::Busy)?;
        let directory = self.destination();
        if !tokio::fs::try_exists(&directory)
            .await
            .map_err(|_| Error::Corrupt)?
        {
            self.publish_state(DeliveryState::NotInstalled);
            return Err(Error::NotInstalled);
        }
        let files = self.manifest.files();
        let manifest = self.manifest.transaction(&files);
        if !download::verify_installed(&directory, &manifest, None).await {
            self.publish_state(DeliveryState::NeedsRepair);
            return Err(Error::Corrupt);
        }
        if !self.admission.lock().unwrap().enabled {
            return Err(Error::Unavailable);
        }
        self.publish_state(DeliveryState::Ready);
        Ok(VerifiedModel {
            path: directory.join(WEIGHTS),
            _lease: lease,
        })
    }

    pub async fn recover(self: &Arc<Self>) -> Result<(), Error> {
        if self.worker.is_none() {
            return self.recover_inner().await;
        }
        let delivery = self.clone();
        tokio::spawn(async move {
            let _pause = delivery.pause_worker().await;
            delivery.recover_inner().await
        })
        .await
        .map_err(|_| Error::Corrupt)?
    }

    async fn recover_inner(&self) -> Result<(), Error> {
        let _operation = self.operations.try_lock().map_err(|_| Error::Busy)?;
        let _owned = self.installed.try_write().map_err(|_| Error::Busy)?;
        if tokio::fs::try_exists(&self.root)
            .await
            .map_err(|_| Error::Corrupt)?
        {
            let files = self.manifest.files();
            let manifest = self.manifest.transaction(&files);
            download::reclaim_transactions(&self.root, &manifest)
                .await
                .map_err(|_| Error::Corrupt)?;
        }
        Ok(())
    }

    pub async fn remove(self: &Arc<Self>) -> Result<(), Error> {
        if self.worker.is_none() {
            return self.remove_inner().await;
        }
        let delivery = self.clone();
        tokio::spawn(async move {
            let _pause = delivery.pause_worker().await;
            delivery.remove_inner().await
        })
        .await
        .map_err(|_| Error::Delete)?
    }

    async fn remove_inner(&self) -> Result<(), Error> {
        let _operation = self.operations.try_lock().map_err(|_| Error::Busy)?;
        let _owned = self.installed.try_write().map_err(|_| Error::Busy)?;
        let files = self.manifest.files();
        let manifest = self.manifest.transaction(&files);
        if tokio::fs::try_exists(&self.root)
            .await
            .map_err(|_| Error::Delete)?
        {
            download::delete_locked(
                &self.publication,
                &self.root,
                &manifest,
                std::future::ready(()),
            )
            .await
            .map_err(|_| Error::Delete)?;
        }
        self.publish_state(DeliveryState::NotInstalled);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
