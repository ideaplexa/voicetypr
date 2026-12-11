mod api;
mod frontend;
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
pub use parakeet::WorkerPoolInfo;
pub use text::WordSpan;
#[cfg(feature = "arm-bench")]
pub use weights::compact::{RowQ8Model, RowQ8Pack, ROWQ8_PACKS};
pub use weights::compact::{COMPACT_W7_BYTES, COMPACT_W7_SHA};

#[cfg(feature = "test-fixtures")]
#[doc(hidden)]
pub mod test_fixtures {
    pub use crate::api::decode_step_logits;
}
