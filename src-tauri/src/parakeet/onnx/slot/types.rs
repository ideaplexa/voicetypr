use voicetypr_speech::engine::{EngineSlot, LocalEngineModel};

use super::super::own_v3::BiasList;

#[derive(Debug, Clone, PartialEq)]
pub struct Word {
    pub text: String,
    pub start: f32,
    pub end: f32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Output {
    pub text: String,
    pub words: Vec<Word>,
}

pub trait Model: Send + 'static {
    fn transcribe_chunk(&mut self, samples: &[f32]) -> Result<Output, String>;

    /// The vocabulary for every chunk of the next take; `None` decodes plain.
    /// Runtimes that cannot bias ignore it.
    fn use_vocabulary(&mut self, _list: Option<&BiasList>) {}

    fn transcribe_chunk_with_cancel(
        &mut self,
        samples: &[f32],
        _cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<Output, String> {
        self.transcribe_chunk(samples)
    }
}

/// A [`Model`] as the portable engine slot holds it.
pub struct Hosted<M>(pub(super) M);

impl<M: Model> LocalEngineModel for Hosted<M> {
    type Output = Output;

    fn decode(
        &mut self,
        samples: &[f32],
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<Output, String> {
        self.0.transcribe_chunk_with_cancel(samples, cancelled)
    }
}

/// Admission for one transcription on the loaded model. A publish of that
/// model waits until every admitted take has finished.
pub type Admitted<M> = voicetypr_speech::engine::Admitted<Hosted<M>>;

pub struct Slot<M> {
    pub(super) engine: EngineSlot<Hosted<M>>,
}
