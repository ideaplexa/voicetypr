//! Linear execution of a stopped take, preserving guard ownership, cancellation checks,
//! recognition, writing, delivery, and history order.

#[path = "audio_stop_exec/delivery.rs"]
mod delivery;
#[path = "audio_stop_exec/execution.rs"]
mod execution;
#[path = "audio_stop_exec/preparation.rs"]
mod preparation;
#[path = "audio_stop_exec/transcription_failure.rs"]
mod transcription_failure;
#[path = "audio_stop_exec/transcription_task.rs"]
mod transcription_task;

pub(super) use execution::stop_take_with_action;
