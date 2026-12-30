//! What the pill-off notifications told last, so pressing a blocked shortcut
//! again and again is not told again and again.
use super::notify::{Notice, Repeat};
use std::time::{Duration, Instant};

/// Long enough to swallow repeated presses, short enough that a user who comes
/// back to a problem hears about it again.
pub(super) const SAME_CAUSE: Duration = Duration::from_secs(15);

/// What was told last, by how it repeats. Titles name the cause.
#[derive(Default)]
pub(super) struct Sent {
    causes: Vec<(&'static str, Instant)>,
    take: Option<u64>,
    recording: Option<(String, u64)>,
}
impl Sent {
    pub(super) const fn new() -> Self {
        Self {
            causes: Vec::new(),
            take: None,
            recording: None,
        }
    }
    /// Whether to tell it now; if so, it counts as told.
    pub(super) fn admit(&mut self, notice: &Notice, generation: u64, now: Instant) -> bool {
        match &notice.repeat {
            Repeat::Always => true,
            Repeat::PerTake => self.take.replace(generation) != Some(generation),
            Repeat::PerRecording(id, attempt) => {
                let failure = Some((id.clone(), *attempt));
                let fresh = self.recording != failure;
                self.recording = failure;
                fresh
            }
            Repeat::PerCause => {
                self.causes
                    .retain(|(_, at)| now.saturating_duration_since(*at) < SAME_CAUSE);
                let fresh = !self.causes.iter().any(|(title, _)| *title == notice.title);
                if fresh {
                    self.causes.push((notice.title, now));
                }
                fresh
            }
        }
    }
    /// Nothing was shown, so the same news may be told again at once.
    pub(super) fn forget(&mut self, notice: &Notice) {
        match &notice.repeat {
            Repeat::Always => {}
            Repeat::PerTake => self.take = None,
            Repeat::PerRecording(..) => self.recording = None,
            Repeat::PerCause => self.causes.retain(|(title, _)| *title != notice.title),
        }
    }
}
