//! The dictation queue (MOI-1284): every unfinished take in start order, and
//! each take's own record.
//!
//! One take records at a time. A stopped take waits here, is transcribed only
//! when every older take has finished transcribing, and lands only when every
//! older take has settled (delivered, held, kept or cancelled). Order is the
//! take's generation, never lock fairness. A record is created when its take
//! begins and dropped when the take settles, through the [`Ticket`] its stop
//! and transcription task hold, so every exit path settles it.
//!
//! Only take ids, phases and counts are ever logged; the destination snapshot
//! and held text stay in memory.

mod admission;
mod core;
mod delivery;
mod held_store;
mod lifecycle;
mod operations;
mod state;

use crate::recording::{origin, start_source};

pub(crate) use admission::{
    admission, admits_publication, press_while_finishing, refusal, Admission, Press,
};
pub use core::HeldReason;
pub(crate) use core::{configured_limit, next_owner, Commit, Phase, Record, Row, Verdict};
#[allow(unused_imports)]
pub(crate) use core::{Destination, RowApp, WAITING_AUDIO_CAP_MS};
#[cfg(test)]
pub(crate) use delivery::set_site_category;
#[allow(unused_imports)]
pub(crate) use delivery::HintSettler;
pub(crate) use delivery::{
    begin_hint_lookup, begin_project_lookup, browser_destination_state, capture_destination,
    captured_window, commit_delivery, commit_written, destination_verdict, field,
    finish_site_capture, hint, language, set_browser_destination, set_browser_site, set_hint,
    set_hint_capture_pending, set_icon, set_language, set_matched_projects, site_capture_notifier,
    take_hint, uncommit_written, verdict, wait_for_hint, wait_for_projects,
};
use held_store::{held, restore_held, take_held_entry};
pub(crate) use held_store::{held_app, held_reason, hold, hold_at_paste, take_held};
pub(crate) use lifecycle::{
    keep_in_order, keep_silent_in_order, refuse_missing_engine, settle_in_order, wait_to_land,
    wait_to_transcribe, wait_until_mic_free, waits_for_older, Landing,
};
#[allow(unused_imports)]
pub(crate) use operations::publish;
pub(crate) use operations::{
    abort_task, cancel, escape_target, has_unfinished, idle_for_update, older_unfinished,
    owns_pill, set_audio, task_in_flight, track_task, EscapeTarget,
};
pub(crate) use state::{
    audio_plan, begin, cancel_retry_dispatch, cancellation, claim, claim_retry, command_busy,
    desktop_dictation, hybrid_id, is_alive, is_command, latch_cancel, newest, owns_alive,
    set_audio_plan, set_phase, speaks_for, stopped, unfinished_takes, with_record, Ticket,
};

#[cfg(test)]
use crate::transcription::request::CancellationToken;
#[cfg(test)]
use crate::{AppState, RecordingState};
#[cfg(test)]
use admission::{admission_at, press_at};
#[cfg(test)]
use core::{parse_limit, Turn};
#[cfg(test)]
pub(crate) use core::{Queue, MAX_LIMIT, SHIPPED_LIMIT};
#[cfg(test)]
pub(crate) use held_store::{test_hold, HeldText};
#[cfg(test)]
pub(crate) use lifecycle::report_in_order;
#[cfg(test)]
use operations::escape_target_at;
#[cfg(test)]
pub(crate) use operations::{detached_test_take, test_take};
#[cfg(test)]
use state::queue;
#[cfg(test)]
use tauri::Manager;

pub(crate) mod commands;
pub(crate) mod recovery;

#[cfg(test)]
mod tests;
