#[cfg(feature = "affine-bench")]
mod affine_bench;
#[cfg(feature = "affine-bench")]
pub use affine_bench::TABLE_SHA256 as AFFINE_FIXTURE_SHA256;
#[cfg(feature = "affine-bench")]
pub use weights::{compact::COMPACT_W7_TABLE_SHA, COMPACT_W7_SHA};
mod api;
#[cfg(feature = "host")]
mod executor;
#[allow(dead_code)]
mod frontend;
mod math;
#[allow(dead_code)]
mod kernels {
    pub mod matmul;
    pub mod ops;
}
#[allow(dead_code)]
mod parakeet;
mod text;
#[allow(dead_code)]
mod weights;

pub use api::{Backend, Error, Frontend, LoadOptions, Model, Output, Precision, Session, Step};
#[cfg(feature = "affine-bench")]
pub use parakeet::MathMode;
#[cfg(feature = "host")]
pub use weights::{digest, SEMANTICS};
