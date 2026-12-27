use std::sync::atomic::AtomicUsize;
use std::sync::Mutex;
use std::time::Duration;

use super::*;
use crate::parakeet::onnx::slot::Word;
use crate::transcription::engine_priority::EngineUse;
use crate::transcription::stream::{Admit, StreamSessionGate};

type Decode = Box<dyn FnMut(&[f32], &(dyn Fn() -> bool + Sync)) -> Result<Output, String> + Send>;

struct Scripted(Decode);

impl Model for Scripted {
    fn transcribe_chunk(&mut self, samples: &[f32]) -> Result<Output, String> {
        (self.0)(samples, &|| false)
    }

    fn transcribe_chunk_with_cancel(
        &mut self,
        samples: &[f32],
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<Output, String> {
        (self.0)(samples, cancelled)
    }
}

fn said(text: &str) -> Output {
    Output {
        text: text.into(),
        words: vec![Word {
            text: text.into(),
            start: 0.1,
            end: 0.4,
        }],
    }
}

/// A slot whose decodes block until cancelled, counting how many started.
fn endless_slot(started: Arc<AtomicUsize>) -> Slot<Scripted> {
    Slot::new(move |_| {
        let started = started.clone();
        Ok(Scripted(Box::new(move |_, cancelled| {
            started.fetch_add(1, Ordering::SeqCst);
            let began = Instant::now();
            while !cancelled() {
                assert!(began.elapsed() < Duration::from_secs(5), "never cancelled");
                std::thread::sleep(Duration::from_millis(1));
            }
            Err("Transcription cancelled".into())
        })))
    })
}

fn instant_slot() -> Slot<Scripted> {
    Slot::new(|_| Ok(Scripted(Box::new(|_, _| Ok(said("hi<unk> <unk>"))))))
}

async fn load<M: Model>(slot: &Slot<M>) {
    slot.load("v3".into(), Arc::new(AtomicBool::new(false)))
        .await
        .unwrap();
}

fn engine() -> &'static EnginePriority {
    Box::leak(Box::new(EnginePriority::new()))
}

fn pass<M: Model>(
    engine: &EnginePriority,
    gate: &tokio::sync::Mutex<()>,
    slot: &Slot<M>,
    stopped: &(dyn Fn() -> bool + Sync),
) -> Option<Output> {
    decode_on_free_engine(
        engine,
        gate,
        slot,
        |directory| directory == Path::new("v3"),
        &[0.1; SAMPLE_RATE],
        stopped,
    )
}

#[tokio::test]
async fn a_pass_skips_without_loading_when_the_model_or_engine_is_not_free() {
    let loads = Arc::new(AtomicUsize::new(0));
    let count = loads.clone();
    let slot = Slot::new(move |_| {
        count.fetch_add(1, Ordering::SeqCst);
        Ok(Scripted(Box::new(|_, _| Ok(said("hi")))))
    });
    let (engine, gate) = (engine(), tokio::sync::Mutex::new(()));
    let never = || false;

    assert_eq!(pass(engine, &gate, &slot, &never), None, "unloaded");
    assert_eq!(loads.load(Ordering::SeqCst), 0, "and nothing loads it");

    load(&slot).await;
    {
        let _held = engine.acquire(EngineUse::Dictation, || false).await;
        assert_eq!(pass(engine, &gate, &slot, &never), None, "engine busy");
    }
    {
        let _held = gate.lock().await;
        assert_eq!(pass(engine, &gate, &slot, &never), None, "gate busy");
    }
    assert_eq!(pass(engine, &gate, &slot, &|| true), None, "stopped");
    assert!(pass(engine, &gate, &slot, &never).is_some());

    slot.load("other".into(), Arc::new(AtomicBool::new(false)))
        .await
        .unwrap();
    assert_eq!(pass(engine, &gate, &slot, &never), None, "another model");

    slot.shutdown().await;
    assert_eq!(pass(engine, &gate, &slot, &never), None, "shut down");
}

#[tokio::test]
async fn preview_text_never_contains_unk() {
    let slot = instant_slot();
    load(&slot).await;
    let output = pass(engine(), &Default::default(), &slot, &|| false).unwrap();
    assert_eq!(output.text, "hi");
}

/// A dictation that arrives mid-pass gets the engine and the model at once,
/// and the pass holds neither the gate nor its result afterwards.
#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_dictation_preempts_a_running_pass() {
    let started = Arc::new(AtomicUsize::new(0));
    let slot = Arc::new(endless_slot(started.clone()));
    load(&slot).await;
    let engine = engine();
    let gate = Arc::new(tokio::sync::Mutex::new(()));
    let (preview_slot, preview_gate) = (slot.clone(), gate.clone());
    let preview = std::thread::spawn(move || pass(engine, &preview_gate, &preview_slot, &|| false));
    wait_for(&started);
    assert!(
        gate.try_lock().is_ok(),
        "the gate is free during the decode"
    );

    let turn = tokio::time::timeout(
        Duration::from_secs(1),
        engine.acquire(EngineUse::Dictation, || false),
    )
    .await
    .expect("the pass gave up the engine");
    assert!(turn.is_some());
    assert_eq!(preview.join().unwrap(), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_stops_a_running_pass() {
    let started = Arc::new(AtomicUsize::new(0));
    let slot = Arc::new(endless_slot(started.clone()));
    load(&slot).await;
    let preview_slot = slot.clone();
    let engine = engine();
    let preview =
        std::thread::spawn(move || pass(engine, &Default::default(), &preview_slot, &|| false));
    wait_for(&started);
    tokio::time::timeout(Duration::from_secs(1), slot.shutdown())
        .await
        .expect("shutdown is not held by the preview");
    assert_eq!(preview.join().unwrap(), None);
}

fn wait_for(counter: &AtomicUsize) {
    let began = Instant::now();
    while counter.load(Ordering::SeqCst) == 0 {
        assert!(began.elapsed() < Duration::from_secs(5), "never started");
        std::thread::sleep(Duration::from_millis(1));
    }
}

struct SlotEngine {
    slot: Arc<Slot<Scripted>>,
    engine: &'static EnginePriority,
    gate: tokio::sync::Mutex<()>,
    finished: mpsc::Sender<()>,
}

impl PreviewEngine for SlotEngine {
    fn decode(&mut self, _: &[f32], stopped: &(dyn Fn() -> bool + Sync)) -> Option<Output> {
        pass(self.engine, &self.gate, &self.slot, stopped)
    }
}

impl Drop for SlotEngine {
    fn drop(&mut self) {
        let _ = self.finished.send(());
    }
}

fn open_sink(
    slot: Arc<Slot<Scripted>>,
) -> (
    PreviewSink,
    mpsc::Receiver<TranscriptionStreamEvent>,
    mpsc::Receiver<()>,
) {
    let (events, received) = mpsc::channel();
    let (finished, worker_gone) = mpsc::channel();
    let events = Mutex::new(events);
    let sink = open(
        7,
        SlotEngine {
            slot,
            engine: engine(),
            gate: Default::default(),
            finished,
        },
        SAMPLE_RATE as u32,
        1,
        Arc::new(move |event| {
            let _ = events.lock().unwrap().send(event);
        }),
    )
    .unwrap();
    (sink, received, worker_gone)
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_the_take_returns_at_once_and_ends_the_worker() {
    for cancel in [false, true] {
        let started = Arc::new(AtomicUsize::new(0));
        let slot = Arc::new(endless_slot(started.clone()));
        load(&slot).await;
        let (mut sink, events, worker_gone) = open_sink(slot);
        sink.send_frame(&vec![3_000; SAMPLE_RATE]);
        wait_for(&started);
        // More audio queued behind the running pass.
        sink.send_frame(&vec![3_000; SAMPLE_RATE]);

        let began = Instant::now();
        if cancel {
            sink.cancel();
        } else {
            assert!(sink.finalize(0).is_none());
        }
        assert!(began.elapsed() < Duration::from_millis(100));
        drop(sink);
        worker_gone
            .recv_timeout(Duration::from_secs(1))
            .expect("the worker exits");
        assert_eq!(started.load(Ordering::SeqCst), 1, "no pass after the stop");
        let partials = events
            .try_iter()
            .filter(|event| matches!(event, TranscriptionStreamEvent::Partial { .. }))
            .count();
        assert_eq!(partials, 0);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn events_carry_the_take_and_rising_revisions() {
    let slot = Arc::new(instant_slot());
    load(&slot).await;
    let (mut sink, events, _worker_gone) = open_sink(slot);
    let mut gate = StreamSessionGate::new(7);
    let mut next = || {
        let event = events.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(gate.admit(&event), Admit::Accept, "{event:?}");
        event
    };
    assert!(matches!(next(), TranscriptionStreamEvent::Started { .. }));
    sink.send_frame(&vec![3_000; SAMPLE_RATE]);
    assert!(matches!(
        next(),
        TranscriptionStreamEvent::Partial { ref tentative, .. } if tentative == "hi"
    ));
    sink.cancel();
    assert!(matches!(next(), TranscriptionStreamEvent::Cancelled { .. }));
    let late = TranscriptionStreamEvent::Partial {
        session_id: 7,
        revision: 99,
        committed: String::new(),
        tentative: "late".into(),
    };
    assert_eq!(gate.admit(&late), Admit::Closed);
}

/// The take stops after the worker settled a hypothesis but before it
/// published it.
#[tokio::test(flavor = "multi_thread")]
async fn no_partial_is_published_once_finalize_returns() {
    let slot = Arc::new(instant_slot());
    load(&slot).await;
    let (events, received) = mpsc::channel();
    let (finished, worker_gone) = mpsc::channel();
    let (reached, paused) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let events = Mutex::new(events);
    let mut sink = open_with(
        7,
        SlotEngine {
            slot,
            engine: engine(),
            gate: Default::default(),
            finished,
        },
        SAMPLE_RATE as u32,
        1,
        Arc::new(move |event| {
            let _ = events.lock().unwrap().send(event);
        }),
        move || {
            reached.send(()).unwrap();
            released.recv_timeout(Duration::from_secs(2)).unwrap();
        },
    )
    .unwrap();
    sink.send_frame(&vec![3_000; SAMPLE_RATE]);
    paused.recv_timeout(Duration::from_secs(2)).unwrap();

    assert!(sink.finalize(0).is_none());
    release.send(()).unwrap();
    drop(sink);
    worker_gone.recv_timeout(Duration::from_secs(1)).unwrap();
    let published: Vec<_> = received.try_iter().collect();
    assert!(
        matches!(published[..], [TranscriptionStreamEvent::Started { .. }]),
        "{published:?}"
    );
}
