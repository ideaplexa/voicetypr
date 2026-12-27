use std::ops::{Deref, DerefMut};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, MutexGuard, TryLockError};

use super::slot::{Core, State};
use super::EngineError;

/// One admitted take, counted until it is dropped. A publish of the model it
/// was admitted on waits for every admitted take.
pub struct Admitted<M> {
    pub(super) core: Arc<Core<M>>,
    pub(super) generation: u64,
    /// The model this take named; `None` only for `admit_current`.
    pub(super) directory: Option<PathBuf>,
}

impl<M> Admitted<M> {
    /// Whether this take must stop: its request was cancelled, or the slot was
    /// unloaded, shut down or moved to another model since admission.
    pub fn is_cancelled(&self, cancel: &AtomicBool) -> bool {
        cancel.load(Ordering::SeqCst)
            || self.core.shutdown_started.load(Ordering::SeqCst)
            || self.core.cancel_worker.load(Ordering::SeqCst)
            || !self.core.admitting.load(Ordering::SeqCst)
            || self.core.generation.load(Ordering::SeqCst) != self.generation
    }

    /// Like [`Self::lock`], but never waits: `None` while another take, a load
    /// or an unload holds the model. For best-effort work such as a preview.
    pub fn try_lock(&self, cancel: &AtomicBool) -> Option<ModelLease<'_, M>> {
        let state = match self.core.state.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(error)) => error.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
        self.lease(state, cancel).ok()
    }

    /// Takes the model for this take, waiting while another take holds it and
    /// giving up on cancel. Blocks: call only from a blocking thread.
    pub fn lock(&self, cancel: &AtomicBool) -> Result<ModelLease<'_, M>, EngineError> {
        let state = loop {
            match self.core.state.try_lock() {
                Ok(guard) => break guard,
                Err(TryLockError::Poisoned(error)) => break error.into_inner(),
                Err(TryLockError::WouldBlock) => {
                    if self.is_cancelled(cancel) {
                        return Err(EngineError::Cancelled);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            }
        };
        self.lease(state, cancel)
    }

    fn lease<'a>(
        &self,
        state: MutexGuard<'a, State<M>>,
        cancel: &AtomicBool,
    ) -> Result<ModelLease<'a, M>, EngineError> {
        if self.is_cancelled(cancel) {
            return Err(EngineError::Cancelled);
        }
        let other_model = self
            .directory
            .as_ref()
            .is_some_and(|directory| state.directory.as_ref() != Some(directory));
        if other_model || state.model.is_none() {
            return Err(EngineError::NotLoaded);
        }
        Ok(ModelLease { state })
    }
}

impl<M> Drop for Admitted<M> {
    fn drop(&mut self) {
        *self
            .core
            .takes
            .lock()
            .unwrap_or_else(|error| error.into_inner()) -= 1;
    }
}

/// Exclusive use of the loaded model.
pub struct ModelLease<'a, M> {
    state: MutexGuard<'a, State<M>>,
}

impl<M> Deref for ModelLease<'_, M> {
    type Target = M;

    fn deref(&self) -> &M {
        self.state.model.as_ref().expect("leased model is loaded")
    }
}

impl<M> DerefMut for ModelLease<'_, M> {
    fn deref_mut(&mut self) -> &mut M {
        self.state.model.as_mut().expect("leased model is loaded")
    }
}
