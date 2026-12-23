//! Portable lifecycle of one local engine:
//! `load → warm → admit → decode → cancel → unload → terminal shutdown`.
//!
//! [`EngineSlot`] owns at most one model. Every load and unload advances a
//! generation, and a take admitted on an older generation is cancelled, so its
//! result can never be taken for the newer model's.

mod admission;
mod slot;
#[cfg(test)]
mod tests;

pub use admission::{Admitted, ModelLease};
pub use slot::EngineSlot;
#[cfg(any(test, feature = "test-hooks"))]
pub use slot::TestHooks;

use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

/// A loaded model, owned by one slot and used by one take at a time.
pub trait LocalEngineModel: Send + 'static {
    type Output;

    /// Runs once after construction and before the model is published, so no
    /// take naming it can be admitted until it returns.
    fn warm(&mut self, _cancelled: &(dyn Fn() -> bool + Sync)) -> Result<(), String> {
        Ok(())
    }

    /// Decodes one chunk of 16 kHz mono PCM. Long decodes poll `cancelled`.
    fn decode(
        &mut self,
        samples: &[f32],
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<Self::Output, String>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineError {
    /// Terminal: the slot never loads or admits again.
    ShuttingDown,
    /// The request was cancelled, or a newer load or unload superseded it.
    Cancelled,
    NotLoaded,
    WorkerStopped,
    /// The model could not be constructed or warmed. Carries the adapter's
    /// own message.
    Load(String),
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ShuttingDown => "Engine is shutting down",
            Self::Cancelled => "Transcription cancelled",
            Self::NotLoaded => "Model is not loaded",
            Self::WorkerStopped => "Engine worker stopped unexpectedly",
            Self::Load(message) => message,
        })
    }
}

impl std::error::Error for EngineError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineState {
    /// No model admits takes; a load may still be in progress.
    Unloaded,
    Ready,
    /// Terminal shutdown has started.
    Shutdown,
}

/// What a host needs from a local engine. Decoding and cancellation happen
/// through the [`Admitted`] take and the request's cancel token.
pub trait LocalEngine {
    type Model: LocalEngineModel;

    fn state(&self) -> EngineState;

    fn load(
        &self,
        directory: PathBuf,
        cancel: Arc<AtomicBool>,
    ) -> impl Future<Output = Result<(), EngineError>> + Send;

    fn admit(
        &self,
        directory: &Path,
        cancel: &AtomicBool,
    ) -> Result<Admitted<Self::Model>, EngineError>;

    /// Cancels every take and drops the model. A later load reopens the engine.
    fn unload(&self) -> impl Future<Output = ()> + Send;

    /// Like `unload`, but no later load reopens the engine.
    fn terminal_shutdown(&self) -> impl Future<Output = ()> + Send;
}
