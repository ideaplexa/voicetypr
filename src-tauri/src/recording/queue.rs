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
    LazyLock, Mutex, MutexGuard,
};
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Manager};

use crate::commands::recording_runtime::RecordingRuntime;
use tokio::sync::watch;

use crate::commands::ai_lifecycle::PolishLifecycle;
use crate::context_capture::Session;
use crate::insertion::voice_keys::Focus;
use crate::menu::languages::LanguageResolution;
use crate::recording::take::TakeId;
use crate::transcription::request::CancellationToken;
use crate::writing::ContextHint;
use crate::{AppState, RecordingState};

/// Unfinished takes a shipped build admits: a start while one is still
/// finishing is refused with `Ignored::QueueFull`.
pub(crate) const SHIPPED_LIMIT: usize = 1;
/// The most unfinished takes the queue is built and tested for.
pub(crate) const MAX_LIMIT: usize = 5;
/// Undocumented, for hardware smoke only: read once at startup, clamped.
const LIMIT_VAR: &str = "VOICETYPR_TAKE_QUEUE_LIMIT";
/// How often a waiting take rechecks state the queue is not told about (the mic).
const RECHECK: Duration = Duration::from_millis(50);
/// A start pressed while the mic is stopping waits at most this long for it.
const MIC_FREE_DEADLINE: Duration = Duration::from_secs(12);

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

/// Where a take was started: the front app and window, in memory only.
#[derive(Clone, Default)]
pub(crate) struct Destination {
    focus: Option<Focus>,
    app_name: Option<String>,
    process_path: Option<String>,
    icon_key: Option<String>,
}

/// One take's own state. Nothing here is shared with another take.
#[derive(Default)]
pub(crate) struct Record {
    owner: u64,
    phase: Phase,
    cancelled: bool,
    cancellation: Option<CancellationToken>,
    pub(crate) polish: Option<PolishLifecycle>,
    pub(crate) context: Option<Session>,
    hint: Option<ContextHint>,
    language: Option<LanguageResolution>,
    destination: Destination,
    task: Option<tokio::task::JoinHandle<()>>,
    audio: Option<PathBuf>,
}

impl Record {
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

    fn claim(&mut self, generation: u64, owner: u64, cancellation: CancellationToken) {
        if let Some(record) = self.takes.get_mut(&generation) {
            record.owner = owner;
            record.cancellation = Some(cancellation);
        }
    }

    fn stop(&mut self, generation: u64, owner: u64) -> bool {
        match self.takes.get_mut(&generation) {
            Some(record)
                if record.owner == owner
                    && record.phase == Phase::Recording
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
            if let Some(record) = self.takes.get_mut(&generation) {
                record.phase = Phase::Settled;
                record.task = None;
                record.audio = None;
            }
            return None;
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

    fn cancel(&mut self, owner: u64, generation: u64) -> Option<Cancelled> {
        let record = self
            .takes
            .get_mut(&generation)
            .filter(|r| r.owner == owner && r.alive() && r.phase < Phase::Delivering)?;
        record.cancelled = true;
        Some(Cancelled {
            token: record.cancellation.clone(),
            task: record.task.take(),
            audio: record.audio.take(),
        })
    }
}

struct Cancelled {
    token: Option<CancellationToken>,
    task: Option<tokio::task::JoinHandle<()>>,
    audio: Option<PathBuf>,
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

fn newest(generation: u64) -> bool {
    !crate::commands::audio::recording_generation_is_stale(generation)
}

/// Opens the record of a take that is beginning. Records of takes that never
/// stopped, or settled, are dropped here (outside the queue lock).
pub(crate) fn begin(generation: u64) {
    let dropped = queue().begin(generation);
    drop(dropped);
}

/// The start that published this take owns it and its cancellation.
pub(crate) fn claim(state: &AppState, generation: u64, cancellation: CancellationToken) {
    queue().claim(generation, state.take_owner, cancellation);
}

/// Work on a take's own record, never under another lock of this module.
pub(crate) fn with_record<T>(generation: u64, work: impl FnOnce(&mut Record) -> T) -> Option<T> {
    queue().takes.get_mut(&generation).map(work)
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

/// What a refused start presents. At the shipped limit it is exactly the
/// still-finishing press (#270); the queue's own card only when the limit is raised.
pub(crate) fn refusal(limit: usize, unfinished: usize) -> crate::outcome::Ignored {
    if limit > SHIPPED_LIMIT {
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
    if finishing < limit {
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
    let go = wait_for(|| queue().transcribe_turn(generation)).await;
    if go {
        set_phase(app, generation, Phase::Transcribing);
    }
    go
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

/// Remember the front app and window this take started in. Runs off the
/// start path; reads no title and no text.
pub(crate) fn capture_destination(generation: u64) {
    tauri::async_runtime::spawn_blocking(move || {
        let focus = crate::insertion::voice_keys::frontmost();
        with_record(generation, |record| record.destination.focus = focus);
    });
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
}

static HELD: Mutex<BTreeMap<u64, HeldText>> = Mutex::new(BTreeMap::new());

fn held() -> MutexGuard<'static, BTreeMap<u64, HeldText>> {
    HELD.lock().unwrap_or_else(|e| e.into_inner())
}

/// Keep a take's text in memory for its Paste here card.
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
    held().remove(&generation)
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
        },
    );
}

/// The pill icon of the app this take started in, once its context is shown.
pub(crate) fn set_icon(generation: u64, icon_key: Option<String>) {
    with_record(generation, |r| r.destination.icon_key = icon_key);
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
    with_record(generation, |r| r.hint.take()).flatten()
}

pub(crate) fn set_language(take: TakeId, resolution: LanguageResolution) {
    with_record(take.generation(), |r| r.language = Some(resolution));
}

pub(crate) fn language(take: TakeId) -> Option<LanguageResolution> {
    with_record(take.generation(), |r| r.language.clone()).flatten()
}

/// The audio a waiting or transcribing take owns, deleted if it is cancelled.
pub(crate) fn set_audio(generation: u64, path: PathBuf) {
    with_record(generation, |r| {
        if r.alive() {
            r.audio = Some(path);
        }
    });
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

/// True while takes this app owns are still finishing.
#[cfg(test)]
pub(crate) fn has_unfinished(state: &AppState) -> bool {
    queue().unfinished(state.take_owner) > 0
}

/// A take may hide the pill only when it is the newest take and no other take
/// is still finishing: an older take never hides the pill a newer take shows.
pub(crate) fn owns_pill(generation: u64) -> bool {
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
    let rows = queue().rows(state.take_owner);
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

pub(crate) mod commands;

#[cfg(test)]
mod tests;
