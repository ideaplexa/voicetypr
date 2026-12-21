//! Closed payload schemas and bounded, content-free dictation correlation.
mod completion;
mod emit;
mod peeks;
mod schema;
mod startup;
mod trace;
mod version;
mod vocabulary;

pub use completion::{
    completion_properties, COMPLETION_SCHEMA, COMPLETION_STAGES, PARAKEET_COLD_LOAD_MAX_MS,
    STAGE_MAX_MS,
};
pub use emit::{action, emit, emit_with_trace, quick};
pub use peeks::{clear_peeks, flush_peeks, peek};
pub use schema::{schema, validated};
pub use startup::{startup, startup_properties};
pub use trace::{
    begin, inherit, last_ids, pin, properties, snapshot, trace_id, update, Trace, TraceLease,
};
pub(crate) use trace::{claim_completion, take_epoch};
pub use vocabulary::{
    ACTIONS, BLOCKED, ENGINE, FAILURE_REASONS, FREE_DISK, NATIVE_CODES, RECOVERY, SETTINGS, SOURCE,
};
