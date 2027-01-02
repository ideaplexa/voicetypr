use std::sync::atomic::AtomicBool;
use std::sync::Arc;

/// What one take accumulates across language stretches.
#[derive(Default)]
pub(super) struct TakeState {
    /// Committed text shown to the pill, only ever appended.
    pub(super) committed: String,
    /// Finalized stretch texts (rewritten or committed), joined.
    pub(super) final_text: String,
    /// Voiced samples per language, for the take's reported language.
    speech: Vec<(String, usize)>,
    /// Dictionary phrases used per language (sorted), for `FINALS`.
    pub(super) phrases: Vec<(String, Vec<String>)>,
    /// First loaded pack's revocation token; every pack in a take shares it.
    pub(super) revoked: Option<Arc<AtomicBool>>,
    pub(super) switches: usize,
    /// A switch happened; the next session's first visible text needs a space
    /// after the previous stretch to keep the preview readable.
    pub(super) separator_pending: bool,
}

impl TakeState {
    pub(super) fn add_speech(&mut self, language: &str, samples: usize) {
        if samples == 0 {
            return;
        }
        if let Some((_, total)) = self.speech.iter_mut().find(|(l, _)| l == language) {
            *total += samples;
        } else {
            self.speech.push((language.to_owned(), samples));
        }
    }
    pub(super) fn dominant(&self, fallback: &str) -> String {
        self.speech
            .iter()
            .max_by_key(|(_, samples)| *samples)
            .map_or_else(|| fallback.to_owned(), |(language, _)| language.clone())
    }
    pub(super) fn record_phrases(&mut self, language: &str, phrases: &[String]) {
        if self.phrases.iter().any(|(l, _)| l == language) {
            return;
        }
        let mut sorted = phrases.to_vec();
        sorted.sort();
        self.phrases.push((language.to_owned(), sorted));
    }
    /// Appends one space before the first text of a new session when the prior
    /// stretch did not end with whitespace and the new text does not start with
    /// it. Only ever appends, so committed text stays monotonic.
    pub(super) fn separate(&mut self, next_starts_with_whitespace: bool) {
        if !self.separator_pending {
            return;
        }
        if !self.committed.is_empty() {
            let previous_ends_with_whitespace = self
                .committed
                .chars()
                .last()
                .is_some_and(char::is_whitespace);
            if !previous_ends_with_whitespace && !next_starts_with_whitespace {
                self.committed.push(' ');
            }
        }
        self.separator_pending = false;
    }
}
