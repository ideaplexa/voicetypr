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

#[cfg(feature = "arm-bench")]
pub use api::{parakeet_features, Math, RowQ8Options};
pub use api::{
    Backend, CompactOutput, CompactW7Options, Error, Model, Step, ENCODER_FRAME_SECONDS,
};
pub use parakeet::WorkerPoolInfo;
pub use text::WordSpan;
pub use weights::compact::{COMPACT_W7_BYTES, COMPACT_W7_SHA};
#[cfg(feature = "arm-bench")]
pub use weights::compact::{ROWQ8_BYTES, ROWQ8_SHA256};

#[cfg(feature = "test-fixtures")]
#[doc(hidden)]
pub mod test_fixtures {
    pub use crate::api::decode_step_logits;
}
