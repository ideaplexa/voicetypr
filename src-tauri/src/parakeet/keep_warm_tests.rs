use super::*;
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;

const RELOAD: Duration = Duration::from_millis(12_700);
const INFERENCE: Duration = Duration::from_millis(80);
/// Release-to-text budget for the engine step of a take after an idle gap.
const TAKE_BOUND: Duration = Duration::from_secs(1);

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
