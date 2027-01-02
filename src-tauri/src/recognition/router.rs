//! Router v1: picks the engine and model for a dictation language from the
//! machine, what is downloaded and the cloud keys. Pure: no I/O, no AppHandle.
//!
//! Every row and its evidence is in the router v1 design note (MOI-1278).
//! A language with a real-speech measurement on that machine class gets the
//! measured choice; every other case keeps the order today's auto-select uses,
//! marked `Unproven`, so no default changes without a measurement.
//!
//! Callers: auto-select when nothing is selected, and the engine switch when the
//! user picks a dictation language the selected model can't do.

mod catalog;
#[cfg(test)]
mod lifecycle_tests;
mod measurements;
mod routing;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
mod types;
#[cfg(test)]
mod windows_tests;

pub use routing::route;
pub(crate) use routing::{language_download_choice, recommendation, LanguageDownload};
pub use types::{Choice, Evidence, Facts, Gpu, Machine, Reason, Recommendation, Route};

pub(super) use catalog::retain_whisper_candidates;
