//! Router v2 multilingual coverage planning.
//!
//! Pure: no I/O, no AppHandle, no transcription text in any returned reason.
//! The planner stays deliberately narrow: it reasons only over the languages
//! the user explicitly declared, and planned candidates must already be ready.
//! Phase 2's front-door audio routing reuses this coverage planning; the old
//! post-hoc text-mismatch reroute path has been retired.

mod plan;
#[cfg(test)]
mod tests;
mod types;

pub use plan::plan_multilingual;
pub(crate) use plan::{covers_planned, plan_multilingual_for_primary};
pub(crate) use types::compute_target;
pub use types::{automatic_target_allowed, ComputeTarget, MultiLanguagePlan, PlannedEngine};

#[cfg(test)]
use super::router::Facts;
#[cfg(test)]
use plan::same_engine;
