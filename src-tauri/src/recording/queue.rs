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

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, LazyLock, Mutex, MutexGuard,
};
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Manager};
use tauri_plugin_store::StoreExt;

use crate::commands::dictation_telemetry::DictationCompletionGuard;
use crate::commands::recording_runtime::RecordingRuntime;
use tokio::sync::watch;

use crate::commands::ai_lifecycle::PolishLifecycle;
use crate::context_capture::Session;
use crate::insertion::return_to_field::Field;
use crate::insertion::voice_keys::Focus;
use crate::menu::languages::LanguageResolution;
use crate::recording::take::TakeId;
use crate::transcription::request::{CancelCause, CancellationToken};
use crate::writing::ContextHint;
use crate::{AppState, RecordingState};

/// Unfinished takes a shipped build admits: a start while this many are
/// still finishing is refused with `Ignored::QueueFull` (frame 12).
pub(crate) const SHIPPED_LIMIT: usize = 5;
/// The most unfinished takes the queue is built and tested for.
pub(crate) const MAX_LIMIT: usize = 5;
/// Undocumented, for hardware smoke only: read once at startup, clamped.
const LIMIT_VAR: &str = "VOICETYPR_TAKE_QUEUE_LIMIT";
/// How often a waiting take rechecks state the queue is not told about (the mic).
const RECHECK: Duration = Duration::from_millis(50);
/// A start pressed while the mic is stopping waits at most this long for it.
const MIC_FREE_DEADLINE: Duration = Duration::from_secs(12);
/// Audio still waiting to be transcribed, across every take: at this total a
/// new start is refused (design note (a)). A take on the mic is never cut.
pub(crate) const WAITING_AUDIO_CAP_MS: u64 = 10 * 60 * 1000;

pub(crate) fn configured_limit() -> usize {
    static LIMIT: LazyLock<usize> =
        LazyLock::new(|| parse_limit(std::env::var(LIMIT_VAR).ok().as_deref()));
    *LIMIT
}

fn parse_limit(value: Option<&str>) -> usize {
    value
        .and_then(|value| value.trim().parse::<usize>().ok())
        .map_or(SHIPPED_LIMIT, |limit| limit.clamp(1, MAX_LIMIT))
}

/// Identifies the app state a take belongs to (one per process; one per test).
pub(crate) fn next_owner() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    /// On the mic (or a start that never reached a stop).
    #[default]
    Recording,
    /// Stopped, not transcribed yet.
    Waiting,
    Transcribing,
    Polishing,
    /// Transcribed; waiting for older takes to settle or for the mic.
    Ready,
    Delivering,
    /// Out of the order. Only the newest take keeps a settled record.
    Settled,
}

impl Phase {
    fn in_order(self) -> bool {
        !matches!(self, Self::Recording | Self::Settled)
    }

    fn transcribed(self) -> bool {
        self >= Self::Ready
    }
}

/// Where a take was started: the front app, window and field, in memory only.
#[derive(Clone, Default)]
pub(crate) struct Destination {
    focus: Option<Focus>,
    field: Option<Arc<Field>>,
    app_name: Option<String>,
    process_path: Option<String>,
    icon_key: Option<String>,
    site_category: Option<crate::writing::AppCategory>,
    browser_destination: bool,
    site_capture_pending: bool,
    hint_capture_pending: bool,
}

/// One take's own state. Nothing here is shared with another take.
#[derive(Default)]
pub(crate) struct Record {
    // Record is memory-only and never serialized. Row is the explicit IPC projection.
    pub(crate) command: Option<Arc<crate::command_mode::Command>>,
    pub(crate) origin: super::origin::Origin,
    owner: u64,
    phase: Phase,
    cancelled: bool,
    cancellation: Option<CancellationToken>,
    start_source: Option<super::start_source::StartSource>,
    pub(crate) polish: Option<PolishLifecycle>,
    pub(crate) context: Option<Session>,
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub(crate) eager_final: Option<crate::whisper::eager_final::Take>,
    hint: Option<ContextHint>,
    hint_gate: Option<Arc<(Mutex<bool>, std::sync::Condvar)>>,
    language: Option<LanguageResolution>,
    destination: Destination,
    task: Option<tokio::task::JoinHandle<()>>,
    audio: Option<PathBuf>,
    /// How long the take's audio is, once it stopped.
    audio_ms: u64,
    /// Its audio in the kept index while it waits behind older takes.
    waiting: Option<crate::recording::kept::WaitingAudio>,
    /// Its paste passed the last check and is being posted: too late to cancel.
    committed: bool,
    retry_receipt: Option<crate::commands::text::RetryPaste>,
}

impl Record {
    pub(crate) fn set_polish_destination(
        &mut self,
        destination: crate::writing::PolishDestination,
    ) {
        if let Some(hint) = self.hint.as_mut() {
            hint.polish_destination = Some(destination);
        }
    }

    fn alive(&self) -> bool {
        self.phase.in_order() && !self.cancelled
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Turn {
    Go,
    Wait,
    Gone,
}

/// The order itself. Pure, so the rules are tested without an app.
#[derive(Default)]
pub(crate) struct Queue {
    takes: BTreeMap<u64, Record>,
    /// Older takes that settled without being cancelled: their last events
    /// (a paste, a note) still reach the pill after they leave the order.
    landed: std::collections::VecDeque<u64>,
}

impl Queue {
    /// A new take begins. Takes that never reached a stop, or already settled,
    /// leave with it; every take still in the order keeps its record.
    fn begin(&mut self, generation: u64) -> Vec<Record> {
        let retired: Vec<u64> = self
            .takes
            .iter()
            .filter(|(g, r)| **g != generation && !r.phase.in_order())
            .map(|(g, _)| *g)
            .collect();
        let dropped = retired
            .into_iter()
            .filter_map(|g| self.takes.remove(&g))
            .collect();
        self.takes.entry(generation).or_default();
        dropped
    }

    fn claim(
        &mut self,
        generation: u64,
        owner: u64,
        cancellation: CancellationToken,
        source: super::start_source::StartSource,
    ) {
        if let Some(record) = self.takes.get_mut(&generation) {
            record.owner = owner;
            record.cancellation = Some(cancellation);
            record.start_source = Some(source);
        }
    }

    fn stop(&mut self, generation: u64, owner: u64) -> bool {
        match self.takes.get_mut(&generation) {
            Some(record)
                if record.owner == owner
                    && record.phase == Phase::Recording
                    && record.retry_receipt.is_none()
                    && !record.cancelled =>
            {
                record.phase = Phase::Waiting;
                true
            }
            _ => false,
        }
    }

    fn set_phase(&mut self, generation: u64, phase: Phase) -> bool {
        match self.takes.get_mut(&generation) {
            Some(record) if record.alive() && phase.in_order() && record.phase != phase => {
                record.phase = phase;
                true
            }
            _ => false,
        }
    }

    /// The take left the order. The newest take keeps its record (its token
    /// and Polish lifecycle outlive delivery, as they always did).
    fn settle(&mut self, generation: u64, newest: bool) -> Option<Record> {
        if newest {
            let record = self.takes.get_mut(&generation)?;
            crate::command_mode::discard(record);
            record.phase = Phase::Settled;
            record.task = None;
            record.audio = None;
            record.destination.site_category = None;
            record.destination.site_capture_pending = false;
            record.destination.hint_capture_pending = false;
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            drop(record.eager_final.take());
            // Its kept-index entry goes now, dropped by the caller outside the lock.
            let waiting = record.waiting.take()?;
            return Some(Record {
                waiting: Some(waiting),
                ..Record::default()
            });
        }
        let record = self.takes.remove(&generation)?;
        if !record.cancelled {
            if self.landed.len() >= 2 * MAX_LIMIT {
                self.landed.pop_front();
            }
            self.landed.push_back(generation);
        }
        Some(record)
    }

    fn alive(&self, generation: u64) -> bool {
        self.takes.get(&generation).is_some_and(Record::alive)
    }

    fn owns_alive(&self, owner: u64, generation: u64) -> bool {
        self.takes
            .get(&generation)
            .is_some_and(|r| r.owner == owner && r.alive())
    }

    fn unfinished(&self, owner: u64) -> usize {
        self.takes
            .values()
            .filter(|r| r.owner == owner && r.alive())
            .count()
    }

    fn older_unfinished(&self, owner: u64, current: u64) -> bool {
        self.takes
            .range(..current)
            .any(|(_, r)| r.owner == owner && r.alive())
    }

    /// Audio of this owner's takes not transcribed yet, in milliseconds.
    fn waiting_audio_ms(&self, owner: u64) -> u64 {
        self.takes
            .values()
            .filter(|r| {
                r.owner == owner
                    && r.alive()
                    && matches!(r.phase, Phase::Waiting | Phase::Transcribing)
            })
            .map(|r| r.audio_ms)
            .sum()
    }

    fn older_alive(&self, owner: u64, generation: u64) -> impl Iterator<Item = &Record> {
        self.takes
            .range(..generation)
            .map(|(_, r)| r)
            .filter(move |r| r.owner == owner && r.alive())
    }

    /// A take transcribes once every older take has finished transcribing.
    fn transcribe_turn(&self, generation: u64) -> Turn {
        let Some(record) = self.takes.get(&generation).filter(|r| r.alive()) else {
            return Turn::Gone;
        };
        if self
            .older_alive(record.owner, generation)
            .any(|older| !older.phase.transcribed())
        {
            Turn::Wait
        } else {
            Turn::Go
        }
    }

    /// A take lands once every older take has settled.
    fn land_turn(&self, generation: u64) -> Turn {
        let Some(record) = self.takes.get(&generation).filter(|r| r.alive()) else {
            return Turn::Gone;
        };
        if self.older_alive(record.owner, generation).next().is_some() {
            Turn::Wait
        } else {
            Turn::Go
        }
    }

    /// The newest unfinished take: Esc's target once no take is on the mic.
    fn newest(&self, owner: u64) -> Option<u64> {
        self.takes
            .iter()
            .rev()
            .find(|(_, r)| r.owner == owner && r.alive())
            .map(|(g, _)| *g)
    }

    fn rows(&self, owner: u64) -> Vec<Row> {
        self.takes
            .iter()
            .filter(|(_, r)| r.owner == owner && r.alive())
            .map(|(g, r)| Row {
                generation: *g,
                phase: r.phase,
                app: RowApp {
                    name: r.destination.app_name.clone().unwrap_or_default(),
                    icon_key: r.destination.icon_key.clone(),
                },
            })
            .collect()
    }

    /// A take can be cancelled until its paste is committed, Delivering included:
    /// the × the user saw before the phase changed still works.
    fn cancel(&mut self, owner: u64, generation: u64) -> Option<Cancelled> {
        let record = self
            .takes
            .get_mut(&generation)
            .filter(|r| r.owner == owner && r.alive() && !r.committed)?;
        crate::command_mode::discard(record);
        record.cancelled = true;
        Some(Cancelled {
            token: record.cancellation.clone(),
            task: record.task.take(),
            audio: record.audio.take(),
            _waiting: record.waiting.take(),
        })
    }

    /// The paste boundary. `judged_newest` and `verdict` were read outside the
    /// lock; a take that began since then makes the take judge its window again.
    fn commit(
        &mut self,
        generation: u64,
        judged_newest: bool,
        verdict: Verdict,
        current: u64,
    ) -> Commit {
        let Some(record) = self.takes.get(&generation) else {
            return if generation == current {
                verdict.into()
            } else {
                Commit::Cancelled
            };
        };
        if record.cancelled
            || record
                .cancellation
                .as_ref()
                .and_then(CancellationToken::cause)
                == Some(CancelCause::UserDiscard)
        {
            return Commit::Cancelled;
        }
        // A newer take began, claimed or not, or its generation is already out.
        if judged_newest
            && (current != generation || self.takes.range(generation + 1..).next().is_some())
        {
            return Commit::Rejudge;
        }
        if verdict == Verdict::Paste {
            if let Some(record) = self.takes.get_mut(&generation) {
                record.committed = true;
            }
        }
        verdict.into()
    }
}

struct Cancelled {
    token: Option<CancellationToken>,
    task: Option<tokio::task::JoinHandle<()>>,
    audio: Option<PathBuf>,
    _waiting: Option<crate::recording::kept::WaitingAudio>,
}

/// What the paste boundary decided for a take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Commit {
    Paste,
    Hold(HeldReason),
    Cancelled,
    /// A newer take began after the take was judged the newest.
    Rejudge,
}

impl From<Verdict> for Commit {
    fn from(verdict: Verdict) -> Self {
        match verdict {
            Verdict::Paste => Self::Paste,
            Verdict::Hold(reason) => Self::Hold(reason),
        }
    }
}

/// One take as the pill's row shows it: id, phase and the app it started in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Row {
    generation: u64,
    phase: Phase,
    app: RowApp,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct RowApp {
    name: String,
    icon_key: Option<String>,
}

struct Takes {
    queue: Mutex<Queue>,
    changed: watch::Sender<u64>,
}

static TAKES: LazyLock<Takes> = LazyLock::new(|| Takes {
    queue: Mutex::new(Queue::default()),
    changed: watch::channel(0).0,
});

fn queue() -> MutexGuard<'static, Queue> {
    TAKES.queue.lock().unwrap_or_else(|e| e.into_inner())
}

fn changed() {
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
    generation: u64,
    notify: Box<dyn Fn() + Send + Sync>,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let dropped = queue().settle(self.generation, newest(self.generation));
        drop(dropped);
        changed();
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

/// What a refused start presents. At a limit of one it is exactly the
/// still-finishing press (#270); above it, the queue's own card.
pub(crate) fn refusal(limit: usize, unfinished: usize) -> crate::outcome::Ignored {
    if limit > 1 {
        crate::outcome::Ignored::QueueFull { unfinished }
    } else {
        crate::outcome::Ignored::StillFinishing
    }
}

/// Whether a start may begin now, with the count of takes still finishing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Admission {
    Open,
    Full(usize),
}

/// A start is admitted while fewer takes than the limit are still finishing.
pub(crate) fn admission(state: &AppState) -> Admission {
    admission_at(&queue(), state.take_owner, state.take_limit)
}

fn admission_at(queue: &Queue, owner: u64, limit: usize) -> Admission {
    let finishing = queue.unfinished(owner);
    if finishing < limit && queue.waiting_audio_ms(owner) < WAITING_AUDIO_CAP_MS {
        Admission::Open
    } else {
        Admission::Full(finishing)
    }
}

/// Whether publication may begin a take from this phase: a settled mic, or a
/// mic freed by a stopped take that is now in the queue, with room left.
pub(crate) fn admits_publication(state: &AppState) -> bool {
    let phase = state.get_current_state();
    let queue = queue();
    let current = crate::commands::audio::current_recording_generation();
    let from = match phase {
        RecordingState::Idle | RecordingState::Error => true,
        RecordingState::Transcribing => queue.owns_alive(state.take_owner, current),
        _ => false,
    };
    from && admission_at(&queue, state.take_owner, state.take_limit) == Admission::Open
}

/// What a start press does while the last take is stopping or transcribing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Press {
    /// The take is in the queue and there is room: start a new take now.
    Start,
    /// The mic is still stopping: start once its stream has dropped.
    StartWhenMicFree,
    /// The queue is at its limit.
    Full(usize),
    /// Finishing work the queue does not own (a kept retry): refused as before.
    StillFinishing,
}

pub(crate) fn press_while_finishing(state: &AppState) -> Press {
    let phase = state.get_current_state();
    let queue = queue();
    press_at(
        &queue,
        state.take_owner,
        state.take_limit,
        phase,
        crate::commands::audio::current_recording_generation(),
    )
}

fn press_at(queue: &Queue, owner: u64, limit: usize, phase: RecordingState, current: u64) -> Press {
    if !queue.owns_alive(owner, current) {
        return Press::StillFinishing;
    }
    match admission_at(queue, owner, limit) {
        Admission::Full(unfinished) => Press::Full(unfinished),
        Admission::Open if phase == RecordingState::Stopping => Press::StartWhenMicFree,
        Admission::Open => Press::Start,
    }
}

/// True while a take newer than this one is on the mic.
fn newer_on_mic(state: &AppState, generation: u64) -> bool {
    crate::commands::audio::current_recording_generation() > generation
        && matches!(
            state.get_current_state(),
            RecordingState::Starting | RecordingState::Recording | RecordingState::Stopping
        )
}

async fn wait_for(mut turn: impl FnMut() -> Turn) -> bool {
    let mut rx = TAKES.changed.subscribe();
    loop {
        match turn() {
            Turn::Go => return true,
            Turn::Gone => return false,
            Turn::Wait => {}
        }
        tokio::select! {
            _ = rx.changed() => {}
            _ = tokio::time::sleep(RECHECK) => {}
        }
    }
}

/// Waits for every older take to finish transcribing, then marks this take
/// Transcribing. False when the take was cancelled while it waited.
pub(crate) async fn wait_to_transcribe<R: RecordingRuntime>(
    app: &AppHandle<R>,
    generation: u64,
) -> bool {
    if !is_alive(generation) {
        return true; // A take outside the queue (no record) runs as it always did.
    }
    if queue().transcribe_turn(generation) == Turn::Wait {
        if let Some(audio) = with_record(generation, |r| r.audio.clone()).flatten() {
            index_audio(app, generation, audio, Phase::Waiting).await;
        }
    }
    let go = wait_for(|| queue().transcribe_turn(generation)).await;
    // Transcribing now (or cancelled): its audio leaves the kept index.
    let waiting = with_record(generation, |r| r.waiting.take()).flatten();
    drop(waiting);
    if go {
        set_phase(app, generation, Phase::Transcribing);
    }
    go
}

/// A take that has to wait puts its audio in the kept index, so a quit or a
/// crash leaves it recoverable (design note (a)). Only where failed recordings
/// may be kept on disk, as the kept card's own clips are. The entry is the
/// take's only while it still waits in \`phase\`.
async fn index_audio<R: RecordingRuntime>(
    app: &AppHandle<R>,
    generation: u64,
    audio: PathBuf,
    phase: Phase,
) {
    if is_command(generation) {
        return;
    }
    let on_disk = app.store("settings").ok().is_some_and(|store| {
        let setting =
            |key: &str, default: bool| store.get(key).and_then(|v| v.as_bool()).unwrap_or(default);
        setting("save_recordings", false) || setting("save_failed_recordings", true)
    });
    let Ok(data) = app.path().app_data_dir() else {
        return;
    };
    if !on_disk {
        return;
    }
    let indexed = tauri::async_runtime::spawn_blocking(move || {
        crate::recording::kept::WaitingAudio::index(
            &data,
            &audio,
            super::origin::Origin::for_take(generation),
        )
    })
    .await
    .ok()
    .flatten();
    let Some(indexed) = indexed else {
        return;
    };
    let mut slot = Some(indexed);
    with_record(generation, |r| {
        if r.alive() && r.phase == phase {
            r.waiting = slot.take();
        }
    });
    if slot.is_none() {
        log::debug!("take {generation} audio kept while it waits");
    }
    // Cancelled or moved on meanwhile: the entry goes again at once, outside the lock.
    drop(slot);
}

/// What a take is about to land.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Landing {
    /// Text or keys into an app: also waits until no newer take is on the mic.
    Text,
    /// Only a card or note about this take.
    Outcome,
}

/// Marks the take transcribed and waits for its turn to land: every older take
/// settled, and for text, no newer take on the mic. False when the take was
/// cancelled while it waited.
pub(crate) async fn wait_to_land<R: RecordingRuntime>(
    app: &AppHandle<R>,
    generation: u64,
    landing: Landing,
) -> bool {
    if !is_alive(generation) {
        return true;
    }
    set_phase(app, generation, Phase::Ready);
    let state = app.state::<AppState>();
    let go = wait_for(|| {
        let turn = queue().land_turn(generation);
        match turn {
            Turn::Go if landing == Landing::Text && newer_on_mic(&state, generation) => Turn::Wait,
            turn => turn,
        }
    })
    .await;
    if go {
        set_phase(app, generation, Phase::Delivering);
    }
    go
}

/// A start pressed while the mic is stopping waits here until the stream has
/// dropped and the stopped take has moved on. False if the mic stayed busy.
pub(crate) async fn wait_until_mic_free<R: RecordingRuntime>(app: &AppHandle<R>) -> bool {
    let state = app.state::<AppState>();
    tokio::time::timeout(
        MIC_FREE_DEADLINE,
        wait_for(|| {
            if state.get_current_state() == RecordingState::Stopping {
                Turn::Wait
            } else {
                Turn::Go
            }
        }),
    )
    .await
    .unwrap_or(false)
}

/// Remember the front app, window and field this take started in. Runs off
/// the start path, after any return to an older take's field has given focus
/// back; reads no title and no text.
pub(crate) fn capture_destination(generation: u64) {
    tauri::async_runtime::spawn_blocking(move || {
        let (field, focus) =
            crate::insertion::return_to_field::capture(crate::insertion::voice_keys::frontmost);
        with_record(generation, |record| {
            record.destination.focus = focus;
            record.destination.field = field.map(Arc::new);
        });
    });
}

/// The field an older take started in, if it was captured.
pub(crate) fn field(generation: u64) -> Option<Arc<Field>> {
    with_record(generation, |r| r.destination.field.clone()).flatten()
}

pub(crate) fn captured_window(generation: u64) -> Option<Focus> {
    with_record(generation, |r| r.destination.focus.clone()).flatten()
}

/// The last check before an older take's text is written straight into its
/// field: the same as a paste's, without the window check, since no focus moves.
pub(crate) fn commit_written(generation: u64) -> bool {
    let mut queue = queue();
    let current = crate::commands::audio::current_recording_generation();
    queue.commit(generation, false, Verdict::Paste, current) == Commit::Paste
}

/// The write was refused outright, so nothing landed: the take can be cancelled again.
pub(crate) fn uncommit_written(generation: u64) {
    with_record(generation, |r| r.committed = false);
}

/// Why a take's text is held instead of pasted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HeldReason {
    WindowClosed,
    NotInFront,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Paste,
    Hold(HeldReason),
}

/// The destination guard, in one place so it can be widened later. The newest
/// take keeps today's delivery. An older take pastes only into the app and
/// window it started in; otherwise its text is held.
pub(crate) fn verdict(
    newest: bool,
    started: Option<&Focus>,
    front: Option<&Focus>,
    window_exists: impl FnOnce(&Focus) -> bool,
) -> Verdict {
    if newest {
        return Verdict::Paste;
    }
    match (started, front) {
        (Some(started), Some(front)) if started == front => Verdict::Paste,
        (Some(started), _) if !window_exists(started) => Verdict::Hold(HeldReason::WindowClosed),
        _ => Verdict::Hold(HeldReason::NotInFront),
    }
}

/// Judge this take's destination now, right before it lands. The newest
/// take reads no focus at all, exactly as before the queue.
pub(crate) fn destination_verdict(generation: u64) -> Verdict {
    if newest(generation) {
        return Verdict::Paste;
    }
    let started = with_record(generation, |r| r.destination.focus.clone()).flatten();
    verdict(
        false,
        started.as_ref(),
        crate::insertion::voice_keys::frontmost().as_ref(),
        crate::insertion::voice_keys::window_exists,
    )
}

/// The last check before a take's paste is posted, at the insertion itself: a
/// cancelled take, or an older take whose window is no longer in front, never
/// pastes. A take that passes can no longer be cancelled.
pub(crate) fn commit_delivery(generation: u64) -> Commit {
    let mut judged_newest = newest(generation);
    loop {
        let judged = if judged_newest {
            Verdict::Paste
        } else {
            let Some((started, field)) = with_record(generation, |r| {
                (r.destination.focus.clone(), r.destination.field.clone())
            }) else {
                return Commit::Cancelled;
            };
            let window = verdict(
                false,
                started.as_ref(),
                crate::insertion::voice_keys::frontmost().as_ref(),
                crate::insertion::voice_keys::window_exists,
            );
            crate::insertion::return_to_field::at_key(field.as_deref(), window)
        };
        // The generation is read under the queue lock that a take's begin takes.
        let mut queue = queue();
        let current = crate::commands::audio::current_recording_generation();
        match queue.commit(generation, judged_newest, judged, current) {
            Commit::Rejudge => judged_newest = false,
            commit => return commit,
        }
    }
}

/// A take that ends at its stop (no audio, no speech, no settings) still
/// reports in start order: while an older take is unfinished its card waits,
/// and the take keeps its place. Alone, it reports at once, as before the queue.
pub(crate) async fn report_in_order<R, F>(
    app: &AppHandle<R>,
    generation: u64,
    ticket: Option<Ticket>,
    report: F,
) where
    R: RecordingRuntime,
    F: std::future::Future<Output = ()> + Send + 'static,
{
    if !waits_for_older(generation) {
        report.await;
        drop(ticket);
        return;
    }
    // Nothing to transcribe: the takes behind it need not wait for it.
    set_phase(app, generation, Phase::Ready);
    let app = app.clone();
    let task = tokio::spawn(async move {
        // A cancel that came before this task was the take's own still wins.
        if wait_to_land(&app, generation, Landing::Outcome).await
            && !app.state::<AppState>().is_take_cancelled(generation)
        {
            report.await;
        }
        drop(ticket);
    });
    // The take's task: cancelling the take aborts the report and settles it.
    if let Err(task) = track_task(generation, task) {
        task.abort();
    }
}

/// While an older take is unfinished, a take that ends at its stop reports
/// only at its turn.
pub(crate) fn waits_for_older(generation: u64) -> bool {
    let queue = queue();
    queue
        .takes
        .get(&generation)
        .is_some_and(|r| queue.older_alive(r.owner, generation).next().is_some())
}

/// [`report_in_order`] for a take kept at its stop: its kept card.
pub(crate) async fn keep_in_order(
    app: &AppHandle,
    generation: u64,
    ticket: Option<Ticket>,
    path: &std::path::Path,
    kind: crate::recording::island::RecoveryKind,
    completion: DictationCompletionGuard,
) {
    kept_in_order(
        app,
        generation,
        ticket,
        path.to_owned(),
        kind,
        false,
        completion,
    )
    .await;
}

/// [`keep_in_order`] when the mic sent only silence: the note, then the card.
pub(crate) async fn keep_silent_in_order(
    app: &AppHandle,
    generation: u64,
    ticket: Option<Ticket>,
    path: &std::path::Path,
    kind: crate::recording::island::RecoveryKind,
    completion: DictationCompletionGuard,
) {
    kept_in_order(
        app,
        generation,
        ticket,
        path.to_owned(),
        kind,
        true,
        completion,
    )
    .await;
}

async fn kept_in_order(
    app: &AppHandle,
    generation: u64,
    ticket: Option<Ticket>,
    path: PathBuf,
    kind: crate::recording::island::RecoveryKind,
    mic_silent: bool,
    completion: DictationCompletionGuard,
) {
    let completion = completion.awaiting_recovery();
    settle_in_order(
        app,
        generation,
        ticket,
        &path,
        move |app, path| async move {
            let _completion = completion;
            if mic_silent {
                let note = crate::outcome::Outcome::Note(crate::outcome::Note::MicSilent);
                crate::outcome::present(&app, crate::outcome::Scope::take(generation), note);
            }
            crate::recording::kept::handoff(&app, generation, &path, kind).await;
        },
    )
    .await;
}

/// The one way a take that ends at its stop reports: in start order, through
/// [`report_in_order`]. The capture stays on disk until the report has it,
/// however long it waits.
pub(crate) async fn settle_in_order<R, F, Fut>(
    app: &AppHandle<R>,
    generation: u64,
    ticket: Option<Ticket>,
    audio: &std::path::Path,
    report: F,
) where
    R: RecordingRuntime,
    F: FnOnce(AppHandle<R>, PathBuf) -> Fut,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let capture = crate::recording::storage::CaptureFiles::for_path(audio);
    let report = report(app.clone(), audio.to_owned());
    report_in_order(app, generation, ticket, async move {
        let _capture = capture;
        report.await;
    })
    .await;
    // Still waiting for its turn: a quit or a crash meanwhile leaves it recoverable.
    if is_alive(generation) {
        index_audio(app, generation, audio.to_owned(), Phase::Ready).await;
    }
}

/// A take that stops with no engine to transcribe it (no model, no key, the
/// remote offline): its audio is kept and the refusal says what is missing,
/// in start order.
pub(crate) async fn refuse_missing_engine(
    app: &AppHandle,
    audio_path: &std::path::Path,
    generation: u64,
    log_message: &str,
    user_message: &str,
    ticket: Option<Ticket>,
    completion: DictationCompletionGuard,
) -> Result<String, String> {
    use crate::state::app_state::update_recording_state_for;
    if crate::recording::take::abandoned(generation) {
        return Err("Dictation discarded".into());
    }
    log::error!("{}", log_message);
    let take = Some(TakeId::new(generation));
    let message = user_message.to_string();
    // Behind an older take, the card alone says it at the take's turn.
    if !waits_for_older(generation) {
        update_recording_state_for(app, take, RecordingState::Error, Some(message.clone()));
    }
    let kind = if log_message == "Selected remote unavailable" {
        crate::recording::island::RecoveryKind::RemoteOffline
    } else {
        crate::recording::island::RecoveryKind::ModelMissing
    };
    let cloud_key_missing = log_message.contains("key not configured");
    let completion = completion.awaiting_recovery();
    settle_in_order(
        app,
        generation,
        ticket,
        audio_path,
        move |app, path| async move {
            let _completion = completion;
            crate::recording::kept::handoff(&app, generation, &path, kind).await;
            crate::outcome::present(
                &app,
                crate::outcome::Scope::take(generation),
                crate::outcome::Outcome::Refused(crate::outcome::Refusal::EngineMissing {
                    cloud_key_missing,
                    message,
                }),
            );
            if owns_pill(generation)
                && crate::commands::audio::should_hide_pill(&app).await
                && !crate::recording::kept::has_generation(generation)
            {
                if let Err(e) = crate::commands::window::hide_pill_widget(app.clone()).await {
                    log::error!("Failed to hide pill window: {}", e);
                }
            }
        },
    )
    .await;
    update_recording_state_for(app, take, RecordingState::Idle, None);
    Err(log_message.to_string())
}

/// The take's window left the front at the paste itself: its text is held for
/// Paste here, nothing was pasted or copied.
pub(crate) fn hold_at_paste(app: &AppHandle, generation: u64, text: String, reason: HeldReason) {
    hold(app, generation, text);
    let held = crate::outcome::Outcome::Held(crate::outcome::Held { reason });
    crate::outcome::present(app, crate::outcome::Scope::take(generation), held);
}

/// Why this take's text must be held instead of pasted, if it must.
pub(crate) fn held_reason(generation: u64, pasting: bool) -> Option<HeldReason> {
    match destination_verdict(generation) {
        Verdict::Hold(reason) if pasting => Some(reason),
        _ => None,
    }
}

pub(crate) struct HeldText {
    text: String,
    app_name: String,
    icon_key: Option<String>,
    recovery: recovery::Route,
}

static HELD: Mutex<BTreeMap<u64, HeldText>> = Mutex::new(BTreeMap::new());

fn held() -> MutexGuard<'static, BTreeMap<u64, HeldText>> {
    HELD.lock().unwrap_or_else(|e| e.into_inner())
}

/// Keep a take's text in memory for its card or session-only tray recovery.
pub(crate) fn hold(app: &AppHandle, generation: u64, text: String) {
    let destination = with_record(generation, |r| r.destination.clone()).unwrap_or_default();
    let icon_key = destination.icon_key.or_else(|| {
        destination
            .process_path
            .as_deref()
            .and_then(|path| crate::pill::icons::register(app, std::path::Path::new(path)))
    });
    held().insert(
        generation,
        HeldText {
            text,
            app_name: destination.app_name.unwrap_or_default(),
            icon_key,
            recovery: recovery::Route::Card,
        },
    );
    log::info!("take {generation} held");
}

/// The app a held take was started in, for its card only.
pub(crate) fn held_app(generation: u64) -> Option<(String, Option<String>)> {
    held()
        .get(&generation)
        .map(|h| (h.app_name.clone(), h.icon_key.clone()))
}

pub(crate) fn take_held(generation: u64) -> Option<String> {
    take_held_entry(generation).map(|h| h.text)
}

fn take_held_entry(generation: u64) -> Option<HeldText> {
    let mut entries = held();
    if entries.get(&generation)?.recovery != recovery::Route::Card {
        return None;
    }
    entries.remove(&generation)
}

fn restore_held(generation: u64, entry: HeldText) {
    held().insert(generation, entry);
}

#[cfg(test)]
pub(crate) fn test_hold(generation: u64) {
    restore_held(
        generation,
        HeldText {
            text: String::new(),
            app_name: "App".into(),
            icon_key: None,
            recovery: recovery::Route::Card,
        },
    );
}

/// The pill icon of the app this take started in, once its context is shown.
pub(crate) fn set_icon(generation: u64, icon_key: Option<String>) {
    with_record(generation, |r| r.destination.icon_key = icon_key);
}

pub(crate) struct HintSettler {
    gate: Arc<(Mutex<bool>, std::sync::Condvar)>,
}

impl Drop for HintSettler {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.gate;
        let mut settled = lock.lock().unwrap_or_else(|e| e.into_inner());
        *settled = true;
        cvar.notify_all();
    }
}

/// Register an in-flight start-app hint lookup so streaming/eager consumers can
/// wait briefly for the press-time hint instead of racing ahead with an empty one.
pub(crate) fn begin_hint_lookup(generation: u64) -> Option<HintSettler> {
    let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let installed = with_record(generation, |r| {
        if r.hint.is_none() {
            r.hint_gate = Some(gate.clone());
            true
        } else {
            false
        }
    })
    .unwrap_or(false);
    installed.then_some(HintSettler { gate })
}

/// Wait up to `timeout` for a pending start-app hint lookup on `generation`.
/// Returns immediately if no lookup was started or it already settled.
pub(crate) fn wait_for_hint(generation: u64, timeout: Duration) {
    let Some(gate) = with_record(generation, |r| r.hint_gate.clone()).flatten() else {
        return;
    };
    let (lock, cvar) = &*gate;
    let settled = lock.lock().unwrap_or_else(|e| e.into_inner());
    if *settled {
        return;
    }
    let _ = cvar.wait_timeout_while(settled, timeout, |done| !*done);
}

pub(crate) fn hint(generation: u64) -> Option<ContextHint> {
    with_record(generation, |r| r.hint.clone()).flatten()
}

/// The start hint is also where the destination card gets its app name.
pub(crate) fn set_hint(generation: u64, hint: ContextHint) {
    with_record(generation, |r| {
        r.destination.app_name = hint.app_name.clone();
        r.destination.process_path = hint.process_path.clone();
        r.hint = Some(hint);
    });
}

pub(crate) fn take_hint(generation: u64) -> Option<ContextHint> {
    let taken = with_record(generation, |r| {
        r.destination.site_category = None;
        r.destination.browser_destination = false;
        r.destination.site_capture_pending = false;
        r.destination.hint_capture_pending = false;
        r.hint.take()
    })
    .flatten();
    site_capture_notifier().notify_waiters();
    taken
}

pub(crate) fn site_capture_notifier() -> &'static Arc<tokio::sync::Notify> {
    static NOTIFY: LazyLock<Arc<tokio::sync::Notify>> =
        LazyLock::new(|| Arc::new(tokio::sync::Notify::new()));
    &NOTIFY
}

pub(crate) fn set_hint_capture_pending(generation: u64, pending: bool) {
    with_record(generation, |r| {
        if !r.cancelled && r.phase != Phase::Settled {
            r.destination.hint_capture_pending = pending;
        }
    });
    if !pending {
        site_capture_notifier().notify_waiters();
    }
}

pub(crate) fn set_browser_destination(generation: u64, is_browser: bool, site_pending: bool) {
    with_record(generation, |r| {
        if r.hint.is_some() && !r.cancelled && r.phase != Phase::Settled {
            r.destination.browser_destination = is_browser;
            r.destination.site_capture_pending = is_browser && site_pending;
            if !is_browser {
                r.destination.site_category = None;
            }
        }
    });
    if !is_browser || !site_pending {
        site_capture_notifier().notify_waiters();
    }
}

pub(crate) fn set_site_category(
    generation: u64,
    category: Option<crate::writing::AppCategory>,
) -> bool {
    let updated = with_record(generation, |r| {
        if r.hint.is_some()
            && r.destination.browser_destination
            && !r.cancelled
            && r.phase != Phase::Settled
        {
            r.destination.site_category = category;
            r.destination.site_capture_pending = false;
            true
        } else {
            false
        }
    })
    .unwrap_or(false);
    site_capture_notifier().notify_waiters();
    updated
}

pub(crate) fn finish_site_capture(generation: u64) {
    with_record(generation, |r| {
        r.destination.site_capture_pending = false;
        r.destination.hint_capture_pending = false;
    });
    site_capture_notifier().notify_waiters();
}

pub(crate) fn browser_destination_state(
    generation: u64,
) -> crate::writing::browser_site::BrowserDestinationState {
    with_record(generation, |r| {
        if r.cancelled || r.hint.is_none() {
            return crate::writing::browser_site::BrowserDestinationState {
                is_browser: false,
                site_category: None,
                site_pending: r.destination.hint_capture_pending && !r.cancelled,
            };
        }
        crate::writing::browser_site::BrowserDestinationState {
            is_browser: r.destination.browser_destination,
            site_category: r.destination.site_category,
            site_pending: r.destination.hint_capture_pending || r.destination.site_capture_pending,
        }
    })
    .unwrap_or_default()
}

pub(crate) fn set_language(take: TakeId, resolution: LanguageResolution) {
    with_record(take.generation(), |r| r.language = Some(resolution));
}

pub(crate) fn language(take: TakeId) -> Option<LanguageResolution> {
    with_record(take.generation(), |r| r.language.clone()).flatten()
}

/// The audio a waiting or transcribing take owns, deleted if it is cancelled.
pub(crate) fn set_audio(generation: u64, path: PathBuf) {
    let audio_ms = wav_ms(&path);
    with_record(generation, |r| {
        if r.alive() {
            r.audio = Some(path);
            r.audio_ms = audio_ms;
        }
    });
}

/// How long a PCM WAV is, from its header's format and the file's length.
fn wav_ms(path: &std::path::Path) -> u64 {
    use std::io::Read;
    let mut header = [0u8; 44];
    let Ok(mut file) = std::fs::File::open(path) else {
        return 0;
    };
    let Ok(len) = file.metadata().map(|m| m.len()) else {
        return 0;
    };
    if file.read_exact(&mut header).is_err() {
        return 0;
    }
    let field = |at: usize, width: usize| {
        header[at..at + width]
            .iter()
            .rev()
            .fold(0u64, |value, byte| (value << 8) | u64::from(*byte))
    };
    let bytes_per_second = field(24, 4) * field(22, 2) * field(34, 2) / 8;
    (len.saturating_sub(44) * 1000)
        .checked_div(bytes_per_second)
        .unwrap_or(0)
}

/// Track a take's transcription task on its own record. A take that is no
/// longer alive gets its task back, for the caller to abort.
pub(crate) fn track_task(
    generation: u64,
    task: tokio::task::JoinHandle<()>,
) -> Result<(), tokio::task::JoinHandle<()>> {
    let mut queue = queue();
    match queue.takes.get_mut(&generation).filter(|r| r.alive()) {
        Some(record) => {
            record.task = Some(task);
            Ok(())
        }
        None => Err(task),
    }
}

pub(crate) fn task_in_flight(generation: u64) -> bool {
    queue()
        .takes
        .get(&generation)
        .and_then(|r| r.task.as_ref())
        .is_some_and(|task| !task.is_finished())
}

pub(crate) fn abort_task(generation: u64) {
    crate::observability::update(generation, "_cancel_requested", true.into());
    if let Some(task) = with_record(generation, |r| r.task.take()).flatten() {
        task.abort();
    }
}

/// Cancel one take that is no longer on the mic: it never lands and never
/// blocks the takes behind it.
pub(crate) fn cancel<R: RecordingRuntime>(app: &AppHandle<R>, generation: u64) -> bool {
    let state = app.state::<AppState>();
    let Some(cancelled) = queue().cancel(state.take_owner, generation) else {
        return false;
    };
    crate::observability::update(generation, "_cancel_requested", true.into());
    if let Some(token) = &cancelled.token {
        token.cancel();
    }
    if let Some(task) = cancelled.task {
        task.abort();
    }
    if let Some(audio) = cancelled.audio {
        let _ = std::fs::remove_file(audio);
    }
    crate::commands::ai_lifecycle::cancel_take(generation);
    crate::recording::kept::cancel_generation(app, generation);
    changed();
    log::info!("take {generation} cancelled");
    publish(app);
    true
}

/// What Esc cancels: the take on the mic first, else the newest waiting take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EscapeTarget {
    /// The newest take, through the ordinary cancel.
    Current,
    /// An older take still in the queue.
    Queued(u64),
    Nothing,
}

pub(crate) fn escape_target(state: &AppState) -> EscapeTarget {
    // The recording state is read before the queue lock, never under it.
    let phase = state.get_current_state();
    let current = crate::commands::audio::current_recording_generation();
    escape_target_at(&queue(), state.take_owner, phase, current)
}

fn escape_target_at(
    queue: &Queue,
    owner: u64,
    phase: RecordingState,
    current: u64,
) -> EscapeTarget {
    if matches!(
        phase,
        RecordingState::Starting | RecordingState::Recording | RecordingState::Stopping
    ) {
        return EscapeTarget::Current;
    }
    if phase == RecordingState::Transcribing && !queue.owns_alive(owner, current) {
        return EscapeTarget::Current; // A kept retry: the ordinary cancel, as before.
    }
    match queue.newest(owner) {
        Some(generation) if generation != current => EscapeTarget::Queued(generation),
        Some(_) => EscapeTarget::Current,
        None => EscapeTarget::Nothing,
    }
}

pub(crate) fn idle_for_update(state: &AppState) -> bool {
    TAKES
        .queue
        .try_lock()
        .is_ok_and(|queue| queue.unfinished(state.take_owner) == 0)
}

/// True while takes this app owns are still finishing.
pub(crate) fn has_unfinished(state: &AppState) -> bool {
    queue().unfinished(state.take_owner) > 0
}

/// A take older than the newest one is still finishing (the newest was
/// cancelled or ended first): Esc stays bound, the pill stays up and a kept
/// retry waits. Never true for a lone take, so the shipped limit is unchanged.
pub(crate) fn older_unfinished(state: &AppState) -> bool {
    let current = crate::commands::audio::current_recording_generation();
    queue().older_unfinished(state.take_owner, current)
}

/// A take may hide the pill only when it is the newest take and no other take
/// is still finishing: an older take never hides the pill a newer take shows.
pub(crate) fn owns_pill(generation: u64) -> bool {
    if crate::recording::headless::is(generation) {
        return false;
    }
    let queue = queue();
    newest(generation)
        && !queue
            .takes
            .iter()
            .any(|(g, r)| *g != generation && r.alive())
}

/// Send the pill every unfinished take's phase, in start order.
pub(crate) fn publish<R: RecordingRuntime>(app: &AppHandle<R>) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    // Snapshot and send under one lock, so an older snapshot never lands last.
    static PUBLISH: Mutex<()> = Mutex::new(());
    let _order = PUBLISH.lock().unwrap_or_else(|e| e.into_inner());
    let mut rows = queue().rows(state.take_owner);
    rows.retain(|row| !crate::recording::headless::is(row.generation));
    crate::outcome::show_queue(app, &rows);
}

/// A begun take kept in the order without an owner, so no other test's start
/// retires its record.
#[cfg(test)]
pub(crate) fn test_take() -> TakeId {
    let generation = crate::commands::audio::begin_recording_generation();
    queue().takes.entry(generation).or_default().phase = Phase::Waiting;
    TakeId::new(generation)
}

/// A queue-only take outside the recording-generation sequence, for tests that
/// pin per-take state but must not share the process-wide current generation.
/// The sparse sequence keeps arithmetic sentinels such as +1 or +1_000_000
/// unowned.
#[cfg(test)]
pub(crate) fn detached_test_take() -> TakeId {
    static NEXT_DETACHED_GENERATION: AtomicU64 = AtomicU64::new(1_u64 << 40);
    let generation = NEXT_DETACHED_GENERATION.fetch_add(2_000_000, Ordering::Relaxed);
    queue().takes.entry(generation).or_default().phase = Phase::Waiting;
    TakeId::new(generation)
}

pub(crate) mod commands;
pub(crate) mod recovery;

#[cfg(test)]
mod tests;
