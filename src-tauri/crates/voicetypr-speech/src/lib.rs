//! Portable capture, final-selection and local engine lifecycle contracts.
#![forbid(unsafe_code)]

mod audio;
mod authority;
pub mod chunking;
pub mod engine;
mod error;
mod plan;

pub use audio::{AudioPayload, SampleCoverage, SealedCapture, MAX_PCM_SAMPLES};
pub use authority::{
    validate_candidate_final, AuthorityContext, AuthorityRejection, CandidateFinal,
};
pub use error::CaptureError;
pub use plan::{RecognitionPlan, SessionMetrics};
