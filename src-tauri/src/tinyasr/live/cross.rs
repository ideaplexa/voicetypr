//! Cross-engine live routing: Parakeet + TinyASR on one tap.
//!
//! The existing pause-boundary session worker stays the single owner of audio
//! holding, LID locking, pause switching, committed-text monotonicity and
//! revision numbering. This module only chooses the engine for a locked
//! language: TinyASR packs for their languages, Parakeet for the primary's.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;

use tinyasr::{Event, Word};

use crate::recognition::audio_routing::{AudioRoutingPlan, StretchTarget};
use crate::tinyasr::engine::LanguageLock;

use super::packs::{Decoder, Recognizer, SharedLid, Stream};
use super::{open_with, Emit, Finals, LanguageEmit, LiveSink};

/// One partial emitted by a Parakeet stream, normalized at the adapter
/// boundary so the cross decoder never guesses a platform's shape.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ParakeetChunk {
    /// Full committed prefix; only ever grows.
    Committed(String),
    /// Tentative text after the committed prefix (macOS sidecar and planner).
    TentativeTail(String),
    /// Full tentative text including the committed prefix. Adapters normalize
    /// cumulative streams to tails before they reach the cross decoder; kept
    /// for the normalizer's regression test.
    #[cfg(test)]
    TentativeCumulative(String),
}

/// A Parakeet streaming session behind the same push/finish shape as a
/// TinyASR decoder. `finish` returns the complete stretch text.
pub(crate) trait ParakeetStream: Send {
    fn push(&mut self, samples: &[f32]) -> Result<(), &'static str>;
    fn finish(&mut self) -> Result<String, &'static str>;
    fn cancel(&mut self);
}

/// Opens Parakeet streams for a take. The production adapter wraps the macOS
/// sidecar or the Windows ONNX preview; tests script it.
pub(crate) trait ParakeetStreams: Send {
    fn open(
        &mut self,
        language: &str,
    ) -> Result<(Box<dyn ParakeetStream>, Receiver<ParakeetChunk>), &'static str>;
}

struct CrossRecognizer<T, P> {
    tiny: T,
    parakeet: P,
    plan: AudioRoutingPlan,
}

impl<T: Recognizer, P: ParakeetStreams + 'static> Recognizer for CrossRecognizer<T, P> {
    fn language(&mut self, heard: &[f32], last: bool) -> Result<Option<String>, &'static str> {
        self.tiny.language(heard, last)
    }

    fn open(&mut self, language: &str, stream: Stream<'_>) -> Result<(), &'static str> {
        match self.plan.target_for(language) {
            StretchTarget::TinyAsr => self.tiny.open(language, stream),
            StretchTarget::Primary => {
                let lock = self.tiny.language_lock()?;
                let (handle, partials) = self.parakeet.open(language)?;
                let phrases = self.tiny.phrases(language);
                let revoked = self.tiny.revocation();
                let mut decoder = ParakeetDecoder::new(handle, partials, revoked);
                let mut lid = SharedLid { lock };
                stream(&mut decoder, &mut lid, phrases);
                Ok(())
            }
        }
    }

    fn speech(&mut self) -> Option<Box<dyn crate::tinyasr::splitter::Speech>> {
        self.tiny.speech()
    }

    fn language_lock(&mut self) -> Result<Option<Arc<dyn LanguageLock>>, &'static str> {
        self.tiny.language_lock()
    }

    fn phrases(&mut self, language: &str) -> Vec<String> {
        self.tiny.phrases(language)
    }

    fn revocation(&mut self) -> Arc<AtomicBool> {
        self.tiny.revocation()
    }
}

/// Adapts Parakeet's full-text partials into the append-only TinyASR event
/// stream. Committed text only ever grows; a non-monotonic confirmation is
/// ignored and the final `Replace` carries the exact stretch text.
struct ParakeetDecoder {
    handle: Box<dyn ParakeetStream>,
    partials: Receiver<ParakeetChunk>,
    committed: String,
    /// Shared TinyASR unload token: read-only, never written here.
    revoked: Arc<AtomicBool>,
    /// This decoder's own failure token, so a Parakeet error never poisons
    /// every later TinyASR live session.
    failed: Arc<AtomicBool>,
    finished: bool,
}

impl ParakeetDecoder {
    fn new(
        handle: Box<dyn ParakeetStream>,
        partials: Receiver<ParakeetChunk>,
        revoked: Arc<AtomicBool>,
    ) -> Self {
        Self {
            handle,
            partials,
            committed: String::new(),
            revoked,
            failed: Arc::new(AtomicBool::new(false)),
            finished: false,
        }
    }

    fn drain(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        while let Ok(chunk) = self.partials.try_recv() {
            if let Some(event) = apply_chunk(&mut self.committed, chunk) {
                events.push(event);
            }
        }
        events
    }
}

impl Decoder for ParakeetDecoder {
    fn push(&mut self, audio: &[f32]) -> Vec<Event> {
        if self.revoked() {
            return Vec::new();
        }
        if self.handle.push(audio).is_err() {
            self.failed.store(true, Ordering::SeqCst);
            return Vec::new();
        }
        self.drain()
    }

    fn finish(&mut self) -> Vec<Event> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        let result = self.handle.finish();
        let mut events = self.drain();
        match result {
            Ok(text) => events.extend(finish_events(&mut self.committed, &text)),
            Err(_) => self.failed.store(true, Ordering::SeqCst),
        }
        events
    }

    fn revoked(&self) -> bool {
        self.failed.load(Ordering::SeqCst) || self.revoked.load(Ordering::SeqCst)
    }

    fn revocation(&self) -> Arc<AtomicBool> {
        self.revoked.clone()
    }
}

impl Drop for ParakeetDecoder {
    fn drop(&mut self) {
        if !self.finished {
            self.handle.cancel();
        }
    }
}

pub(super) fn apply_chunk(committed: &mut String, chunk: ParakeetChunk) -> Option<Event> {
    match chunk {
        ParakeetChunk::Committed(text) => commit_event(committed, text.trim()),
        ParakeetChunk::TentativeTail(tail) => Some(tail_event(&tail)),
        #[cfg(test)]
        ParakeetChunk::TentativeCumulative(text) => {
            let text = text.trim();
            let tail = if committed.is_empty() {
                text
            } else {
                text.strip_prefix(committed.trim()).unwrap_or("")
            };
            Some(tail_event(tail))
        }
    }
}

fn tail_event(tail: &str) -> Event {
    let tail = tail.trim_end();
    if tail.trim().is_empty() {
        return Event::Partial {
            open: Vec::new(),
            tail: Vec::new(),
        };
    }
    Event::Partial {
        open: vec![Word {
            text: tail.trim_start().to_owned(),
            start: 0.0,
            end: 0.0,
            join: !tail.starts_with(char::is_whitespace),
        }],
        tail: Vec::new(),
    }
}

fn commit_event(committed: &mut String, next: &str) -> Option<Event> {
    if next.is_empty() || next == committed.as_str() {
        return None;
    }
    if !committed.is_empty() && !next.starts_with(committed.as_str()) {
        return None;
    }
    let rest = &next[committed.len()..];
    *committed = next.to_owned();
    if rest.trim().is_empty() {
        return None;
    }
    Some(Event::Commit(vec![Word {
        text: rest.trim_start().to_owned(),
        start: 0.0,
        end: 0.0,
        join: !rest.starts_with(char::is_whitespace),
    }]))
}

fn finish_events(committed: &mut String, text: &str) -> Vec<Event> {
    let text = text.trim();
    if text.is_empty() {
        return Vec::new();
    }
    let mut events = Vec::new();
    if let Some(event) = commit_event(committed, text) {
        events.push(event);
    }
    events.push(Event::Replace(words(text)));
    events
}

fn words(text: &str) -> Vec<Word> {
    text.split_whitespace()
        .map(|text| Word {
            text: text.to_owned(),
            start: 0.0,
            end: 0.0,
            join: false,
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn open_cross<T, P>(
    finals: &Finals,
    session_id: u64,
    requested: &str,
    plan: AudioRoutingPlan,
    tiny: T,
    parakeet: P,
    format: (u32, u16),
    emit: Emit,
    language: LanguageEmit,
    abandoned: impl Fn(u64) -> bool,
) -> Option<LiveSink>
where
    T: Recognizer,
    P: ParakeetStreams + 'static,
{
    let recognizer = CrossRecognizer {
        tiny,
        parakeet,
        plan,
    };
    open_with(
        finals, session_id, requested, recognizer, format, emit, language, abandoned,
    )
}
