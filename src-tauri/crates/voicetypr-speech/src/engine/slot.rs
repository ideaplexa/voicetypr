use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::Mutex as AsyncMutex;

use super::{Admitted, EngineError, EngineState, LocalEngine, LocalEngineModel};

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

/// Serialized ownership of one local model.
pub struct EngineSlot<M> {
    core: Arc<Core<M>>,
}

#[cfg(any(test, feature = "test-hooks"))]
pub struct TestHooks<'a> {
    pub lifecycle: &'a AsyncMutex<()>,
    pub unload_epoch: &'a AtomicU64,
    pub admitting: &'a AtomicBool,
    pub cancel_worker: &'a AtomicBool,
}

impl<M: LocalEngineModel> EngineSlot<M> {
    /// The factory polls its second argument to stop a superseded load.
    pub fn new(
        factory: impl Fn(&Path, &dyn Fn() -> bool) -> Result<M, String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            core: Arc::new(Core {
                state: Mutex::new(State {
                    directory: None,
                    model: None,
                }),
                current_directory: Mutex::new(None),
                lifecycle: AsyncMutex::new(()),
                generation: AtomicU64::new(0),
                unload_epoch: AtomicU64::new(0),
                shutdown_started: AtomicBool::new(false),
                admitting: AtomicBool::new(false),
                cancel_worker: AtomicBool::new(false),
                takes: Mutex::new(0),
                factory: Arc::new(factory),
            }),
        }
    }

    pub fn ensure_not_shutdown(&self) -> Result<(), EngineError> {
        if self.core.shutdown_started.load(Ordering::SeqCst) {
            Err(EngineError::ShuttingDown)
        } else {
            Ok(())
        }
    }

    pub fn is_loaded(&self, directory: &Path) -> bool {
        self.core.admitting.load(Ordering::SeqCst)
            && self
                .core
                .current_directory
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .as_deref()
                == Some(directory)
    }

    /// Where the model that admits takes was loaded from; `None` when empty.
    pub fn loaded_directory(&self) -> Option<PathBuf> {
        if !self.core.admitting.load(Ordering::SeqCst) {
            return None;
        }
        self.core
            .current_directory
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    /// `Ready` only while a published model admits takes; a load in progress
    /// that has no model to offer yet reads as `Unloaded`.
    pub fn state(&self) -> EngineState {
        if self.core.shutdown_started.load(Ordering::SeqCst) {
            EngineState::Shutdown
        } else if self.loaded_directory().is_some() {
            EngineState::Ready
        } else {
            EngineState::Unloaded
        }
    }

    /// Admits one transcription on the model loaded from `directory`. Call
    /// with the load gate held, right after loading, so a publish of the model
    /// cannot slip in between and the take is counted before the gate is free.
    pub fn admit(&self, directory: &Path, cancel: &AtomicBool) -> Result<Admitted<M>, EngineError> {
        self.admit_loaded(Some(directory), cancel)
    }

    /// Admission and `unload_if_holding` closing it share the `takes` lock.
    fn admit_loaded(
        &self,
        directory: Option<&Path>,
        cancel: &AtomicBool,
    ) -> Result<Admitted<M>, EngineError> {
        let mut takes = self
            .core
            .takes
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        // Read before the checks: a load that moves the generation after
        // them makes this take's worker stop instead of using the new model.
        let generation = self.core.generation.load(Ordering::SeqCst);
        if self.core.shutdown_started.load(Ordering::SeqCst)
            || !self.core.admitting.load(Ordering::SeqCst)
            || cancel.load(Ordering::SeqCst)
        {
            return Err(EngineError::Cancelled);
        }
        if directory.is_some_and(|directory| {
            self.core
                .current_directory
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .as_deref()
                != Some(directory)
        }) {
            return Err(EngineError::NotLoaded);
        }
        *takes += 1;
        Ok(Admitted {
            core: Arc::clone(&self.core),
            generation,
            directory: directory.map(Path::to_path_buf),
        })
    }

    pub async fn load(
        &self,
        directory: PathBuf,
        cancel: Arc<AtomicBool>,
    ) -> Result<(), EngineError> {
        let unload_epoch = self.core.unload_epoch.load(Ordering::SeqCst);
        let _lifecycle = self.core.lifecycle.lock().await;
        self.ensure_not_shutdown()?;
        if cancel.load(Ordering::SeqCst)
            || self.core.unload_epoch.load(Ordering::SeqCst) != unload_epoch
        {
            return Err(EngineError::Cancelled);
        }
        // A different load supersedes any active worker. A same-directory load
        // waits behind it and reuses the model.
        let same_directory = self
            .core
            .current_directory
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
            == Some(&directory);
        if same_directory && self.core.admitting.load(Ordering::SeqCst) {
            return if cancel.load(Ordering::SeqCst) {
                Err(EngineError::Cancelled)
            } else {
                Ok(())
            };
        }
        if !same_directory {
            self.core.admitting.store(false, Ordering::SeqCst);
            self.core.cancel_worker.store(true, Ordering::SeqCst);
            // Before the generation moves: an admission must never pair the
            // new generation with the old model's directory.
            *self
                .core
                .current_directory
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = None;
        }
        let generation = self.core.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.core.admitting.store(true, Ordering::SeqCst);
        self.core.cancel_worker.store(false, Ordering::SeqCst);
        let core = Arc::clone(&self.core);
        let result = tokio::task::spawn_blocking(move || {
            let mut state = core.state.lock().unwrap_or_else(|error| error.into_inner());
            // Another directory's model is no longer published, so drop it even
            // if this load is cancelled: `unload_if_holding` could not find it.
            // A newer generation owns the state, so leave that alone.
            if core.generation.load(Ordering::SeqCst) == generation
                && state.directory.as_ref() != Some(&directory)
            {
                state.model = None;
                state.directory = None;
            }
            if cancel.load(Ordering::SeqCst)
                || core.shutdown_started.load(Ordering::SeqCst)
                || !core.admitting.load(Ordering::SeqCst)
                || core.generation.load(Ordering::SeqCst) != generation
                || core.unload_epoch.load(Ordering::SeqCst) != unload_epoch
            {
                return Err(EngineError::Cancelled);
            }
            if state.directory.as_ref() == Some(&directory) && state.model.is_some() {
                *core
                    .current_directory
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()) = Some(directory);
                return Ok(());
            }
            state.model = None;
            state.directory = None;
            *core
                .current_directory
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = None;
            let cancelled = || {
                cancel.load(Ordering::SeqCst)
                    || core.shutdown_started.load(Ordering::SeqCst)
                    || !core.admitting.load(Ordering::SeqCst)
                    || core.generation.load(Ordering::SeqCst) != generation
                    || core.unload_epoch.load(Ordering::SeqCst) != unload_epoch
            };
            let mut model = (core.factory)(&directory, &cancelled).map_err(EngineError::Load)?;
            if cancelled() {
                return Err(EngineError::Cancelled);
            }
            model.warm(&cancelled).map_err(EngineError::Load)?;
            if cancelled() {
                return Err(EngineError::Cancelled);
            }
            *core
                .current_directory
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = Some(directory.clone());
            state.directory = Some(directory);
            state.model = Some(model);
            Ok(())
        })
        .await
        .map_err(|_| EngineError::WorkerStopped)
        .and_then(|result| result);
        if result.is_err() {
            // Still under the lifecycle gate, so no newer load is affected.
            self.core.admitting.store(false, Ordering::SeqCst);
            self.core.cancel_worker.store(true, Ordering::SeqCst);
            self.ensure_not_shutdown()?;
        }
        result
    }

    /// Permanently close admission before draining native ownership.
    /// Unlike model-switch unload, no later load may reopen this slot.
    pub async fn shutdown(&self) {
        self.core.shutdown_started.store(true, Ordering::SeqCst);
        self.unload().await;
    }

    /// Unloads only the model from this directory, so replacing or removing one
    /// model never cancels a take running on another, and lets the takes
    /// admitted on this one finish before it closes admission. Call with the
    /// load gate held, so no load or admission can start meanwhile. Gives up
    /// without unloading if `cancel` is set while it waits.
    pub async fn unload_if_holding(&self, directory: &Path, cancel: &AtomicBool) {
        let holding = self
            .core
            .current_directory
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_deref()
            == Some(directory);
        if !holding {
            return;
        }
        loop {
            {
                let takes = self
                    .core
                    .takes
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                if *takes == 0 {
                    self.begin_unload();
                    break;
                }
            }
            if cancel.load(Ordering::SeqCst) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        self.finish_unload().await;
    }

    pub async fn unload(&self) {
        self.begin_unload();
        self.finish_unload().await;
    }

    async fn finish_unload(&self) {
        let _lifecycle = self.core.lifecycle.lock().await;
        let core = Arc::clone(&self.core);
        let _ = tokio::task::spawn_blocking(move || Self::clear_state(&core)).await;
    }

    /// Call only from a blocking thread, never from an async task.
    pub fn unload_blocking(&self) {
        self.begin_unload();
        let _lifecycle = self.core.lifecycle.blocking_lock();
        Self::clear_state(&self.core);
    }

    fn begin_unload(&self) {
        // Signal before waiting for the lifecycle gate or model mutex: a worker
        // already in ORT observes cancellation at its next chunk boundary.
        self.core.admitting.store(false, Ordering::SeqCst);
        self.core.cancel_worker.store(true, Ordering::SeqCst);
        self.core.generation.fetch_add(1, Ordering::SeqCst);
        self.core.unload_epoch.fetch_add(1, Ordering::SeqCst);
    }

    fn clear_state(core: &Core<M>) {
        // A loader may have crossed its initial epoch check just before unload
        // closed admission. Reassert closure after owning the lifecycle gate.
        core.admitting.store(false, Ordering::SeqCst);
        core.cancel_worker.store(true, Ordering::SeqCst);
        let mut state = core.state.lock().unwrap_or_else(|error| error.into_inner());
        state.model = None;
        state.directory = None;
        *core
            .current_directory
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = None;
    }

    /// Admits on whatever is current, without naming a model.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn admit_current(&self, cancel: &AtomicBool) -> Result<Admitted<M>, EngineError> {
        self.admit_loaded(None, cancel)
    }

    /// Internals for tests that stage an exact load/unload interleaving.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn test_hooks(&self) -> TestHooks<'_> {
        TestHooks {
            lifecycle: &self.core.lifecycle,
            unload_epoch: &self.core.unload_epoch,
            admitting: &self.core.admitting,
            cancel_worker: &self.core.cancel_worker,
        }
    }
}

impl<M: LocalEngineModel> LocalEngine for EngineSlot<M> {
    type Model = M;

    fn state(&self) -> EngineState {
        EngineSlot::state(self)
    }

    async fn load(&self, directory: PathBuf, cancel: Arc<AtomicBool>) -> Result<(), EngineError> {
        EngineSlot::load(self, directory, cancel).await
    }

    fn admit(&self, directory: &Path, cancel: &AtomicBool) -> Result<Admitted<M>, EngineError> {
        EngineSlot::admit(self, directory, cancel)
    }

    async fn unload(&self) {
        EngineSlot::unload(self).await;
    }

    async fn terminal_shutdown(&self) {
        self.shutdown().await;
    }
}
