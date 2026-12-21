//! Engine lifecycle + binding application for the host app.

mod bindings;
mod lifecycle;
mod planning;

#[cfg(target_os = "macos")]
use super::secure_input;
use super::{dispatch, health};

#[cfg(test)]
use super::mapping;
#[cfg(test)]
use super::mapping::{installed_trigger, island_escape_trigger};
#[cfg(test)]
use bindings::{bindings_needing_release, engine_id, escape_cancel_eligible};
#[cfg(test)]
use planning::{plan_engine_bindings, stale_primary_candidate};

#[allow(unused_imports)]
pub use bindings::apply_engine_bindings;
pub use bindings::rebuild_engine_bindings;
pub(crate) use bindings::rebuild_engine_bindings_for_generation;
pub(crate) use lifecycle::restart_engine;
pub use lifecycle::start_engine;

#[cfg(test)]
mod primary_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod upgrade_tests;
