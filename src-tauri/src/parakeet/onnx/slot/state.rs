use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex};

use tokio::sync::Mutex as AsyncMutex;

pub(super) type Factory<M> = dyn Fn(&Path, &dyn Fn() -> bool) -> Result<M, String> + Send + Sync;

pub(super) struct State<M> {
    pub(super) directory: Option<PathBuf>,
    pub(super) model: Option<M>,
}

pub(super) struct Core<M> {
    pub(super) state: Mutex<State<M>>,
    pub(super) current_directory: Mutex<Option<PathBuf>>,
    pub(super) lifecycle: AsyncMutex<()>,
    pub(super) generation: AtomicU64,
    pub(super) unload_epoch: AtomicU64,
    pub(super) shutdown_started: AtomicBool,
    pub(super) admitting: AtomicBool,
    pub(super) cancel_worker: AtomicBool,
    pub(super) takes: Mutex<usize>,
    pub(super) factory: Arc<Factory<M>>,
}

/// One admitted transcription, counted until its worker finishes.
pub(super) struct Take<M> {
    pub(super) core: Arc<Core<M>>,
}

/// Admission for one transcription on the loaded model. A publish of that
/// model waits until every admitted take has finished.
pub struct Admitted<M> {
    pub(super) take: Take<M>,
    pub(super) generation: u64,
}

impl<M> Drop for Take<M> {
    fn drop(&mut self) {
        *self
            .core
            .takes
            .lock()
            .unwrap_or_else(|error| error.into_inner()) -= 1;
    }
}

pub struct Slot<M> {
    pub(super) core: Arc<Core<M>>,
}
