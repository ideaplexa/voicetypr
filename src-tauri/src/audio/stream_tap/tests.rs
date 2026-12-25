use super::*;
use crate::commands::audio::begin_recording_generation;
use std::sync::atomic::AtomicUsize;
use std::thread;

fn not_cancelled() -> Arc<dyn Fn() -> bool + Send + Sync> {
    Arc::new(|| false)
}

#[test]
fn blocking_sink_factory_starts_only_after_play_and_does_not_block_it() {
    let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let generation = begin_recording_generation();
    let played = Arc::new(AtomicBool::new(false));
    let release_factory = Arc::new(AtomicBool::new(false));
    let (entered_tx, entered_rx) = mpsc::channel();
    let played_in_factory = played.clone();
    let release_in_factory = release_factory.clone();
    let factory: StreamTapSinkFactory = Arc::new(move |_, _| {
        assert!(played_in_factory.load(Ordering::SeqCst));
        let _ = entered_tx.send(());
        while !release_in_factory.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(1));
        }
        None
    });
    let (play_tx, play_rx) = mpsc::channel();
    let handle = maybe_spawn_noop_worker_after_play(
        true,
        generation,
        4,
        not_cancelled(),
        Some(factory),
        16_000,
        1,
        play_rx,
    )
    .unwrap();
    assert!(entered_rx.try_recv().is_err());
    played.store(true, Ordering::SeqCst);
    play_tx.send(()).unwrap();
    entered_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    // The factory is still blocked here, yet the simulated play completed.
    assert!(played.load(Ordering::SeqCst));
    release_factory.store(true, Ordering::SeqCst);
    let (_, finalizer) = handle.into_rt();
    finalizer.finalize().join().unwrap();
}

struct CountingSink {
    finalized: Arc<AtomicUsize>,
    cancelled: Arc<AtomicUsize>,
}

impl StreamTapSink for CountingSink {
    fn send_frame(&mut self, _samples: &[i16]) {}

    fn finalize(&mut self, _dropped_frames: u64) -> Option<StreamTapFinal> {
        self.finalized.fetch_add(1, Ordering::SeqCst);
        Some(StreamTapFinal::Text(String::new()))
    }

    fn cancel(&mut self) {
        self.cancelled.fetch_add(1, Ordering::SeqCst);
    }
}

fn counting_sink() -> (Box<dyn StreamTapSink>, Arc<AtomicUsize>, Arc<AtomicUsize>) {
    let finalized = Arc::new(AtomicUsize::new(0));
    let cancelled = Arc::new(AtomicUsize::new(0));
    (
        Box::new(CountingSink {
            finalized: finalized.clone(),
            cancelled: cancelled.clone(),
        }),
        finalized,
        cancelled,
    )
}

fn test_context(
    rx: Receiver<StreamTapMsg>,
    pool_tx: SyncSender<Vec<i16>>,
    dropped: Arc<AtomicU64>,
    finalize_flag: Arc<AtomicBool>,
    generation: u64,
) -> NoopWorkerContext {
    NoopWorkerContext {
        rx,
        pool_tx,
        dropped,
        finalize_flag,
        generation,
        cancelled: not_cancelled(),
        sink: None,
        log_summary: false,
    }
}

#[test]
fn fifo_ordering_frames_before_finalize() {
    let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let generation = begin_recording_generation();
    let (tx, rx) = mpsc::sync_channel(STREAM_QUEUE_CAPACITY);
    let (pool_tx, _pool_rx) = mpsc::sync_channel(STREAM_RECYCLE_CAPACITY);
    let dropped = Arc::new(AtomicU64::new(0));
    let finalize_flag = Arc::new(AtomicBool::new(false));

    tx.try_send(StreamTapMsg::Frame(vec![1, 2])).unwrap();
    tx.try_send(StreamTapMsg::Frame(vec![3])).unwrap();
    tx.try_send(StreamTapMsg::Frame(vec![4, 5, 6])).unwrap();
    finalize_flag.store(true, Ordering::SeqCst);
    tx.try_send(StreamTapMsg::Finalize).unwrap();
    drop(tx);

    let mut observed = Vec::new();
    let summary = run_noop_worker_observed(
        test_context(rx, pool_tx, dropped, finalize_flag, generation),
        |frame| observed.push(frame.to_vec()),
    );

    assert_eq!(observed, vec![vec![1, 2], vec![3], vec![4, 5, 6]]);
    assert_eq!(summary.frames, 3);
    assert_eq!(summary.samples, 6);
}

#[test]
fn queue_overflow_drops_never_block() {
    let (tx, _rx) = mpsc::sync_channel(STREAM_QUEUE_CAPACITY);
    let (pool_tx, pool_rx) = mpsc::sync_channel(STREAM_RECYCLE_CAPACITY);
    let (writer_tx, writer_rx) = mpsc::sync_channel::<Vec<i16>>(1);
    let dropped = Arc::new(AtomicU64::new(0));
    for _ in 0..STREAM_RECYCLE_CAPACITY {
        pool_tx.send(Vec::with_capacity(8)).unwrap();
    }
    for _ in 0..STREAM_QUEUE_CAPACITY {
        tx.try_send(StreamTapMsg::Frame(Vec::new())).unwrap();
    }
    writer_tx.try_send(vec![9, 9, 9]).unwrap();
    let tap = StreamTapRt {
        tx,
        pool_rx,
        pool_tx,
        dropped,
    };

    enqueue_frame_rt(&tap, &[1, 2, 3]);

    assert_eq!(tap.dropped(), 1);
    assert_eq!(writer_rx.try_recv().unwrap(), vec![9, 9, 9]);
}

#[test]
fn cancel_drains_and_discards_without_content_summary() {
    let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let generation = begin_recording_generation();
    let (tx, rx) = mpsc::sync_channel(STREAM_QUEUE_CAPACITY);
    let (pool_tx, _pool_rx) = mpsc::sync_channel(STREAM_RECYCLE_CAPACITY);
    let dropped = Arc::new(AtomicU64::new(0));
    let finalize_flag = Arc::new(AtomicBool::new(false));

    tx.try_send(StreamTapMsg::Frame(vec![1, 2, 3])).unwrap();
    tx.try_send(StreamTapMsg::Cancel).unwrap();
    drop(tx);

    let summary = run_noop_worker_observed(
        test_context(rx, pool_tx, dropped, finalize_flag, generation),
        |_| {},
    );

    assert!(summary.cancelled);
    assert_eq!(summary.frames, 0);
    assert_eq!(summary.samples, 0);
}

#[test]
fn pool_recycle_round_trip_and_exhaustion_drops_without_allocating() {
    let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let generation = begin_recording_generation();
    let handle = spawn_noop_worker(generation, 4, not_cancelled(), None);
    let (rt, finalizer) = handle.into_rt();

    enqueue_frame_rt(&rt, &[1, 2, 3, 4]);
    let worker = finalizer.finalize();
    let summary = worker.join().unwrap();

    assert_eq!(summary.frames, 1);
    assert_eq!(summary.samples, 4);
    assert_eq!(rt.pool_rx.try_iter().count(), STREAM_RECYCLE_CAPACITY);

    let (tx, _rx) = mpsc::sync_channel(STREAM_QUEUE_CAPACITY);
    let (pool_tx, pool_rx) = mpsc::sync_channel(STREAM_RECYCLE_CAPACITY);
    let dropped = Arc::new(AtomicU64::new(0));
    let exhausted = StreamTapRt {
        tx,
        pool_rx,
        pool_tx,
        dropped,
    };
    enqueue_frame_rt(&exhausted, &[1]);
    assert_eq!(exhausted.dropped(), 1);
}

#[test]
fn flag_off_is_inert_and_spawns_no_worker() {
    assert!(maybe_spawn_noop_worker(false, 0, 4, not_cancelled(), None).is_none());
}

#[test]
fn stale_generation_discards_frames() {
    let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let stale_generation = begin_recording_generation();
    let _new_generation = begin_recording_generation();
    let (tx, rx) = mpsc::sync_channel(STREAM_QUEUE_CAPACITY);
    let (pool_tx, _pool_rx) = mpsc::sync_channel(STREAM_RECYCLE_CAPACITY);
    let dropped = Arc::new(AtomicU64::new(0));
    let finalize_flag = Arc::new(AtomicBool::new(true));

    tx.try_send(StreamTapMsg::Frame(vec![1, 2, 3])).unwrap();
    tx.try_send(StreamTapMsg::Finalize).unwrap();
    drop(tx);

    let summary = run_noop_worker_observed(
        test_context(rx, pool_tx, dropped, finalize_flag, stale_generation),
        |_| {},
    );

    assert!(summary.stale);
    assert_eq!(summary.frames, 0);
    assert_eq!(summary.samples, 0);
}

#[test]
fn cancelled_finalize_cancels_sink_instead_of_abandoning_session() {
    let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let generation = begin_recording_generation();
    let (tx, rx) = mpsc::sync_channel(STREAM_QUEUE_CAPACITY);
    let (pool_tx, _pool_rx) = mpsc::sync_channel(STREAM_RECYCLE_CAPACITY);
    let dropped = Arc::new(AtomicU64::new(0));
    let finalize_flag = Arc::new(AtomicBool::new(true));
    let (sink, finalized, cancelled) = counting_sink();

    tx.try_send(StreamTapMsg::Finalize).unwrap();
    drop(tx);

    let context = NoopWorkerContext {
        rx,
        pool_tx,
        dropped,
        finalize_flag,
        generation,
        cancelled: Arc::new(|| true),
        sink: Some(sink),
        log_summary: false,
    };
    let summary = run_noop_worker_observed(context, |_| {});

    assert!(summary.cancelled);
    assert_eq!(cancelled.load(Ordering::SeqCst), 1);
    assert_eq!(finalized.load(Ordering::SeqCst), 0);
}

#[test]
fn disconnected_without_finalize_cancels_sink() {
    let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let generation = begin_recording_generation();
    let (tx, rx) = mpsc::sync_channel(STREAM_QUEUE_CAPACITY);
    let (pool_tx, _pool_rx) = mpsc::sync_channel(STREAM_RECYCLE_CAPACITY);
    let dropped = Arc::new(AtomicU64::new(0));
    let finalize_flag = Arc::new(AtomicBool::new(false));
    let (sink, finalized, cancelled) = counting_sink();
    drop(tx);

    let context = NoopWorkerContext {
        rx,
        pool_tx,
        dropped,
        finalize_flag,
        generation,
        cancelled: not_cancelled(),
        sink: Some(sink),
        log_summary: false,
    };
    let summary = run_noop_worker_observed(context, |_| {});

    assert!(!summary.cancelled);
    assert_eq!(cancelled.load(Ordering::SeqCst), 1);
    assert_eq!(finalized.load(Ordering::SeqCst), 0);
}

#[derive(Clone, Default)]
struct TeeProbe {
    dropped: Arc<AtomicU64>,
    frames: Arc<AtomicUsize>,
    samples: Arc<AtomicUsize>,
    finalized: Arc<AtomicUsize>,
    cancelled: Arc<AtomicUsize>,
}

struct TeeProbeSink {
    probe: TeeProbe,
    final_text: Option<String>,
}

impl StreamTapSink for TeeProbeSink {
    fn send_frame(&mut self, samples: &[i16]) {
        self.probe.frames.fetch_add(1, Ordering::SeqCst);
        self.probe
            .samples
            .fetch_add(samples.len(), Ordering::SeqCst);
    }

    fn finalize(&mut self, dropped_frames: u64) -> Option<StreamTapFinal> {
        self.probe.dropped.store(dropped_frames, Ordering::SeqCst);
        self.probe.finalized.fetch_add(1, Ordering::SeqCst);
        self.final_text.clone().map(StreamTapFinal::Text)
    }

    fn cancel(&mut self) {
        self.probe.cancelled.fetch_add(1, Ordering::SeqCst);
    }
}

fn tee_probe_factory(final_text: Option<&'static str>) -> (StreamTapSinkFactory, TeeProbe) {
    let probe = TeeProbe::default();
    let probe_in_factory = probe.clone();
    (
        Arc::new(move |_, _| {
            Some(Box::new(TeeProbeSink {
                probe: probe_in_factory.clone(),
                final_text: final_text.map(str::to_string),
            }) as Box<dyn StreamTapSink>)
        }),
        probe,
    )
}

#[test]
fn tee_fans_frames_out_and_returns_first_final_text() {
    let (first_factory, first) = tee_probe_factory(Some("first"));
    let (second_factory, second) = tee_probe_factory(Some("second"));
    let factory = tee(Some(first_factory), Some(second_factory)).unwrap();
    let mut sink = factory(16_000, 1).unwrap();

    sink.send_frame(&[1, 2, 3]);
    assert!(matches!(sink.finalize(2), Some(StreamTapFinal::Text(text)) if text == "first"));
    sink.cancel();

    for probe in [first, second] {
        assert_eq!(probe.dropped.load(Ordering::SeqCst), 2);
        assert_eq!(probe.frames.load(Ordering::SeqCst), 1);
        assert_eq!(probe.samples.load(Ordering::SeqCst), 3);
        assert_eq!(probe.finalized.load(Ordering::SeqCst), 1);
        assert_eq!(probe.cancelled.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn tee_returns_whichever_factory_exists() {
    let (first_factory, _) = tee_probe_factory(None);
    let (second_factory, _) = tee_probe_factory(None);

    assert!(tee(None, None).is_none());
    assert!(tee(Some(first_factory), None).is_some());
    assert!(tee(None, Some(second_factory)).is_some());
}

#[test]
fn disconnected_after_finalize_flag_finalizes_sink() {
    let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let generation = begin_recording_generation();
    let (tx, rx) = mpsc::sync_channel(STREAM_QUEUE_CAPACITY);
    let (pool_tx, _pool_rx) = mpsc::sync_channel(STREAM_RECYCLE_CAPACITY);
    let dropped = Arc::new(AtomicU64::new(0));
    let finalize_flag = Arc::new(AtomicBool::new(true));
    let (sink, finalized, cancelled) = counting_sink();
    drop(tx);

    let context = NoopWorkerContext {
        rx,
        pool_tx,
        dropped,
        finalize_flag,
        generation,
        cancelled: not_cancelled(),
        sink: Some(sink),
        log_summary: false,
    };
    let summary = run_noop_worker_observed(context, |_| {});

    assert!(!summary.cancelled);
    assert_eq!(finalized.load(Ordering::SeqCst), 1);
    assert_eq!(cancelled.load(Ordering::SeqCst), 0);
}
