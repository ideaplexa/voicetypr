use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError, TrySendError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::audio::worker::{spawn_worker, Worker};
use crate::transcription::stream::StreamSessionGate;
use crate::utils::logger::log_performance;

pub const STREAM_QUEUE_CAPACITY: usize = 64;
pub const STREAM_POOL_SLACK: usize = 4;
pub const STREAM_RECYCLE_CAPACITY: usize = STREAM_QUEUE_CAPACITY + STREAM_POOL_SLACK;
pub const STREAM_POOL_MAX_BYTES: usize = 1024 * 1024;
const STREAM_POOL_MIN_QUEUE: usize = 4;

/// Derive bounded `(queue_capacity, recycle_capacity)` for the streaming tap
/// pool so large host buffer capacities never trigger tens of MiB of per-start
/// allocation while maintaining exact conservation (`recycle == queue + slack`).
pub(crate) fn stream_pool_capacities(chunk_capacity: usize) -> (usize, usize) {
    let bytes_per_chunk = chunk_capacity
        .max(1)
        .saturating_mul(std::mem::size_of::<i16>());
    let total_chunks = (STREAM_POOL_MAX_BYTES / bytes_per_chunk).clamp(
        STREAM_POOL_MIN_QUEUE + STREAM_POOL_SLACK,
        STREAM_RECYCLE_CAPACITY,
    );
    let queue_capacity = total_chunks.saturating_sub(STREAM_POOL_SLACK).max(1);
    (queue_capacity, queue_capacity + STREAM_POOL_SLACK)
}

#[derive(Debug)]
pub enum StreamTapMsg {
    Frame(Vec<i16>),
    Finalize,
    #[allow(dead_code)] // Future streaming cancel wiring slice will construct this.
    Cancel,
}

pub struct StreamTapRt {
    tx: SyncSender<StreamTapMsg>,
    pool_rx: Receiver<Vec<i16>>,
    pool_tx: SyncSender<Vec<i16>>,
    dropped: Arc<AtomicU64>,
}

/// Preview completion is separate from the text returned by realtime providers.
/// Dropping the task detaches it; the tap worker never waits for a sidecar decode.
pub enum StreamTapFinal {
    Text(String),
    Parakeet(tauri::async_runtime::JoinHandle<crate::parakeet::sidecar::ParakeetStreamFinalReport>),
}

pub trait StreamTapSink: Send {
    fn send_frame(&mut self, samples: &[i16]);
    /// `dropped_frames` is the tap's RT-side drop count for this recording (pool
    /// exhaustion / full queue). Preview-only sinks may ignore it; a sink whose
    /// final text is result-AUTHORITATIVE (Soniox, plan 043b) must treat any drop
    /// as authority-invalidating — the stream saw incomplete audio, so the
    /// complete-WAV fallback path owns the pasted result.
    fn finalize(&mut self, dropped_frames: u64) -> Option<StreamTapFinal>;
    fn cancel(&mut self);
}

pub type StreamTapSinkFactory =
    Arc<dyn Fn(u32, u16) -> Option<Box<dyn StreamTapSink>> + Send + Sync>;

/// Both sinks get every frame; the first sink supplies the tap's final result.
#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
pub fn tee(
    first: Option<StreamTapSinkFactory>,
    second: Option<StreamTapSinkFactory>,
) -> Option<StreamTapSinkFactory> {
    match (first, second) {
        (Some(first), Some(second)) => Some(Arc::new(move |sample_rate, channels| {
            match (first(sample_rate, channels), second(sample_rate, channels)) {
                (Some(a), Some(b)) => Some(Box::new(TeeSink(a, b)) as Box<dyn StreamTapSink>),
                (a, b) => a.or(b),
            }
        })),
        (first, second) => first.or(second),
    }
}

#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
struct TeeSink(Box<dyn StreamTapSink>, Box<dyn StreamTapSink>);

#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
impl StreamTapSink for TeeSink {
    fn send_frame(&mut self, samples: &[i16]) {
        self.0.send_frame(samples);
        self.1.send_frame(samples);
    }

    fn finalize(&mut self, dropped_frames: u64) -> Option<StreamTapFinal> {
        let _ = self.1.finalize(dropped_frames);
        self.0.finalize(dropped_frames)
    }

    fn cancel(&mut self) {
        self.0.cancel();
        self.1.cancel();
    }
}

fn cancel_sink(sink: &mut Option<Box<dyn StreamTapSink>>) {
    if let Some(sink) = sink.as_mut() {
        sink.cancel();
    }
}

fn finalize_sink(sink: &mut Option<Box<dyn StreamTapSink>>, dropped_frames: u64) {
    if let Some(sink) = sink.as_mut() {
        match sink.finalize(dropped_frames) {
            // Cloud authority travels over the provider's own result channel.
            Some(StreamTapFinal::Text(text)) => drop(text),
            // Preview only until paired speech evaluation permits authority.
            Some(StreamTapFinal::Parakeet(report)) => drop(report),
            None => {}
        }
    }
}

impl StreamTapRt {
    #[allow(dead_code)] // Future streaming diagnostics slice will read this accessor.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

pub struct StreamTapHandle {
    rt: StreamTapRt,
    tx: SyncSender<StreamTapMsg>,
    finalize_flag: Arc<AtomicBool>,
    worker: Worker<StreamTapWorkerSummary>,
}

impl StreamTapHandle {
    pub fn into_rt(self) -> (StreamTapRt, StreamTapFinalizer) {
        (
            self.rt,
            StreamTapFinalizer {
                tx: self.tx,
                finalize_flag: self.finalize_flag,
                worker: self.worker,
            },
        )
    }
}

pub struct StreamTapFinalizer {
    tx: SyncSender<StreamTapMsg>,
    finalize_flag: Arc<AtomicBool>,
    worker: Worker<StreamTapWorkerSummary>,
}

impl StreamTapFinalizer {
    pub fn finalize(self) -> Worker<StreamTapWorkerSummary> {
        self.finalize_flag.store(true, Ordering::SeqCst);
        let _ = self.tx.try_send(StreamTapMsg::Finalize);
        drop(self.tx);
        self.worker
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamTapWorkerSummary {
    pub generation: u64,
    pub frames: u64,
    pub samples: u64,
    pub dropped: u64,
    pub cancelled: bool,
    pub stale: bool,
}

impl StreamTapWorkerSummary {
    fn metadata(&self) -> String {
        format!(
            "frames={} samples={} dropped={} generation={} cancelled={} stale={}",
            self.frames, self.samples, self.dropped, self.generation, self.cancelled, self.stale
        )
    }
}

#[cfg(test)]
pub fn spawn_noop_worker(
    generation: u64,
    chunk_capacity: usize,
    cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
    sink: Option<Box<dyn StreamTapSink>>,
) -> StreamTapHandle {
    spawn_noop_worker_with_factory(generation, chunk_capacity, cancelled, sink, None)
}

pub fn spawn_noop_worker_with_factory(
    generation: u64,
    chunk_capacity: usize,
    cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
    sink: Option<Box<dyn StreamTapSink>>,
    sink_after_play: Option<(StreamTapSinkFactory, u32, u16, Receiver<()>)>,
) -> StreamTapHandle {
    let (queue_capacity, recycle_capacity) = stream_pool_capacities(chunk_capacity);
    let (tx, rx) = mpsc::sync_channel::<StreamTapMsg>(queue_capacity);
    let (pool_tx, pool_rx) = mpsc::sync_channel::<Vec<i16>>(recycle_capacity);

    for _ in 0..recycle_capacity {
        let _ = pool_tx.send(Vec::with_capacity(chunk_capacity));
    }

    let dropped = Arc::new(AtomicU64::new(0));
    let finalize_flag = Arc::new(AtomicBool::new(false));
    let worker_dropped = dropped.clone();
    let worker_finalize_flag = finalize_flag.clone();
    let worker_pool_tx = pool_tx.clone();
    let worker_tx = tx.clone();
    let worker = spawn_worker(move |_| {
        let sink = if let Some((factory, sample_rate, channels, play_rx)) = sink_after_play {
            if play_rx.recv().is_err() {
                return StreamTapWorkerSummary {
                    generation,
                    frames: 0,
                    samples: 0,
                    dropped: 0,
                    cancelled: true,
                    stale: false,
                };
            }
            factory(sample_rate, channels)
        } else {
            sink
        };
        run_noop_worker(
            rx,
            worker_pool_tx,
            worker_dropped,
            worker_finalize_flag,
            generation,
            cancelled,
            sink,
        )
    });

    StreamTapHandle {
        rt: StreamTapRt {
            tx: worker_tx,
            pool_rx,
            pool_tx,
            dropped,
        },
        tx,
        finalize_flag,
        worker,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn maybe_spawn_noop_worker_after_play(
    enabled: bool,
    generation: u64,
    chunk_capacity: usize,
    cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
    sink_factory: Option<StreamTapSinkFactory>,
    sample_rate: u32,
    channels: u16,
    play_rx: Receiver<()>,
) -> Option<StreamTapHandle> {
    enabled.then(|| {
        spawn_noop_worker_with_factory(
            generation,
            chunk_capacity,
            cancelled,
            None,
            sink_factory.map(|factory| (factory, sample_rate, channels, play_rx)),
        )
    })
}

#[cfg(test)]
pub fn maybe_spawn_noop_worker(
    enabled: bool,
    generation: u64,
    chunk_capacity: usize,
    cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
    sink: Option<Box<dyn StreamTapSink>>,
) -> Option<StreamTapHandle> {
    enabled.then(|| spawn_noop_worker(generation, chunk_capacity, cancelled, sink))
}

pub fn enqueue_frame_rt(tap: &StreamTapRt, i16_samples: &[i16]) {
    let mut chunk = match tap.pool_rx.try_recv() {
        Ok(chunk) => chunk,
        Err(TryRecvError::Empty | TryRecvError::Disconnected) => {
            tap.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
    };

    chunk.clear();
    if i16_samples.len() > chunk.capacity() {
        tap.dropped.fetch_add(1, Ordering::Relaxed);
        let _ = tap.pool_tx.try_send(chunk);
        return;
    }

    chunk.extend_from_slice(i16_samples);
    match tap.tx.try_send(StreamTapMsg::Frame(chunk)) {
        Ok(()) => {}
        Err(TrySendError::Full(StreamTapMsg::Frame(mut chunk)))
        | Err(TrySendError::Disconnected(StreamTapMsg::Frame(mut chunk))) => {
            tap.dropped.fetch_add(1, Ordering::Relaxed);
            chunk.clear();
            let _ = tap.pool_tx.try_send(chunk);
        }
        Err(TrySendError::Full(StreamTapMsg::Finalize | StreamTapMsg::Cancel))
        | Err(TrySendError::Disconnected(StreamTapMsg::Finalize | StreamTapMsg::Cancel)) => {
            tap.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

pub fn run_noop_worker(
    rx: Receiver<StreamTapMsg>,
    pool_tx: SyncSender<Vec<i16>>,
    dropped: Arc<AtomicU64>,
    finalize_flag: Arc<AtomicBool>,
    generation: u64,
    cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
    sink: Option<Box<dyn StreamTapSink>>,
) -> StreamTapWorkerSummary {
    run_noop_worker_observed(
        NoopWorkerContext {
            rx,
            pool_tx,
            dropped,
            finalize_flag,
            generation,
            cancelled,
            sink,
            log_summary: true,
        },
        |_| {},
    )
}

struct NoopWorkerContext {
    rx: Receiver<StreamTapMsg>,
    pool_tx: SyncSender<Vec<i16>>,
    dropped: Arc<AtomicU64>,
    finalize_flag: Arc<AtomicBool>,
    generation: u64,
    cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
    sink: Option<Box<dyn StreamTapSink>>,
    log_summary: bool,
}

fn run_noop_worker_observed<F>(
    context: NoopWorkerContext,
    mut on_frame: F,
) -> StreamTapWorkerSummary
where
    F: FnMut(&[i16]),
{
    let NoopWorkerContext {
        rx,
        pool_tx,
        dropped,
        finalize_flag,
        generation,
        cancelled,
        mut sink,
        log_summary,
    } = context;

    let started = Instant::now();
    let mut gate = StreamSessionGate::new(generation);
    let mut frames = 0_u64;
    let mut samples = 0_u64;
    let mut cancelled_seen = false;
    let mut stale_seen = false;

    loop {
        let msg = match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(msg) => msg,
            Err(RecvTimeoutError::Disconnected) => {
                stale_seen |= crate::recording::take::abandoned(generation);
                cancelled_seen |= (cancelled)();
                if stale_seen || cancelled_seen || !finalize_flag.load(Ordering::SeqCst) {
                    cancel_sink(&mut sink);
                } else {
                    finalize_sink(&mut sink, dropped.load(Ordering::Relaxed));
                }
                break;
            }
            Err(RecvTimeoutError::Timeout) => {
                stale_seen |= crate::recording::take::abandoned(generation);
                let now_cancelled = (cancelled)();
                cancelled_seen |= now_cancelled;
                if stale_seen || now_cancelled {
                    cancel_sink(&mut sink);
                    break;
                }
                if finalize_flag.load(Ordering::SeqCst) {
                    finalize_sink(&mut sink, dropped.load(Ordering::Relaxed));
                    break;
                }
                continue;
            }
        };

        stale_seen |= crate::recording::take::abandoned(generation);
        if stale_seen || (cancelled)() {
            cancelled_seen |= (cancelled)();
            match msg {
                StreamTapMsg::Frame(mut chunk) => {
                    chunk.clear();
                    let _ = pool_tx.send(chunk);
                }
                StreamTapMsg::Finalize => {
                    cancel_sink(&mut sink);
                    break;
                }
                StreamTapMsg::Cancel => {
                    cancelled_seen = true;
                    cancel_sink(&mut sink);
                    break;
                }
            }
            continue;
        }

        match msg {
            StreamTapMsg::Frame(mut chunk) => {
                let event = crate::transcription::stream::TranscriptionStreamEvent::Partial {
                    session_id: generation,
                    revision: frames + 1,
                    committed: String::new(),
                    tentative: String::new(),
                };
                if matches!(
                    gate.admit(&event),
                    crate::transcription::stream::Admit::Accept
                ) {
                    on_frame(&chunk);
                    if let Some(sink) = sink.as_mut() {
                        sink.send_frame(&chunk);
                    }
                    frames += 1;
                    samples += chunk.len() as u64;
                }
                chunk.clear();
                let _ = pool_tx.send(chunk);
            }
            StreamTapMsg::Finalize => {
                finalize_sink(&mut sink, dropped.load(Ordering::Relaxed));
                break;
            }
            StreamTapMsg::Cancel => {
                cancelled_seen = true;
                cancel_sink(&mut sink);
                break;
            }
        }
    }

    let summary = StreamTapWorkerSummary {
        generation,
        frames: if cancelled_seen || stale_seen {
            0
        } else {
            frames
        },
        samples: if cancelled_seen || stale_seen {
            0
        } else {
            samples
        },
        dropped: dropped.load(Ordering::Relaxed),
        cancelled: cancelled_seen,
        stale: stale_seen,
    };

    if log_summary {
        log_performance(
            "STREAM_TAP",
            started.elapsed().as_millis() as u64,
            Some(&summary.metadata()),
        );
    }

    summary
}

#[cfg(test)]
mod tests;
