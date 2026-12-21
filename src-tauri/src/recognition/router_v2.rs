//! Router v2 multilingual planning and conservative mismatch detection.
//!
//! Pure: no I/O, no AppHandle, no transcription text in any returned reason.
//! The planner stays deliberately narrow: it reasons only over the languages
//! the user explicitly declared, and reroute candidates must already be ready.

mod mismatch;
mod plan;
#[cfg(test)]
mod tests;
mod types;

pub use mismatch::{automatic_target_allowed, evaluate_reroute};
pub use plan::plan_multilingual;
pub(crate) use plan::{engine_covers_all, plan_multilingual_for_primary};
pub(crate) use types::compute_target;
pub use types::{ComputeTarget, MultiLanguagePlan, PlannedEngine, RerouteReason};
#[cfg(test)]
pub use types::{RerouteDecision, REROUTE_MAX_AUDIO_MS};

#[cfg(test)]
use super::router::Facts;
#[cfg(test)]
use plan::same_engine;
