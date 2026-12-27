use std::path::Path;
use std::sync::atomic::AtomicBool;

use voicetypr_speech::engine::LocalEngineModel;

use super::super::unknown_token;
use super::{Model, Output, Slot};

impl<M: Model> Slot<M> {
    /// The loaded model's folder and one take on it, only if a model is loaded
    /// from a folder `serves` accepts. Never loads or waits. Call with the load
    /// gate held, and release it before decoding.
    pub(crate) fn admit_preview(
        &self,
        serves: impl Fn(&Path) -> bool,
    ) -> Option<super::Admitted<M>> {
        let directory = self.loaded_directory().filter(|path| serves(path))?;
        self.engine.admit(&directory, &AtomicBool::new(false)).ok()
    }
}

/// Decodes one preview window on an admitted take. `None` if the model is in
/// use, or the pass was stopped or superseded by an unload or shutdown.
pub(crate) fn decode_preview<M: Model>(
    admitted: &super::Admitted<M>,
    samples: &[f32],
    stopped: &(dyn Fn() -> bool + Sync),
) -> Option<Output> {
    let never = AtomicBool::new(false);
    let cancelled = || stopped() || admitted.is_cancelled(&never);
    if cancelled() {
        return None;
    }
    let mut model = admitted.try_lock(&never)?;
    model.0.use_vocabulary(None);
    let result = model.decode(samples, &cancelled).ok()?;
    (!cancelled()).then(|| unknown_token::without_unknown_tokens(result))
}
