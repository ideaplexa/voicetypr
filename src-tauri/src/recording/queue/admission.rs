use crate::{AppState, RecordingState};

use super::core::{Queue, WAITING_AUDIO_CAP_MS};
use super::state::queue;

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

pub(super) fn admission_at(queue: &Queue, owner: u64, limit: usize) -> Admission {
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

pub(super) fn press_at(
    queue: &Queue,
    owner: u64,
    limit: usize,
    phase: RecordingState,
    current: u64,
) -> Press {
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
pub(super) fn newer_on_mic(state: &AppState, generation: u64) -> bool {
    crate::commands::audio::current_recording_generation() > generation
        && matches!(
            state.get_current_state(),
            RecordingState::Starting | RecordingState::Recording | RecordingState::Stopping
        )
}
