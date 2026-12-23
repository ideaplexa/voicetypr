//! Parakeet's face of the portable engine lifecycle: same calls, its messages.
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use voicetypr_speech::engine::{EngineError, EngineSlot};

use super::types::Hosted;
use super::{Admitted, Model, Slot};

pub(super) fn message(error: EngineError) -> String {
    match error {
        EngineError::ShuttingDown => "Parakeet is shutting down".into(),
        EngineError::Cancelled => "Transcription cancelled".into(),
        EngineError::NotLoaded => "Parakeet model is not loaded".into(),
        EngineError::WorkerStopped => "Parakeet worker stopped unexpectedly".into(),
        EngineError::Load(message) => message,
    }
}

impl<M: Model> Slot<M> {
    #[cfg(test)]
    pub fn new(factory: impl Fn(&Path) -> Result<M, String> + Send + Sync + 'static) -> Self {
        Self::with_cancellable_factory(move |directory, _| factory(directory))
    }

    pub fn with_cancellable_factory(
        factory: impl Fn(&Path, &dyn Fn() -> bool) -> Result<M, String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            engine: EngineSlot::new(move |directory, cancelled| {
                factory(directory, cancelled).map(Hosted)
            }),
        }
    }

    pub fn ensure_not_shutdown(&self) -> Result<(), String> {
        self.engine.ensure_not_shutdown().map_err(message)
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    pub fn is_loaded(&self, directory: &Path) -> bool {
        self.engine.is_loaded(directory)
    }

    /// Where the model that admits takes was loaded from; `None` when empty.
    pub fn loaded_directory(&self) -> Option<PathBuf> {
        self.engine.loaded_directory()
    }

    /// Admits one transcription on the model loaded from `directory`. Call
    /// with the load gate held, right after loading, so a publish of the model
    /// cannot slip in between and the take is counted before the gate is free.
    pub fn admit(&self, directory: &Path, cancel: &AtomicBool) -> Result<Admitted<M>, String> {
        self.engine.admit(directory, cancel).map_err(message)
    }

    pub async fn load(&self, directory: PathBuf, cancel: Arc<AtomicBool>) -> Result<(), String> {
        self.engine.load(directory, cancel).await.map_err(message)
    }

    /// Permanently close admission before draining native ownership.
    /// Unlike model-switch unload, no later load may reopen this slot.
    pub async fn shutdown(&self) {
        self.engine.shutdown().await;
    }

    /// Unloads only the model from this directory, after its admitted takes
    /// finish; see `EngineSlot::unload_if_holding`. Call with the load gate held.
    pub async fn unload_if_holding(&self, directory: &Path, cancel: &AtomicBool) {
        self.engine.unload_if_holding(directory, cancel).await;
    }

    pub async fn unload(&self) {
        self.engine.unload().await;
    }

    /// Call only from a blocking thread, never from an async task.
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    pub fn unload_blocking(&self) {
        self.engine.unload_blocking();
    }

    #[cfg(test)]
    pub(super) fn hooks(&self) -> voicetypr_speech::engine::TestHooks<'_> {
        self.engine.test_hooks()
    }
}
