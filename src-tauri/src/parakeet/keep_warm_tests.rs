use super::*;
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;

const RELOAD: Duration = Duration::from_millis(12_700);
const INFERENCE: Duration = Duration::from_millis(80);
/// Release-to-text budget for the engine step of a take after an idle gap.
const TAKE_BOUND: Duration = Duration::from_secs(1);

#[tokio::test(start_paused = true)]
async fn first_take_after_sleep_warms_even_if_uptime_was_suspended() {
    let keep = KeepWarm::default();
    keep.model_loaded();
    assert!(!keep.start_warm_due());
    keep.lock().last_use.as_mut().unwrap().wall -= Duration::from_secs(600);
    assert!(keep.start_warm_due());
    keep.used();
    assert!(!keep.start_warm_due());
    keep.lock().last_use.as_mut().unwrap().wall += Duration::from_secs(600);
    tokio::time::advance(START_WARM_AFTER).await;
    assert!(keep.start_warm_due());
}

#[tokio::test(start_paused = true)]
async fn failed_heartbeat_does_not_suppress_the_next_take_or_spin() {
    struct Failing(AtomicUsize);
    impl WarmTarget for Failing {
        fn busy(&self) -> bool {
            false
        }
        fn warm(&self) -> WarmFuture<'_> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { WarmRun::Failed })
        }
    }
    let keep = KeepWarm::default();
    let target = Failing(AtomicUsize::new(0));
    keep.model_loaded();
    tokio::select! {
        _ = keep.heartbeat(&target) => panic!("heartbeat exited"),
        () = async {
            tokio::time::sleep(HEARTBEAT_INTERVAL + Duration::from_secs(1)).await;
            assert_eq!(target.0.load(Ordering::SeqCst), 1);
            assert!(keep.start_warm_due());
            tokio::time::sleep(HEARTBEAT_INTERVAL).await;
            assert_eq!(target.0.load(Ordering::SeqCst), 2);
        } => {}
    }
}

/// Sidecar double: one request at a time, and the first inference after an
/// eviction recompiles the encoder first.
struct Engine {
    slot: tokio::sync::Mutex<()>,
    evicted: AtomicBool,
    loaded: AtomicBool,
    recording: AtomicBool,
    selected: AtomicBool,
    busy_checks: AtomicUsize,
    warms: Mutex<Vec<bool>>,
}

impl Engine {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            slot: tokio::sync::Mutex::new(()),
            evicted: AtomicBool::new(false),
            loaded: AtomicBool::new(true),
            recording: AtomicBool::new(false),
            selected: AtomicBool::new(true),
            busy_checks: AtomicUsize::new(0),
            warms: Mutex::new(Vec::new()),
        })
    }

    async fn infer(&self) -> Duration {
        let _slot = self.slot.lock().await;
        let start = Instant::now();
        if self.evicted.swap(false, Ordering::SeqCst) {
            tokio::time::sleep(RELOAD).await;
        }
        tokio::time::sleep(INFERENCE).await;
        start.elapsed()
    }

    fn warms(&self) -> Vec<bool> {
        self.warms.lock().unwrap().clone()
    }
}

impl WarmTarget for Engine {
    fn selected(&self) -> bool {
        self.selected.load(Ordering::SeqCst)
    }

    fn busy(&self) -> bool {
        self.busy_checks.fetch_add(1, Ordering::SeqCst);
        self.recording.load(Ordering::SeqCst)
    }

    fn warm(&self) -> WarmFuture<'_> {
        Box::pin(async move {
            if !self.loaded.load(Ordering::SeqCst) {
                return WarmRun::NoModel;
            }
            self.warms
                .lock()
                .unwrap()
                .push(self.recording.load(Ordering::SeqCst));
            WarmRun::Warmed {
                ms: self.infer().await.as_millis() as u64,
            }
        })
    }
}

fn ms(duration: Duration) -> u64 {
    duration.as_millis() as u64
}

/// Starts a recording after an idle gap that evicted the encoder, speaks for
/// `speech`, stops, and returns the take's (warm wait, inference).
async fn take_after_idle(warm_at_start: bool, speech: Duration) -> (Duration, Duration) {
    let keep = Arc::new(KeepWarm::default());
    let engine = Engine::new();
    keep.model_loaded();
    tokio::time::sleep(Duration::from_secs(600)).await;
    engine.evicted.store(true, Ordering::SeqCst);

    let start_warm = (warm_at_start && keep.start_warm_due()).then(|| {
        let (keep, engine) = (keep.clone(), engine.clone());
        tokio::spawn(async move { keep.warm(&*engine, WarmCause::RecordingStart).await })
    });
    tokio::time::sleep(speech).await;

    let waited = keep.wait_for_warm(None).await;
    let inference = engine.infer().await;
    keep.used();
    if let Some(warm) = start_warm {
        assert!(matches!(warm.await.unwrap(), WarmRun::Warmed { ms } if ms >= RELOAD_FLOOR_MS));
    }
    (waited, inference)
}

#[tokio::test(start_paused = true)]
async fn idle_reload_is_paid_before_the_take() {
    let (waited, inference) = take_after_idle(true, Duration::from_secs(18)).await;
    assert!(
        waited + inference < TAKE_BOUND,
        "take waited {waited:?} and inferred {inference:?}"
    );
    assert_eq!(
        TakeReload::classify(ms(waited), ms(inference), 18.0),
        TakeReload::None
    );

    // Without the warm the same take pays the whole recompile.
    let (waited, inference) = take_after_idle(false, Duration::from_secs(18)).await;
    assert_eq!(waited, Duration::ZERO);
    assert!(inference >= RELOAD);
    assert_eq!(
        TakeReload::classify(ms(waited), ms(inference), 18.0),
        TakeReload::PaidByTake
    );

    // A take shorter than the recompile waits only for its remainder, and the
    // wait is reported apart from inference.
    let (waited, inference) = take_after_idle(true, Duration::from_secs(5)).await;
    assert!(waited + inference <= RELOAD + INFERENCE - Duration::from_secs(5) + INFERENCE);
    assert!(inference < TAKE_BOUND);
    assert_eq!(
        TakeReload::classify(ms(waited), ms(inference), 5.0),
        TakeReload::WaitedOnWarm
    );
}

#[tokio::test(start_paused = true)]
async fn a_cancelled_take_stops_waiting_for_a_warm() {
    let keep = Arc::new(KeepWarm::default());
    let engine = Engine::new();
    keep.model_loaded();
    engine.evicted.store(true, Ordering::SeqCst);
    let warm = {
        let (keep, engine) = (keep.clone(), engine.clone());
        tokio::spawn(async move { keep.warm(&*engine, WarmCause::RecordingStart).await })
    };
    tokio::task::yield_now().await;

    let cancel = Arc::new(AtomicBool::new(false));
    let canceller = {
        let cancel = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            cancel.store(true, Ordering::SeqCst);
        })
    };
    let waited = keep.wait_for_warm(Some(&*cancel)).await;
    assert!(waited <= Duration::from_millis(1_100), "waited {waited:?}");
    canceller.await.unwrap();
    warm.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn start_warm_skips_a_recently_used_engine() {
    let keep = KeepWarm::default();
    assert!(!keep.start_warm_due(), "no model loaded");
    keep.model_loaded();
    assert!(!keep.start_warm_due());
    tokio::time::sleep(START_WARM_AFTER).await;
    assert!(keep.start_warm_due());
    keep.used();
    assert!(!keep.start_warm_due());
}

#[tokio::test(start_paused = true)]
async fn heartbeat_never_overlaps_a_recording() {
    let keep = Arc::new(KeepWarm::default());
    let engine = Engine::new();
    keep.model_loaded();
    engine.recording.store(true, Ordering::SeqCst);
    let heartbeat = {
        let (keep, engine) = (keep.clone(), engine.clone());
        tokio::spawn(async move { keep.heartbeat(&*engine).await })
    };

    tokio::time::sleep(HEARTBEAT_INTERVAL * 4).await;
    assert!(engine.warms().is_empty(), "warmed during a recording");

    engine.recording.store(false, Ordering::SeqCst);
    tokio::time::sleep(BUSY_RETRY + RELOAD).await;
    assert_eq!(engine.warms(), vec![false]);

    // The next one waits a full interval after the last use.
    keep.used();
    tokio::time::sleep(HEARTBEAT_INTERVAL - Duration::from_secs(1)).await;
    assert_eq!(engine.warms().len(), 1);
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(engine.warms(), vec![false, false]);
    heartbeat.abort();
}

#[tokio::test(start_paused = true)]
async fn heartbeat_stops_when_model_unloaded() {
    let keep = Arc::new(KeepWarm::default());
    let engine = Engine::new();
    keep.model_loaded();
    let heartbeat = {
        let (keep, engine) = (keep.clone(), engine.clone());
        tokio::spawn(async move { keep.heartbeat(&*engine).await })
    };
    tokio::time::sleep(HEARTBEAT_INTERVAL + Duration::from_secs(1)).await;
    assert_eq!(engine.warms().len(), 1);

    keep.model_unloaded();
    tokio::time::sleep(Duration::from_secs(1)).await;
    let checks = engine.busy_checks.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_secs(4 * 3600)).await;
    assert_eq!(engine.warms().len(), 1, "warmed with no model");
    assert_eq!(
        engine.busy_checks.load(Ordering::SeqCst),
        checks,
        "heartbeat kept waking with no model"
    );

    // A child that answers "no model" (it died or was switched) parks it too.
    keep.model_loaded();
    engine.loaded.store(false, Ordering::SeqCst);
    tokio::time::sleep(HEARTBEAT_INTERVAL + Duration::from_secs(1)).await;
    let checks = engine.busy_checks.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_secs(4 * 3600)).await;
    assert_eq!(engine.busy_checks.load(Ordering::SeqCst), checks);
    assert!(!keep.start_warm_due());

    // The next load resumes it.
    engine.loaded.store(true, Ordering::SeqCst);
    keep.model_loaded();
    tokio::time::sleep(HEARTBEAT_INTERVAL + Duration::from_secs(1)).await;
    assert_eq!(engine.warms().len(), 2);
    heartbeat.abort();
}

#[tokio::test(start_paused = true)]
async fn heartbeat_parks_after_a_switch_to_another_engine() {
    let keep = Arc::new(KeepWarm::default());
    let engine = Engine::new();
    keep.model_loaded();
    engine.selected.store(false, Ordering::SeqCst);
    let heartbeat = {
        let (keep, engine) = (keep.clone(), engine.clone());
        tokio::spawn(async move { keep.heartbeat(&*engine).await })
    };
    tokio::time::sleep(HEARTBEAT_INTERVAL + Duration::from_secs(1)).await;
    let checks = engine.busy_checks.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_secs(4 * 3600)).await;
    assert!(
        engine.warms().is_empty(),
        "warmed a model nobody dictates with"
    );
    assert_eq!(engine.busy_checks.load(Ordering::SeqCst), checks);

    // Switching back loads the model for the next take, which resumes it.
    engine.selected.store(true, Ordering::SeqCst);
    keep.model_loaded();
    tokio::time::sleep(HEARTBEAT_INTERVAL + Duration::from_secs(1)).await;
    assert_eq!(engine.warms().len(), 1);
    heartbeat.abort();
}

/// One take's engine while it records. Like the sidecar's decode-ahead drain,
/// live decodes and warms share one serial queue.
struct Take {
    open: AtomicBool,
    queue: tokio::sync::Mutex<()>,
    spans: Mutex<Vec<(&'static str, Instant, Instant)>>,
    start: Instant,
}

impl Take {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            open: AtomicBool::new(true),
            queue: tokio::sync::Mutex::new(()),
            spans: Mutex::new(Vec::new()),
            start: Instant::now(),
        })
    }

    async fn run(&self, kind: &'static str, cost: Duration) {
        let _queue = self.queue.lock().await;
        let start = Instant::now();
        tokio::time::sleep(cost).await;
        self.spans
            .lock()
            .unwrap()
            .push((kind, start, Instant::now()));
    }

    fn warm_starts(&self) -> Vec<Duration> {
        self.spans
            .lock()
            .unwrap()
            .iter()
            .filter(|(kind, ..)| *kind == "warm")
            .map(|(_, start, _)| *start - self.start)
            .collect()
    }
}

const WARM: Duration = Duration::from_millis(122);

impl InTakeTarget for Take {
    fn open(&self) -> bool {
        self.open.load(Ordering::SeqCst)
    }

    fn warm(&self) -> WarmFuture<'_> {
        Box::pin(async move {
            self.run("warm", WARM).await;
            WarmRun::Warmed { ms: ms(WARM) }
        })
    }
}

fn spawn_in_take(keep: &Arc<KeepWarm>, take: &Arc<Take>) -> tokio::task::JoinHandle<()> {
    let (keep, take) = (keep.clone(), take.clone());
    tokio::spawn(async move { keep.in_take(&*take).await })
}

#[tokio::test(start_paused = true)]
async fn in_take_rewarm_runs_only_while_recording_and_past_threshold() {
    let keep = Arc::new(KeepWarm::default());
    keep.model_loaded();
    let take = Take::new();
    let rewarm = spawn_in_take(&keep, &take);

    tokio::time::sleep(IN_TAKE_FIRST - Duration::from_millis(100)).await;
    assert!(take.warm_starts().is_empty(), "warmed before the threshold");

    tokio::time::sleep(IN_TAKE_EVERY * 2).await;
    assert_eq!(
        take.warm_starts(),
        vec![IN_TAKE_FIRST, IN_TAKE_FIRST + WARM + IN_TAKE_EVERY]
    );

    take.open.store(false, Ordering::SeqCst);
    tokio::time::sleep(IN_TAKE_EVERY).await;
    assert!(rewarm.is_finished(), "kept running after the stop");
    assert_eq!(take.warm_starts().len(), 2);

    // A take shorter than the threshold never re-warms.
    let short = Take::new();
    let rewarm = spawn_in_take(&keep, &short);
    tokio::time::sleep(Duration::from_secs(6)).await;
    short.open.store(false, Ordering::SeqCst);
    rewarm.await.unwrap();
    assert!(short.warm_starts().is_empty());
}

#[tokio::test(start_paused = true)]
async fn stop_never_waits_for_an_unstarted_warm() {
    let keep = Arc::new(KeepWarm::default());
    keep.model_loaded();
    let take = Take::new();
    let rewarm = spawn_in_take(&keep, &take);

    // Stop just before a re-warm is due: none starts, and the final does not wait.
    tokio::time::sleep(IN_TAKE_FIRST - Duration::from_millis(1)).await;
    take.open.store(false, Ordering::SeqCst);
    assert_eq!(keep.wait_for_warm(None).await, Duration::ZERO);
    rewarm.await.unwrap();
    assert!(take.warm_starts().is_empty());

    // Stop while one runs: the final waits for exactly its remainder and the
    // take reports it apart from inference.
    let take = Take::new();
    let rewarm = spawn_in_take(&keep, &take);
    tokio::time::sleep(IN_TAKE_FIRST + Duration::from_millis(22)).await;
    take.open.store(false, Ordering::SeqCst);
    assert_eq!(keep.wait_for_warm(None).await, Duration::from_millis(100));
    rewarm.await.unwrap();
    assert_eq!(take.warm_starts(), vec![IN_TAKE_FIRST]);
}

#[tokio::test(start_paused = true)]
async fn in_take_rewarm_is_serialised_with_preview_decodes() {
    let keep = Arc::new(KeepWarm::default());
    keep.model_loaded();
    let take = Take::new();
    let rewarm = spawn_in_take(&keep, &take);
    // Live preview: a decode every 0.5 s on the same queue for 40 s.
    let preview = {
        let take = take.clone();
        tokio::spawn(async move {
            while take.open.load(Ordering::SeqCst) {
                take.run("decode", Duration::from_millis(80)).await;
                tokio::time::sleep(Duration::from_millis(420)).await;
            }
        })
    };
    tokio::time::sleep(Duration::from_secs(40)).await;
    take.open.store(false, Ordering::SeqCst);
    preview.await.unwrap();
    rewarm.await.unwrap();

    let mut spans = take.spans.lock().unwrap().clone();
    spans.sort_by_key(|(_, start, _)| *start);
    assert_eq!(spans.iter().filter(|(kind, ..)| *kind == "warm").count(), 2);
    for pair in spans.windows(2) {
        assert!(pair[0].2 <= pair[1].1, "{pair:?} overlap");
    }
    // Each warm holds back the next partial by at most its own length.
    let decodes: Vec<_> = spans
        .iter()
        .filter(|(kind, ..)| *kind == "decode")
        .collect();
    for pair in decodes.windows(2) {
        assert!(pair[1].1 - pair[0].1 <= Duration::from_millis(500) + WARM);
    }
}

#[test]
fn reload_is_logged_separately() {
    // The founder's 14:58 take: 18.36 s of audio, 15457 ms with no warm.
    let paid = TakeReload::classify(0, 15_457, 18.36);
    assert_eq!(paid, TakeReload::PaidByTake);
    assert_eq!(
        paid.log_fields(0, 15_457).as_deref(),
        Some("reload=paid_by_take wait_ms=0 inference_ms=15457")
    );

    let waited = TakeReload::classify(12_700, 90, 5.0);
    assert_eq!(waited, TakeReload::WaitedOnWarm);
    assert_eq!(
        waited.log_fields(12_700, 90).as_deref(),
        Some("reload=waited_on_warm wait_ms=12700 inference_ms=90")
    );

    // Ordinary takes, short and long, and a short wait behind a warm log nothing.
    for (wait, inference, seconds) in [(0, 93, 3.0), (0, 640, 75.53), (120, 85, 18.0)] {
        let reload = TakeReload::classify(wait, inference, seconds);
        assert_eq!(reload, TakeReload::None, "{wait} {inference} {seconds}");
        assert_eq!(reload.log_fields(wait, inference), None);
    }
}

#[tokio::test(start_paused = true)]
async fn constrained_power_skips_idle_heartbeats_but_keeps_hotkey_warm() {
    use crate::runtime_pressure::{Power, Thermal};

    struct Constrained(Power);
    impl WarmTarget for Constrained {
        fn power(&self) -> Power {
            self.0
        }
        fn busy(&self) -> bool {
            false
        }
        fn warm(&self) -> WarmFuture<'_> {
            panic!("unexpected idle inference")
        }
    }

    for (low, thermal) in [
        (true, Thermal::Nominal),
        (false, Thermal::Serious),
        (false, Thermal::Critical),
    ] {
        let keep = KeepWarm::default();
        keep.model_loaded();
        let target = Constrained(Power { low, thermal });
        tokio::select! {
            _ = keep.heartbeat(&target) => panic!("heartbeat exited"),
            () = tokio::time::sleep(HEARTBEAT_INTERVAL * 2 + Duration::from_secs(1)) => {}
        }
        let take = Take::new();
        keep.recording_start(&*take).await;
        assert_eq!(take.warm_starts(), [Duration::ZERO]);
    }
}
