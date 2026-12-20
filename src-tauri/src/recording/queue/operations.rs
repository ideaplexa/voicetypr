use std::path::PathBuf;
#[cfg(test)]
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use tauri::{AppHandle, Manager};

use crate::commands::recording_runtime::RecordingRuntime;
#[cfg(test)]
use crate::recording::take::TakeId;
use crate::{AppState, RecordingState};

#[cfg(test)]
use super::core::Phase;
use super::core::Queue;
use super::state::{changed, newest, queue, with_record, TAKES};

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

pub(super) fn escape_target_at(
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
