use std::sync::{LazyLock, Mutex, MutexGuard};

use tauri::{AppHandle, Manager};
use tokio::sync::watch;

use crate::commands::recording_runtime::RecordingRuntime;
use crate::transcription::request::CancellationToken;
use crate::AppState;

use super::core::{Phase, Queue, Record};
use super::operations::publish;

pub(super) struct Takes {
    pub(super) queue: Mutex<Queue>,
    pub(super) changed: watch::Sender<u64>,
}

pub(super) static TAKES: LazyLock<Takes> = LazyLock::new(|| Takes {
    queue: Mutex::new(Queue::default()),
    changed: watch::channel(0).0,
});

pub(super) fn queue() -> MutexGuard<'static, Queue> {
    TAKES.queue.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn changed() {
    TAKES
        .changed
        .send_modify(|version| *version = version.wrapping_add(1));
}

pub(crate) fn newest(generation: u64) -> bool {
    !crate::commands::audio::recording_generation_is_stale(generation)
}

/// Opens the record of a take that is beginning. Records of takes that never
/// stopped, or settled, are dropped here (outside the queue lock).
pub(crate) fn begin(generation: u64) {
    let dropped = queue().begin(generation);
    drop(dropped);
}

/// The start that published this take owns it and its cancellation.
pub(crate) fn claim(
    state: &AppState,
    generation: u64,
    cancellation: CancellationToken,
    source: super::start_source::StartSource,
) {
    queue().claim(generation, state.take_owner, cancellation, source);
}

pub(crate) fn claim_retry(
    state: &AppState,
    generation: u64,
    receipt: crate::commands::text::RetryPaste,
) {
    let token = state.cancellation_for(generation);
    with_record(generation, |record| {
        record.owner = state.take_owner;
        record.cancellation = Some(token);
        record.retry_receipt = Some(receipt);
    });
}

pub(crate) fn cancel_retry_dispatch(generation: u64) {
    with_record(generation, |record| {
        if let Some(receipt) = &record.retry_receipt {
            receipt.cancel_before_dispatch();
        }
    });
}

pub(crate) fn hybrid_id(generation: u64) -> Option<u64> {
    match with_record(generation, |r| r.start_source).flatten()? {
        super::start_source::StartSource::HybridHotkey(id) => Some(id),
        _ => None,
    }
}

pub(crate) fn is_command(generation: u64) -> bool {
    with_record(generation, |r| {
        r.start_source == Some(super::start_source::StartSource::CommandHotkey)
    })
    .unwrap_or(false)
}
pub(crate) fn command_busy(state: &AppState) -> bool {
    queue().takes.values().any(|r| {
        r.owner == state.take_owner
            && r.alive()
            && r.start_source == Some(super::start_source::StartSource::CommandHotkey)
    })
}
pub(crate) fn set_audio_plan(
    generation: u64,
    plan: crate::recognition::audio_routing::AudioRoutingPlan,
) {
    with_record(generation, |record| record.audio_plan = Some(plan));
}

pub(crate) fn audio_plan(
    generation: u64,
) -> Option<crate::recognition::audio_routing::AudioRoutingPlan> {
    with_record(generation, |record| record.audio_plan.clone()).flatten()
}

pub(crate) fn desktop_dictation(generation: u64) -> bool {
    with_record(generation, |record| record.start_source)
        .flatten()
        .is_some_and(|source| source != super::start_source::StartSource::Cli)
}

/// Work on a take's own record, never under another lock of this module.
pub(crate) fn with_record<T>(generation: u64, work: impl FnOnce(&mut Record) -> T) -> Option<T> {
    queue().takes.get_mut(&generation).map(work)
}

/// Takes this app state still owns that have not settled.
pub(crate) fn unfinished_takes(state: &AppState) -> usize {
    queue().unfinished(state.take_owner)
}

/// The take is in the order: stopped, not cancelled and not settled.
pub(crate) fn is_alive(generation: u64) -> bool {
    queue().alive(generation)
}

/// An older take's own events still belong on the pill: it is in the order,
/// or it left it by landing rather than by a cancel.
pub(crate) fn speaks_for(generation: u64) -> bool {
    let queue = queue();
    queue.alive(generation) || queue.landed.contains(&generation)
}

/// This app state's token for a take it owns, if the take has a record.
pub(crate) fn cancellation(state: &AppState, generation: u64) -> Option<CancellationToken> {
    queue()
        .takes
        .get(&generation)
        .filter(|r| r.owner == state.take_owner)
        .and_then(|r| r.cancellation.clone())
}

pub(crate) fn latch_cancel(state: &AppState, generation: u64) -> bool {
    let queue = queue();
    let Some(record) = queue
        .takes
        .get(&generation)
        .filter(|r| r.owner == state.take_owner)
    else {
        return true;
    };
    if let Some(receipt) = &record.retry_receipt {
        if !receipt.cancel_before_dispatch() {
            return false;
        }
    } else if record.committed {
        return false;
    }
    if let Some(token) = &record.cancellation {
        token.cancel();
    }
    drop(queue);
    crate::tinyasr::live::FINALS.discard(generation);
    true
}

/// A take in the order that this app state owns.
pub(crate) fn owns_alive(state: &AppState, generation: u64) -> bool {
    queue().owns_alive(state.take_owner, generation)
}

/// Held by a stopped take's stop and then its transcription task. Dropping it,
/// on any path, takes the take out of the order.
#[must_use = "a take settles when its ticket drops"]
pub(crate) struct Ticket {
    pub(super) generation: u64,
    pub(super) notify: Box<dyn Fn() + Send + Sync>,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        crate::tinyasr::live::FINALS.discard(self.generation);
        let dropped = queue().settle(self.generation, newest(self.generation));
        drop(dropped);
        changed();
        crate::runtime_pressure::activity_changed();
        log::debug!("take {} settled", self.generation);
        (self.notify)();
        crate::recording::headless::settled(self.generation);
    }
}

/// The take left the mic. Its record joins the order as Waiting, holding the
/// token that only cancels this take.
pub(crate) fn stopped<R: RecordingRuntime>(app: &AppHandle<R>, generation: u64) -> Option<Ticket> {
    let state = app.state::<AppState>();
    if !queue().stop(generation, state.take_owner) {
        return None;
    }
    changed();
    log::debug!("take {generation} waiting");
    let notify_app = app.clone();
    publish(app);
    Some(Ticket {
        generation,
        notify: Box::new(move || {
            publish(&notify_app);
            crate::trigger::engine_host::rebuild_engine_bindings(&notify_app);
            // An older take that outlived a cancelled newest one: nothing else hides the pill.
            if !newest(generation) {
                crate::commands::audio::start_pill::hide_unneeded_early_pill(&notify_app);
            }
        }),
    })
}

pub(crate) fn set_phase<R: RecordingRuntime>(app: &AppHandle<R>, generation: u64, phase: Phase) {
    if queue().set_phase(generation, phase) {
        changed();
        log::debug!("take {generation} {phase:?}");
        publish(app);
    }
}
