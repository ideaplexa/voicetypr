//! Windows ONNX Parakeet live preview: a best-effort decode-ahead beside the
//! recording. It only ever uses an already loaded model on a free engine, and
//! gives both up as soon as the take stops, a dictation waits or the app exits.
//! The final text always comes from the complete-WAV decode.

mod planner;

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, PoisonError};
use std::time::Instant;

use crate::audio::resampler::StreamingResampler;
use crate::audio::stream_tap::{StreamTapFinal, StreamTapSink};
use crate::parakeet::onnx::slot::{decode_preview, Model, Output, Slot};
use crate::transcription::engine_priority::EnginePriority;
use crate::transcription::stream::TranscriptionStreamEvent;
use planner::{Partial, Planner, SAMPLE_RATE};

/// One best-effort pass over a window.
pub(crate) trait PreviewEngine: Send + 'static {
    /// `None` to skip: nothing loaded, engine busy, or stopped.
    fn decode(&mut self, samples: &[f32], stopped: &(dyn Fn() -> bool + Sync)) -> Option<Output>;
}

pub(crate) use planner::Partial as StreamPartial;

/// The bounded sliding-window planner used by the Windows ONNX preview and
/// the cross-engine Parakeet stream adapter. Windows stay bounded to
/// `MAX_WINDOW`; committed words only advance once three passes agree.
pub(crate) struct StreamPlanner(Planner);

impl StreamPlanner {
    pub(crate) fn new() -> Self {
        Self(Planner::default())
    }
    pub(crate) fn push(&mut self, samples: &[f32]) {
        self.0.push(samples);
    }
    pub(crate) fn due(&self) -> bool {
        self.0.due()
    }
    pub(crate) fn window(&self) -> &[f32] {
        self.0.window()
    }
    pub(crate) fn skipped(&mut self) {
        self.0.skipped();
    }
    pub(crate) fn rest_after(&mut self, cost: std::time::Duration) {
        self.0.rest_after(cost);
    }
    pub(crate) fn apply(&mut self, output: &Output) -> Option<StreamPartial> {
        self.0.apply(output)
    }
}

/// A pass on the loaded slot, only while nothing else wants the engine. Lock
/// order matches the final decode: engine, then load gate; the gate covers
/// admission only.
pub(crate) fn decode_on_free_engine<M: Model>(
    engine: &EnginePriority,
    gate: &tokio::sync::Mutex<()>,
    slot: &Slot<M>,
    serves: impl Fn(&Path) -> bool,
    samples: &[f32],
    stopped: &(dyn Fn() -> bool + Sync),
) -> Option<Output> {
    if stopped() {
        return None;
    }
    let _turn = engine.try_acquire_preview()?;
    let admitted = {
        let _gate = gate.try_lock().ok()?;
        slot.admit_preview(serves)?
    };
    decode_preview(&admitted, samples, &|| {
        stopped() || engine.dictation_pending()
    })
}

type Emit = Arc<dyn Fn(TranscriptionStreamEvent) + Send + Sync>;

/// The recorder tap's end of the preview. Every way of ending it trips the
/// stop flag and closes publication without waiting for a decode.
pub(crate) struct PreviewSink {
    frames: mpsc::Sender<Vec<i16>>,
    stopped: Arc<AtomicBool>,
    closed: Arc<Mutex<bool>>,
    revision: Arc<AtomicU64>,
    session_id: u64,
    emit: Emit,
}

impl PreviewSink {
    /// No partial is published once this returns: publication holds `closed`
    /// while it emits.
    fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        *self.closed.lock().unwrap_or_else(PoisonError::into_inner) = true;
    }
}

impl StreamTapSink for PreviewSink {
    fn send_frame(&mut self, samples: &[i16]) {
        let _ = self.frames.send(samples.to_vec());
    }

    fn finalize(&mut self, _dropped_frames: u64) -> Option<StreamTapFinal> {
        self.stop();
        None
    }

    fn cancel(&mut self) {
        self.stop();
        (self.emit)(TranscriptionStreamEvent::Cancelled {
            session_id: self.session_id,
            revision: self.revision.fetch_add(1, Ordering::SeqCst) + 1,
        });
    }
}

impl Drop for PreviewSink {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Starts the preview worker; never blocks the caller.
pub(crate) fn open(
    session_id: u64,
    engine: impl PreviewEngine,
    sample_rate: u32,
    channels: u16,
    emit: Emit,
) -> Option<PreviewSink> {
    open_with(session_id, engine, sample_rate, channels, emit, || {})
}

/// [`open`] with a hook the worker runs between settling a hypothesis and
/// publishing it, so a test can stop the take exactly there.
fn open_with(
    session_id: u64,
    engine: impl PreviewEngine,
    sample_rate: u32,
    channels: u16,
    emit: Emit,
    before_publish: impl Fn() + Send + 'static,
) -> Option<PreviewSink> {
    let (frames, received) = mpsc::channel();
    let stopped = Arc::new(AtomicBool::new(false));
    let closed = Arc::new(Mutex::new(false));
    let revision = Arc::new(AtomicU64::new(0));
    let worker = Worker {
        stopped: stopped.clone(),
        closed: closed.clone(),
        revision: revision.clone(),
        session_id,
        emit: emit.clone(),
    };
    std::thread::Builder::new()
        .name("parakeet-preview".into())
        .spawn(move || worker.run(received, engine, sample_rate, channels, before_publish))
        .ok()?;
    emit(TranscriptionStreamEvent::Started {
        session_id,
        engine: "parakeet".to_string(),
        revision: 0,
    });
    Some(PreviewSink {
        frames,
        stopped,
        closed,
        revision,
        session_id,
        emit,
    })
}

struct Worker {
    stopped: Arc<AtomicBool>,
    closed: Arc<Mutex<bool>>,
    revision: Arc<AtomicU64>,
    session_id: u64,
    emit: Emit,
}

impl Worker {
    fn run(
        self,
        frames: mpsc::Receiver<Vec<i16>>,
        mut engine: impl PreviewEngine,
        sample_rate: u32,
        channels: u16,
        before_publish: impl Fn(),
    ) {
        let mut resampler = None;
        if sample_rate as usize != SAMPLE_RATE {
            match StreamingResampler::new(sample_rate as usize) {
                Ok(created) => resampler = Some(created),
                Err(error) => {
                    log::warn!("Parakeet preview resampler unavailable: {error}");
                    return;
                }
            }
        }
        let mut planner = Planner::default();
        let stopped = || self.stopped.load(Ordering::SeqCst);
        while let Ok(frame) = frames.recv() {
            // Take everything queued during the last pass before deciding.
            for frame in std::iter::once(frame).chain(frames.try_iter()) {
                planner.push(&crate::whisper::decode_stream::to_target_mono_f32(
                    &frame,
                    channels,
                    &mut resampler,
                ));
            }
            if stopped() {
                return;
            }
            if !planner.due() {
                continue;
            }
            let started = Instant::now();
            let output = engine.decode(planner.window(), &stopped);
            if stopped() {
                return;
            }
            let Some(output) = output else {
                planner.skipped();
                continue;
            };
            planner.rest_after(started.elapsed());
            if let Some(partial) = planner.apply(&output) {
                before_publish();
                self.send(partial);
            }
        }
    }

    fn send(&self, partial: Partial) {
        let closed = self.closed.lock().unwrap_or_else(PoisonError::into_inner);
        if *closed {
            return;
        }
        (self.emit)(TranscriptionStreamEvent::Partial {
            session_id: self.session_id,
            revision: self.revision.fetch_add(1, Ordering::SeqCst) + 1,
            committed: partial.committed,
            tentative: partial.tentative,
        });
    }
}

#[cfg(test)]
#[path = "live_preview/tests.rs"]
mod tests;
