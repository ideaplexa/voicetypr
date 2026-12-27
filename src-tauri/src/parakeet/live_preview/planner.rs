//! Which audio the Windows ONNX preview decodes next, and which words of each
//! hypothesis are settled. Pure: no model, thread or clock. Audio is 16 kHz mono.
//!
//! The commit policy follows the macOS sidecar's decode-ahead planner: every
//! pass decodes a window with left context, and a word is committed only once
//! three passes agree on it and it is clear of the window's unstable tail.

use std::collections::VecDeque;
use std::time::Duration;

use crate::parakeet::onnx::slot::{Output, Word};

pub(super) const SAMPLE_RATE: usize = 16_000;
/// New audio needed between passes, and before the first.
const STEP: usize = SAMPLE_RATE;
/// The window never exceeds this, so a pass costs about the same in minute ten.
pub(super) const MAX_WINDOW: usize = 15 * SAMPLE_RATE;
/// Past this the window drops committed audio, keeping `LEFT_CONTEXT`.
const SLIDE_TRIGGER: usize = 12 * SAMPLE_RATE;
const LEFT_CONTEXT: usize = 8 * SAMPLE_RATE;
/// Words ending closer than this to the window's end may still change.
const TAIL_MARGIN: usize = 2 * SAMPLE_RATE;
/// A full window that commits nothing settles words older than this.
const FORCE_AGE: usize = 6 * SAMPLE_RATE;
const TIME_TOLERANCE: usize = 5_120;
/// Passes after speech ends, so the last words can still reach agreement.
const CONFIRM_PASSES: u8 = 2;
/// RMS of a 100 ms frame below which audio is taken as quiet (-60 dBFS). This
/// only skips preview passes; the final decode hears everything.
const QUIET_RMS: f32 = 0.001;
const FRAME: usize = SAMPLE_RATE / 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Partial {
    pub committed: String,
    pub tentative: String,
}

#[derive(Debug, Clone)]
struct Heard {
    text: String,
    key: String,
    start: usize,
    end: usize,
}

#[derive(Default)]
pub(super) struct Planner {
    /// The window: audio from absolute sample `start`.
    samples: Vec<f32>,
    start: usize,
    /// Absolute sample count at the last pass, made or skipped.
    attempted: usize,
    /// Extra audio the last pass's cost asks for, on top of `STEP`.
    rest: usize,
    heard_speech: bool,
    confirm_left: u8,
    committed: String,
    committed_end: usize,
    last_committed_key: String,
    /// Uncommitted words of the two previous hypotheses.
    history: VecDeque<Vec<Heard>>,
    shown: Option<Partial>,
}

impl Planner {
    fn end(&self) -> usize {
        self.start + self.samples.len()
    }

    pub(super) fn push(&mut self, samples: &[f32]) {
        self.heard_speech |= samples.chunks(FRAME).any(|frame| {
            let power = frame.iter().map(|s| s * s).sum::<f32>() / frame.len() as f32;
            power > QUIET_RMS * QUIET_RMS
        });
        self.samples.extend_from_slice(samples);
        self.drop_before(self.end().saturating_sub(MAX_WINDOW));
    }

    fn drop_before(&mut self, start: usize) {
        let drop = start.saturating_sub(self.start).min(self.samples.len());
        self.samples.drain(..drop);
        self.start += drop;
    }

    /// Whether enough new audio arrived for another pass worth running.
    pub(super) fn due(&self) -> bool {
        self.end() >= self.attempted + STEP + self.rest
            && (self.heard_speech || self.confirm_left > 0)
    }

    pub(super) fn window(&self) -> &[f32] {
        &self.samples
    }

    /// The engine could not take this pass; try again a step later.
    pub(super) fn skipped(&mut self) {
        self.attempted = self.end();
    }

    /// A pass that took `cost` leaves the CPU twice as long before the next.
    pub(super) fn rest_after(&mut self, cost: Duration) {
        let samples = (cost.as_secs_f64() * 2.0 * SAMPLE_RATE as f64) as usize;
        self.rest = samples.saturating_sub(STEP);
    }

    /// Absorbs the hypothesis for the current window. `None` when what the pill
    /// shows does not change.
    pub(super) fn apply(&mut self, output: &Output) -> Option<Partial> {
        self.attempted = self.end();
        if std::mem::take(&mut self.heard_speech) {
            self.confirm_left = CONFIRM_PASSES;
        } else {
            self.confirm_left = self.confirm_left.saturating_sub(1);
        }
        let mut words = self.uncommitted(&output.words);
        // A blank decode is no evidence; keep what is shown.
        if words.is_empty() && output.words.is_empty() {
            return None;
        }

        let stable_before = self.end().saturating_sub(TAIL_MARGIN);
        let mut count = words
            .iter()
            .enumerate()
            .take_while(|(_, word)| {
                word.end <= stable_before
                    && self.history.len() == 2
                    && self.history.iter().all(|prior| agrees(word, prior))
            })
            .count();
        if count == 0 && self.samples.len() >= MAX_WINDOW - STEP {
            let old = self.end().saturating_sub(FORCE_AGE);
            count = words.iter().take_while(|word| word.end <= old).count();
        }
        let next_start = words.get(count).map(|word| word.start);
        for word in words.drain(..count) {
            append(&mut self.committed, &word.text);
            let gap = next_start.map_or(0, |start| start.saturating_sub(word.end));
            self.committed_end = word.end + gap / 2;
            self.last_committed_key = word.key;
        }

        let mut tentative = self.committed.clone();
        for word in &words {
            append(&mut tentative, &word.text);
        }
        let tentative = tentative.split_off(self.committed.len());

        self.history.push_back(words);
        if self.history.len() > 2 {
            self.history.pop_front();
        }
        if self.samples.len() > SLIDE_TRIGGER {
            self.drop_before(self.committed_end.saturating_sub(LEFT_CONTEXT));
        }

        let partial = Partial {
            committed: self.committed.clone(),
            tentative,
        };
        if self.shown.as_ref() == Some(&partial) {
            return None;
        }
        self.shown = Some(partial.clone());
        Some(partial)
    }

    /// The hypothesis's words past the committed audio, in absolute samples.
    fn uncommitted(&self, words: &[Word]) -> Vec<Heard> {
        let at = |seconds: f32| self.start + (seconds.max(0.0) * SAMPLE_RATE as f32) as usize;
        let mut heard: Vec<Heard> = words
            .iter()
            .filter(|word| !word.text.trim().is_empty())
            .map(|word| {
                let start = at(word.start);
                Heard {
                    text: word.text.trim().to_string(),
                    key: key(&word.text),
                    start,
                    end: at(word.end).max(start),
                }
            })
            .filter(|word| (word.start + word.end) / 2 > self.committed_end)
            .collect();
        // The window's left context can time a committed word slightly late.
        if heard.first().is_some_and(|word| {
            word.key == self.last_committed_key && word.start < self.committed_end + TIME_TOLERANCE
        }) {
            heard.remove(0);
        }
        heard
    }

    #[cfg(test)]
    pub(super) fn window_start(&self) -> usize {
        self.start
    }
}

fn agrees(word: &Heard, prior: &[Heard]) -> bool {
    prior
        .iter()
        .any(|other| other.key == word.key && other.start.abs_diff(word.start) <= TIME_TOLERANCE)
}

/// Case and surrounding punctuation flip between passes; a bare mark is itself.
fn key(text: &str) -> String {
    let letters: String = text
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    if letters.is_empty() {
        text.trim().to_string()
    } else {
        letters
    }
}

/// Words are joined by a space, except marks that close the word before them.
fn append(text: &mut String, word: &str) {
    let closes = word.chars().all(|c| {
        matches!(
            c,
            '.' | ',' | '!' | '?' | ';' | ':' | '…' | '%' | '।' | '。' | '，' | '！' | '？'
        )
    });
    if !text.is_empty() && !closes {
        text.push(' ');
    }
    text.push_str(word);
}

#[cfg(test)]
#[path = "planner_tests.rs"]
mod tests;
