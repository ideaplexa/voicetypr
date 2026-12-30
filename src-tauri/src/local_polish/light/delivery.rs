//! Manifest-driven delivery for the Local Light tagger. The embedded
//! artifact manifest pins every byte before download; an install is staged,
//! hash-verified, and published atomically beside the directory the engine reads.
use super::{artifact, Light, MODEL};
use crate::local_polish::delivery::DeliveryState;
use crate::parakeet::download::{self, DownloadRequest, Manifest};
use reqwest::{redirect, Client, Url};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{watch, Mutex as AsyncMutex, RwLock};

const LABEL: &str = "Local Light";

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum LightDeliveryError {
    #[error("Local Light requires Apple Silicon macOS or Windows x64")]
    Unsupported,
    #[error("Local Light is not published for download yet")]
    Unavailable,
    #[error("Another Local Light model operation is in progress")]
    Busy,
    #[error("The Local Light download was cancelled")]
    Cancelled,
    #[error("Local Light could not finish installing. Check your connection and free space, then try again")]
    Install,
    #[error("The Local Light model did not verify. Repair the download before using it")]
    Corrupt,
    #[error("Local Light could not remove its model. Close the app and try again")]
    Delete,
    #[error("Local Light has an invalid release manifest")]
    Manifest,
}

use LightDeliveryError as Error;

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

struct Pending {
    delivery: Arc<LocalLightDelivery>,
    cancel: Arc<AtomicBool>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        let mut pending = self.delivery.pending.lock().unwrap();
        if !pending
            .as_ref()
            .is_some_and(|flag| Arc::ptr_eq(flag, &self.cancel))
        {
            return;
        }
        *pending = None;
        if matches!(
            *self.delivery.state.borrow(),
            DeliveryState::Downloading { .. }
        ) {
            self.delivery.publish_state(DeliveryState::Cancelled);
        }
    }
}

pub struct LocalLightDelivery {
    root: PathBuf,
    release: artifact::ParsedRelease,
    platform: Option<&'static str>,
    client: Client,
    state: watch::Sender<DeliveryState>,
    pending: Mutex<Option<Arc<AtomicBool>>>,
    operations: AsyncMutex<()>,
    publication: AsyncMutex<()>,
    promotion: AsyncMutex<()>,
    installed: Arc<RwLock<()>>,
    light: Option<Light>,
}

impl LocalLightDelivery {
    pub(crate) fn new(app_local_data: &Path) -> Result<Self, Error> {
        Self::from_release_text(app_local_data, artifact::RELEASE, artifact::platform_key())
    }

    fn from_release_text(
        app_local_data: &Path,
        text: &'static str,
        platform: Option<&'static str>,
    ) -> Result<Self, Error> {
        let release = artifact::parse_release(text).map_err(|_| Error::Manifest)?;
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
        let supported = platform.is_some_and(|key| release.delivery_artifact(key).is_some());
        Ok(Self {
            root: app_local_data.join(artifact::DIRECTORY),
            release,
            platform: platform.filter(|_| supported),
            client,
            state: watch::Sender::new(if supported {
                DeliveryState::Unchecked
            } else {
                DeliveryState::Unsupported
            }),
            pending: Mutex::new(None),
            operations: AsyncMutex::new(()),
            publication: AsyncMutex::new(()),
            promotion: AsyncMutex::new(()),
            installed: Arc::new(RwLock::new(())),
            light: None,
        })
    }

    #[cfg(test)]
    pub(crate) fn fixture(
        app_local_data: &Path,
        text: &'static str,
        platform: Option<&'static str>,
    ) -> Result<Self, Error> {
        Self::from_release_text(app_local_data, text, platform)
    }

    pub(crate) fn with_light(mut self, light: Light) -> Self {
        let mut light = light;
        light.share_install_lock(self.installed.clone());
        self.light = Some(light);
        self
    }

    pub(crate) fn install_lock(&self) -> Arc<RwLock<()>> {
        self.installed.clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<DeliveryState> {
        self.state.subscribe()
    }

    pub(crate) fn supported(&self) -> bool {
        self.platform.is_some()
    }

    pub(crate) fn platform(&self) -> Option<&'static str> {
        self.platform
    }

    pub(crate) fn download_size(&self) -> u64 {
        self.artifact().map_or(0, |artifact| artifact.download_size)
    }

    /// The primary model payload size shown in Settings. Tokenizer and licence
    /// files are included in download progress and installed footprint, but not
    /// in the headline model size.
    pub(crate) fn model_size(&self) -> u64 {
        self.artifact()
            .and_then(|artifact| artifact.files.first().map(|file| file.size))
            .unwrap_or(0)
    }

    /// Bytes currently present under the pinned names. This is informational;
    /// Ready is only ever published after the full hashes verify.
    pub(crate) async fn installed_size(&self) -> u64 {
        let Some(artifact) = self.artifact() else {
            return 0;
        };
        let directory = self.destination();
        let mut size = 0u64;
        for file in &artifact.files {
            if let Ok(metadata) = tokio::fs::symlink_metadata(directory.join(file.name)).await {
                if metadata.is_file() {
                    size = size.saturating_add(metadata.len());
                }
            }
        }
        size
    }

    pub(crate) fn published(&self) -> bool {
        self.release.source().is_some()
    }

    fn artifact(&self) -> Option<artifact::DeliveryArtifact> {
        self.release.delivery_artifact(self.platform?)
    }

    fn destination(&self) -> PathBuf {
        download::model_directory(&self.root, MODEL)
    }

    fn publish_state(&self, state: DeliveryState) {
        self.state.send_if_modified(|current| {
            if *current == state {
                false
            } else {
                *current = state;
                true
            }
        });
    }

    pub fn cancel(&self) {
        if let Some(flag) = self.pending.lock().unwrap().as_ref() {
            flag.store(true, Ordering::SeqCst);
        }
    }

    /// Exit teardown: cancellation is prompt, then teardown briefly waits for
    /// the transaction task to unwind its staging state before the runtime's
    /// native shutdown order continues.
    pub(crate) async fn shutdown(&self) {
        self.cancel();
        for _ in 0..20 {
            if self.pending.lock().unwrap().is_none() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    }

    pub(crate) fn install_or_repair(
        self: &Arc<Self>,
    ) -> impl std::future::Future<Output = Result<(), Error>> + use<> {
        let task = self.start_install();
        async move { task?.await.map_err(|_| Error::Install)? }
    }

    fn start_install(
        self: &Arc<Self>,
    ) -> Result<tokio::task::JoinHandle<Result<(), Error>>, Error> {
        if !self.supported() {
            return Err(Error::Unsupported);
        }
        if self.release.source().is_none() {
            return Err(Error::Unavailable);
        }
        let _runtime = tokio::runtime::Handle::try_current().map_err(|_| Error::Install)?;
        let Some(artifact) = self.artifact() else {
            return Err(Error::Unsupported);
        };
        if self.installed.try_write().is_err() {
            return Err(Error::Busy);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut pending = self.pending.lock().unwrap();
            if pending.is_some() {
                return Err(Error::Busy);
            }
            *pending = Some(cancel.clone());
            self.publish_state(DeliveryState::Downloading {
                received: 0,
                total: artifact.download_size,
            });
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
        if cancel.load(Ordering::SeqCst) {
            self.publish_state(DeliveryState::Cancelled);
            return Err(Error::Cancelled);
        }
        let Some(artifact) = self.artifact() else {
            self.publish_state(DeliveryState::Unsupported);
            return Err(Error::Unsupported);
        };
        let Some(source) = self.release.source() else {
            self.publish_state(DeliveryState::Unavailable);
            return Err(Error::Unavailable);
        };
        let manifest = Manifest {
            model: MODEL,
            label: LABEL,
            revision: artifact.revision,
            files: &artifact.files,
        };
        let result = download::download_verified_with_unload(
            DownloadRequest {
                client: &self.client,
                root: &self.root,
                manifest: &manifest,
                operation_lock: &self.operations,
                gate: &self.publication,
                cancel: cancel.clone(),
                stall: download::STALL,
            },
            |name| artifact::file_url(&source, name),
            async {
                if let Some(light) = &self.light {
                    light.unload().await;
                }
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

    /// Hash every pinned byte, then commit the revision marker for a correct
    /// manual install. Downloaded installs already carry the marker, but a
    /// manually copied tree is equally valid once this full verification has
    /// passed; it must not stay NeedsRepair merely because the user did not
    /// know the implementation's marker file.
    async fn verify_or_promote(&self, artifact: &artifact::DeliveryArtifact) -> bool {
        let directory = self.destination();
        let manifest = Manifest {
            model: MODEL,
            label: LABEL,
            revision: artifact.revision,
            files: &artifact.files,
        };
        let marker_matches = tokio::fs::read_to_string(directory.join(download::MARKER))
            .await
            .ok()
            .as_deref()
            == Some(artifact.revision);
        if marker_matches {
            return download::verify_installed(&directory, &manifest, None).await;
        }
        if !download::verify_files(&directory, &artifact.files, None).await {
            return false;
        }
        let _promotion = self.promotion.lock().await;
        let nonce = uuid::Uuid::new_v4();
        let temporary = directory.join(format!("{}.tmp-local-light-{nonce}", download::MARKER));
        let written = async {
            let mut marker = tokio::fs::File::create(&temporary).await.ok()?;
            use tokio::io::AsyncWriteExt;
            marker.write_all(artifact.revision.as_bytes()).await.ok()?;
            marker.flush().await.ok()?;
            marker.sync_all().await.ok()?;
            drop(marker);
            if tokio::fs::rename(&temporary, directory.join(download::MARKER))
                .await
                .is_err()
            {
                let _ = tokio::fs::remove_file(directory.join(download::MARKER)).await;
                tokio::fs::rename(&temporary, directory.join(download::MARKER))
                    .await
                    .ok()?;
            }
            Some(())
        }
        .await;
        if written.is_none() {
            let _ = tokio::fs::remove_file(&temporary).await;
            return false;
        }
        true
    }

    async fn contents_state(&self) -> DeliveryState {
        if !self.supported() {
            return DeliveryState::Unsupported;
        }
        let Some(artifact) = self.artifact() else {
            return DeliveryState::Unsupported;
        };
        let directory = self.destination();
        let exists = tokio::fs::try_exists(&directory).await.unwrap_or(false);
        if exists && self.verify_or_promote(&artifact).await {
            return DeliveryState::Ready;
        }
        let mut any_file = false;
        for file in &artifact.files {
            if tokio::fs::try_exists(directory.join(file.name))
                .await
                .unwrap_or(false)
            {
                any_file = true;
                break;
            }
        }
        if any_file {
            DeliveryState::NeedsRepair
        } else if self.release.source().is_some() {
            DeliveryState::NotInstalled
        } else {
            DeliveryState::Unavailable
        }
    }

    /// Reconciles the published state with the verified bytes on disk. A full
    /// hash is deliberate: a manually copied install is Ready only when every
    /// pinned file verifies.
    pub(crate) async fn refresh(&self) -> DeliveryState {
        if matches!(
            *self.state.borrow(),
            DeliveryState::Downloading { .. } | DeliveryState::Unsupported
        ) {
            return *self.state.borrow();
        }
        let Ok(_lease) = self.installed.clone().try_read_owned() else {
            return *self.state.borrow();
        };
        let state = self.contents_state().await;
        self.publish_state(state);
        state
    }

    pub(crate) async fn recover(&self) -> Result<(), Error> {
        let _operation = self.operations.try_lock().map_err(|_| Error::Busy)?;
        let _owned = self.installed.try_write().map_err(|_| Error::Busy)?;
        if tokio::fs::try_exists(&self.root)
            .await
            .map_err(|_| Error::Corrupt)?
        {
            let Some(artifact) = self.artifact() else {
                return Ok(());
            };
            let manifest = Manifest {
                model: MODEL,
                label: LABEL,
                revision: artifact.revision,
                files: &artifact.files,
            };
            download::reclaim_transactions(&self.root, &manifest)
                .await
                .map_err(|_| Error::Corrupt)?;
        }
        Ok(())
    }

    pub(crate) async fn remove(&self) -> Result<(), Error> {
        if !self.supported() {
            return Err(Error::Unsupported);
        }
        let _operation = self.operations.try_lock().map_err(|_| Error::Busy)?;
        let _owned = self.installed.try_write().map_err(|_| Error::Busy)?;
        let Some(artifact) = self.artifact() else {
            return Err(Error::Unsupported);
        };
        let manifest = Manifest {
            model: MODEL,
            label: LABEL,
            revision: artifact.revision,
            files: &artifact.files,
        };
        if tokio::fs::try_exists(&self.root)
            .await
            .map_err(|_| Error::Delete)?
        {
            download::delete_locked(&self.publication, &self.root, &manifest, async {
                if let Some(light) = &self.light {
                    light.unload().await;
                }
            })
            .await
            .map_err(|_| Error::Delete)?;
        }
        self.publish_state(if self.release.source().is_some() {
            DeliveryState::NotInstalled
        } else {
            DeliveryState::Unavailable
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests;
