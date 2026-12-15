use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{watch, Mutex};
use tokio_util::sync::CancellationToken;

pub mod delivery;
pub(crate) mod labs;
#[cfg(test)]
mod labs_tests;
pub(crate) mod light;
mod server;
#[cfg(test)]
mod tests;

use server::Server;

const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
const GENERATION_TIMEOUT: Duration = Duration::from_secs(20);
const IDLE_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum LocalPolishError {
    #[error("Local Polish is not supported on this device")]
    Unsupported,
    #[error("Local Polish request was cancelled or replaced")]
    Obsolete,
    #[error("Local Polish helper could not start")]
    Start,
    #[error("Local Polish helper disconnected")]
    Transport,
    #[error("Local Polish timed out")]
    Timeout,
    #[error("Local Polish input exceeds the helper limit")]
    InputLimit,
    #[error("Local Polish helper did not return a complete answer")]
    Response,
}

use LocalPolishError as Error;

fn platform_supported() -> bool {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    return true;
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    return std::arch::is_x86_feature_detected!("avx2")
        && std::arch::is_x86_feature_detected!("fma")
        && std::arch::is_x86_feature_detected!("f16c")
        && std::arch::is_x86_feature_detected!("bmi1")
        && std::arch::is_x86_feature_detected!("bmi2");
    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "windows", target_arch = "x86_64")
    )))]
    false
}

fn packaged_helper() -> Result<PathBuf, Error> {
    if !platform_supported() {
        return Err(Error::Unsupported);
    }
    let exe = std::env::current_exe().map_err(|_| Error::Start)?;
    let directory = exe.parent().ok_or(Error::Start)?;
    let name = if cfg!(target_os = "windows") {
        "local-polish-sidecar.exe"
    } else {
        "local-polish-sidecar"
    };
    let helper = directory.join(name);
    if !helper.is_file() {
        return Err(Error::Unsupported);
    }
    Ok(helper)
}

#[derive(Clone)]
pub struct LocalPolishWorker(Arc<Inner>);

struct Inner {
    helper: PathBuf,
    model: PathBuf,
    supported: bool,
    startup_timeout: Duration,
    generation_timeout: Duration,
    idle_timeout: Duration,
    latest: watch::Sender<Option<u64>>,
    shutdown: CancellationToken,
    slot: Mutex<Option<Idle>>,
}

struct Idle {
    server: Server,
    expiry: CancellationToken,
}

impl LocalPolishWorker {
    pub fn new(verified_model: PathBuf) -> Result<Self, LocalPolishError> {
        Ok(Self::at(packaged_helper()?, verified_model, true))
    }

    fn at(helper: PathBuf, model: PathBuf, supported: bool) -> Self {
        Self(Arc::new(Inner {
            helper,
            model,
            supported,
            startup_timeout: STARTUP_TIMEOUT,
            generation_timeout: GENERATION_TIMEOUT,
            idle_timeout: IDLE_TIMEOUT,
            latest: watch::Sender::new(None),
            shutdown: CancellationToken::new(),
            slot: Mutex::new(None),
        }))
    }

    pub async fn complete(
        &self,
        generation: u64,
        system: &str,
        input: &str,
        cancel: &CancellationToken,
    ) -> Result<String, LocalPolishError> {
        let inner = &self.0;
        if !inner.supported {
            return Err(Error::Unsupported);
        }
        if cancel.is_cancelled() || inner.shutdown.is_cancelled() {
            return Err(Error::Obsolete);
        }
        let mut latest = inner.latest.subscribe();
        if !inner.latest.send_if_modified(|current| {
            if current.is_some_and(|id| id >= generation) {
                return false;
            }
            *current = Some(generation);
            true
        }) {
            return Err(Error::Obsolete);
        }
        let obsolete = async {
            tokio::select! {
                _ = cancel.cancelled() => {},
                _ = inner.shutdown.cancelled() => {},
                _ = latest.wait_for(|id| id.is_some_and(|id| id > generation)) => {},
            }
        };
        tokio::pin!(obsolete);

        let mut slot = tokio::select! {
            biased;
            _ = &mut obsolete => return Err(Error::Obsolete),
            guard = inner.slot.lock() => guard,
        };
        if cancel.is_cancelled()
            || inner.shutdown.is_cancelled()
            || inner.latest.borrow().is_some_and(|id| id > generation)
        {
            return Err(Error::Obsolete);
        }

        let server = match slot.take() {
            Some(idle) => {
                idle.expiry.cancel();
                idle.server
            }
            None => {
                let mut launch = Server::spawn(&inner.helper, &inner.model)?;
                let ready = tokio::select! {
                    biased;
                    _ = &mut obsolete => Err(Error::Obsolete),
                    result = tokio::time::timeout(inner.startup_timeout, launch.ready()) =>
                        result.unwrap_or(Err(Error::Timeout)),
                };
                if let Err(error) = ready {
                    launch.reap().await;
                    return Err(error);
                }
                launch
            }
        };

        let result = tokio::select! {
            biased;
            _ = &mut obsolete => Err(Error::Obsolete),
            result = tokio::time::timeout(inner.generation_timeout, server.complete(system, input)) =>
                result.unwrap_or(Err(Error::Timeout)),
        };
        let result = if cancel.is_cancelled()
            || inner.shutdown.is_cancelled()
            || inner.latest.borrow().is_some_and(|id| id > generation)
        {
            Err(Error::Obsolete)
        } else {
            result
        };
        if result.is_err() {
            server.reap().await;
            return result;
        }
        Self::park(inner, &mut slot, server);
        result
    }

    fn park(inner: &Arc<Inner>, slot: &mut Option<Idle>, server: Server) {
        let expiry = CancellationToken::new();
        *slot = Some(Idle {
            server,
            expiry: expiry.clone(),
        });
        let worker = Arc::downgrade(inner);
        let idle_timeout = inner.idle_timeout;
        tokio::spawn(async move {
            tokio::select! {
                _ = expiry.cancelled() => {},
                _ = tokio::time::sleep(idle_timeout) => {
                    if let Some(worker) = worker.upgrade() {
                        let mut slot = worker.slot.lock().await;
                        if !expiry.is_cancelled() {
                            if let Some(idle) = slot.take() {
                                idle.server.reap().await;
                            }
                        }
                    }
                }
            }
        });
    }

    pub async fn shutdown(&self) {
        self.0.shutdown.cancel();
        let mut slot = self.0.slot.lock().await;
        if let Some(idle) = slot.take() {
            idle.expiry.cancel();
            idle.server.reap().await;
        }
    }
}
