use tinyasr::{Event, Word};

use crate::tinyasr::engine::append_word;

/// The session's text. Committed words are only ever appended; everything the
/// session may still change is tentative and carries its own leading space.
#[derive(Default)]
pub(super) struct Transcript {
    pub(super) committed: String,
    pub(super) tentative: String,
    /// The session's own rewrite of all committed words, for the final only.
    rewritten: Option<String>,
}

impl Transcript {
    /// Whether the preview changed.
    pub(super) fn apply(&mut self, events: Vec<Event>) -> bool {
        let before = (self.committed.len(), self.tentative.clone());
        for event in events {
            match event {
                Event::Commit(words) => {
                    append(&mut self.committed, &words);
                    self.tentative.clear();
                }
                Event::Partial { open, tail } => {
                    let mut text = self.committed.clone();
                    append(&mut text, &open);
                    append(&mut text, &tail);
                    self.tentative = text.split_off(self.committed.len());
                }
                Event::Replace(words) => {
                    let mut text = String::new();
                    append(&mut text, &words);
                    self.rewritten = Some(text);
                }
                Event::Eou { .. } => {}
            }
        }
        before != (self.committed.len(), self.tentative.clone())
    }

    pub(super) fn into_final(self) -> String {
        let text = self.rewritten.unwrap_or(self.committed);
        text.trim().to_owned()
    }
}

fn append(text: &mut String, words: &[Word]) {
    words.iter().for_each(|word| append_word(text, word));
}
