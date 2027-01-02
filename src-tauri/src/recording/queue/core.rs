use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, LazyLock, Mutex,
};
use std::time::Duration;

use serde::Serialize;

use crate::commands::ai_lifecycle::PolishLifecycle;
use crate::context_capture::Session;
use crate::insertion::return_to_field::Field;
use crate::insertion::voice_keys::Focus;
use crate::menu::languages::LanguageResolution;
use crate::transcription::request::{CancelCause, CancellationToken};
use crate::writing::ContextHint;

/// Unfinished takes a shipped build admits: a start while this many are
/// still finishing is refused with `Ignored::QueueFull` (frame 12).
pub(crate) const SHIPPED_LIMIT: usize = 5;
/// The most unfinished takes the queue is built and tested for.
pub(crate) const MAX_LIMIT: usize = 5;
/// Undocumented, for hardware smoke only: read once at startup, clamped.
const LIMIT_VAR: &str = "VOICETYPR_TAKE_QUEUE_LIMIT";
/// How often a waiting take rechecks state the queue is not told about (the mic).
pub(super) const RECHECK: Duration = Duration::from_millis(50);
/// A start pressed while the mic is stopping waits at most this long for it.
pub(super) const MIC_FREE_DEADLINE: Duration = Duration::from_secs(12);
/// Audio still waiting to be transcribed, across every take: at this total a
/// new start is refused (design note (a)). A take on the mic is never cut.
pub(crate) const WAITING_AUDIO_CAP_MS: u64 = 10 * 60 * 1000;

pub(crate) fn configured_limit() -> usize {
    static LIMIT: LazyLock<usize> =
        LazyLock::new(|| parse_limit(std::env::var(LIMIT_VAR).ok().as_deref()));
    *LIMIT
}

pub(super) fn parse_limit(value: Option<&str>) -> usize {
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
    pub(super) fn in_order(self) -> bool {
        !matches!(self, Self::Recording | Self::Settled)
    }

    pub(super) fn transcribed(self) -> bool {
        self >= Self::Ready
    }
}

/// Where a take was started: the front app, window and field, in memory only.
#[derive(Clone, Default)]
pub(crate) struct Destination {
    pub(super) focus: Option<Focus>,
    pub(super) field: Option<Arc<Field>>,
    pub(super) app_name: Option<String>,
    pub(super) process_path: Option<String>,
    pub(super) icon_key: Option<String>,
    pub(super) site_category: Option<crate::writing::AppCategory>,
    pub(super) browser_destination: bool,
    pub(super) site_capture_pending: bool,
    pub(super) hint_capture_pending: bool,
}

/// One take's own state. Nothing here is shared with another take.
#[derive(Default)]
pub(crate) struct Record {
    // Record is memory-only and never serialized. Row is the explicit IPC projection.
    pub(crate) command: Option<Arc<crate::command_mode::Command>>,
    pub(crate) origin: super::origin::Origin,
    pub(super) owner: u64,
    pub(super) phase: Phase,
    pub(super) cancelled: bool,
    pub(super) cancellation: Option<CancellationToken>,
    pub(super) start_source: Option<super::start_source::StartSource>,
    pub(crate) polish: Option<PolishLifecycle>,
    pub(crate) context: Option<Session>,
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub(crate) eager_final: Option<crate::whisper::eager_final::Take>,
    pub(super) hint: Option<ContextHint>,
    pub(super) hint_gate: Option<Arc<(Mutex<bool>, std::sync::Condvar)>>,
    pub(super) project_gate: Option<Arc<(Mutex<bool>, std::sync::Condvar)>>,
    pub(super) language: Option<LanguageResolution>,
    /// The front-door audio routing plan fixed at key-down.
    pub(crate) audio_plan: Option<crate::recognition::audio_routing::AudioRoutingPlan>,
    pub(super) destination: Destination,
    pub(super) task: Option<tokio::task::JoinHandle<()>>,
    pub(super) audio: Option<PathBuf>,
    /// How long the take's audio is, once it stopped.
    pub(super) audio_ms: u64,
    /// Its audio in the kept index while it waits behind older takes.
    pub(super) waiting: Option<crate::recording::kept::WaitingAudio>,
    /// Its paste passed the last check and is being posted: too late to cancel.
    pub(super) committed: bool,
    pub(super) retry_receipt: Option<crate::commands::text::RetryPaste>,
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

    pub(super) fn alive(&self) -> bool {
        self.phase.in_order() && !self.cancelled
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Turn {
    Go,
    Wait,
    Gone,
}

/// The order itself. Pure, so the rules are tested without an app.
#[derive(Default)]
pub(crate) struct Queue {
    pub(super) takes: BTreeMap<u64, Record>,
    /// Older takes that settled without being cancelled: their last events
    /// (a paste, a note) still reach the pill after they leave the order.
    pub(super) landed: std::collections::VecDeque<u64>,
}

impl Queue {
    /// A new take begins. Takes that never reached a stop, or already settled,
    /// leave with it; every take still in the order keeps its record.
    pub(super) fn begin(&mut self, generation: u64) -> Vec<Record> {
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

    pub(super) fn claim(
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

    pub(super) fn stop(&mut self, generation: u64, owner: u64) -> bool {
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

    pub(super) fn set_phase(&mut self, generation: u64, phase: Phase) -> bool {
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
    pub(super) fn settle(&mut self, generation: u64, newest: bool) -> Option<Record> {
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

    pub(super) fn alive(&self, generation: u64) -> bool {
        self.takes.get(&generation).is_some_and(Record::alive)
    }

    pub(super) fn owns_alive(&self, owner: u64, generation: u64) -> bool {
        self.takes
            .get(&generation)
            .is_some_and(|r| r.owner == owner && r.alive())
    }

    pub(super) fn unfinished(&self, owner: u64) -> usize {
        self.takes
            .values()
            .filter(|r| r.owner == owner && r.alive())
            .count()
    }

    pub(super) fn older_unfinished(&self, owner: u64, current: u64) -> bool {
        self.takes
            .range(..current)
            .any(|(_, r)| r.owner == owner && r.alive())
    }

    /// Audio of this owner's takes not transcribed yet, in milliseconds.
    pub(super) fn waiting_audio_ms(&self, owner: u64) -> u64 {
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

    pub(super) fn older_alive(&self, owner: u64, generation: u64) -> impl Iterator<Item = &Record> {
        self.takes
            .range(..generation)
            .map(|(_, r)| r)
            .filter(move |r| r.owner == owner && r.alive())
    }

    /// A take transcribes once every older take has finished transcribing.
    pub(super) fn transcribe_turn(&self, generation: u64) -> Turn {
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
    pub(super) fn land_turn(&self, generation: u64) -> Turn {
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
    pub(super) fn newest(&self, owner: u64) -> Option<u64> {
        self.takes
            .iter()
            .rev()
            .find(|(_, r)| r.owner == owner && r.alive())
            .map(|(g, _)| *g)
    }

    pub(super) fn rows(&self, owner: u64) -> Vec<Row> {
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
    pub(super) fn cancel(&mut self, owner: u64, generation: u64) -> Option<Cancelled> {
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
    pub(super) fn commit(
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

pub(super) struct Cancelled {
    pub(super) token: Option<CancellationToken>,
    pub(super) task: Option<tokio::task::JoinHandle<()>>,
    pub(super) audio: Option<PathBuf>,
    _waiting: Option<crate::recording::kept::WaitingAudio>,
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
    pub(super) generation: u64,
    pub(super) phase: Phase,
    pub(super) app: RowApp,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct RowApp {
    pub(super) name: String,
    pub(super) icon_key: Option<String>,
}
