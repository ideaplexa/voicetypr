mod api;
mod bias;
mod frontend;
mod handoff_trace;
mod kernels {
    pub mod matmul;
    pub mod ops;
}
mod math;
mod parakeet;
mod text;
mod weights;

pub use api::{
    Backend, CompactOutput, CompactW7Options, Error, Model, Step, ENCODER_FRAME_SECONDS,
};
#[cfg(feature = "arm-bench")]
pub use api::{F32Tier, Int8Tier, Math, RowQ8Options};
pub use bias::{BiasOptions, BiasStats, Vocabulary, MAX_VOCABULARY_WORDS};
pub use parakeet::WorkerPoolInfo;
pub use text::WordSpan;
#[cfg(feature = "arm-bench")]
pub use weights::compact::{RowQ8Model, RowQ8Pack, ROWQ8_PACKS};
pub use weights::compact::{COMPACT_W7_BYTES, COMPACT_W7_SHA};
pub use weights::models::{Artifact, ModelPins, MODELS, PARAKEET_ULTRA, PARAKEET_V3};

#[cfg(feature = "test-fixtures")]
#[doc(hidden)]
pub mod test_fixtures {
    pub use crate::api::{decode_step_logits, force_backend, EncodedFixture};
    pub use crate::weights::digest;
}

#[cfg(feature = "handoff-trace")]
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct HandoffSite {
    pub site: &'static str,
    pub regions: u64,
    pub tasks: u64,
    pub wall_ns: u64,
    pub gap_ns: u64,
    pub imbalance_ns: u64,
    pub busy_ns: u64,
}

#[cfg(feature = "handoff-trace")]
#[doc(hidden)]
pub fn take_handoff_trace() -> Vec<HandoffSite> {
    handoff_trace::take()
}
