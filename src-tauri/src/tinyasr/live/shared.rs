use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};

use crate::audio::stream_tap::{StreamTapFinal, StreamTapSink};
use crate::transcription::stream::TranscriptionStreamEvent;

use super::{Emit, Msg, MAX_BEHIND};

/// What the recorder's sink and the worker share.
pub(super) struct Shared {
    pub(super) session_id: u64,
    /// Ends the work. The finals registry trips it too, when nobody waits for the text.
    pub(super) stop: Arc<AtomicBool>,
    /// Ends the preview only. Held while publishing, so none follows a stop.
    pub(super) closed: Mutex<bool>,
    pub(super) revision: AtomicU64,
    /// At least one partial was sent to the pill, so abandonment must clear it.
    pub(super) published: AtomicBool,
    /// A sentence is final. Until one is, finishing decodes the whole take once
    /// more: the batch decode does the same work and starts sooner.
    pub(super) settled: AtomicBool,
    /// Messages sent and not yet taken by the worker.
    pub(super) queued: AtomicUsize,
    pub(super) emit: Emit,
}

impl Shared {
    pub(super) fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    fn close(&self) {
        *self.closed.lock().unwrap_or_else(PoisonError::into_inner) = true;
    }

    fn next_revision(&self) -> u64 {
        self.revision.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub(super) fn publish(&self, committed: &str, tentative: &str) {
        let closed = self.closed.lock().unwrap_or_else(PoisonError::into_inner);
        if *closed || self.stopped() {
            return;
        }
        self.published.store(true, Ordering::SeqCst);
        (self.emit)(TranscriptionStreamEvent::Partial {
            session_id: self.session_id,
            revision: self.next_revision(),
            committed: committed.to_owned(),
            tentative: tentative.to_owned(),
        });
    }

    fn close_and_cancel(&self, only_if_published: bool) {
        let mut closed = self.closed.lock().unwrap_or_else(PoisonError::into_inner);
        if *closed {
            return;
        }
        *closed = true;
        if !only_if_published || self.published.swap(false, Ordering::SeqCst) {
            (self.emit)(TranscriptionStreamEvent::Cancelled {
                session_id: self.session_id,
                revision: self.next_revision(),
            });
        }
    }

    pub(super) fn failed(&self, reason: &'static str) {
        log::warn!("TinyASR live session ended, the recording decides: {reason}");
        crate::commands::dictation_telemetry::preview_stream_failed(self.session_id);
        self.close_and_cancel(true);
    }
}

/// The recorder tap's end: it only copies and queues, and never waits.
pub(crate) struct LiveSink {
    pub(super) audio: Option<SyncSender<Msg>>,
    pub(super) pending: Vec<i16>,
    pub(super) message: usize,
    pub(super) shared: Arc<Shared>,
}

impl LiveSink {
    /// The session can no longer hear the whole recording.
    fn give_up(&mut self, reason: &'static str) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.audio = None;
        self.shared.failed(reason);
    }

    pub(super) fn end(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.close();
        self.audio = None;
    }

    fn send(&mut self, msg: Msg) {
        let Some(audio) = &self.audio else { return };
        self.shared.queued.fetch_add(1, Ordering::SeqCst);
        match audio.try_send(msg) {
            Ok(()) => {}
            Err(mpsc::TrySendError::Full(_)) => self.give_up("too far behind the recording"),
            // The worker ended by itself and has said why.
            Err(mpsc::TrySendError::Disconnected(_)) => self.end(),
        }
    }
}

impl StreamTapSink for LiveSink {
    fn send_frame(&mut self, samples: &[i16]) {
        if self.audio.is_none() {
            return;
        }
        self.pending.extend_from_slice(samples);
        if self.pending.len() >= self.message {
            let next = Vec::with_capacity(self.pending.capacity());
            let audio = std::mem::replace(&mut self.pending, next);
            self.send(Msg::Audio(audio));
        }
    }

    /// The text goes to [`FINALS`], so the tap never waits for a decode.
    fn finalize(&mut self, dropped_frames: u64) -> Option<StreamTapFinal> {
        self.shared.close();
        // Already over: the worker has ended or given up.
        self.audio.as_ref()?;
        if dropped_frames > 0 {
            self.give_up("the recorder dropped audio");
        } else if self.shared.queued.load(Ordering::SeqCst) > MAX_BEHIND {
            self.give_up("too far behind at the stop");
        } else if !self.shared.settled.load(Ordering::SeqCst) {
            self.end();
        } else {
            let rest = std::mem::take(&mut self.pending);
            if !rest.is_empty() {
                self.send(Msg::Audio(rest));
            }
            self.send(Msg::Finish);
            self.audio = None;
        }
        None
    }

    fn cancel(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.audio = None;
        self.shared.close_and_cancel(false);
    }
}

impl Drop for LiveSink {
    fn drop(&mut self) {
        // Still open: the recorder went away without an end.
        if self.audio.is_some() {
            self.end();
        }
    }
}
