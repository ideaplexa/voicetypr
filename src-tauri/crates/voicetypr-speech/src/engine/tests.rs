use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use super::*;

/// Counts warm-ups; a decode returns the directory the model came from.
struct Fake {
    name: PathBuf,
    warmed: Arc<AtomicUsize>,
}

impl LocalEngineModel for Fake {
    type Output = PathBuf;

    fn warm(&mut self, _cancelled: &(dyn Fn() -> bool + Sync)) -> Result<(), String> {
        self.warmed.fetch_add(1, Ordering::SeqCst);
        if self.name == Path::new("broken") {
            return Err("warm failed".into());
        }
        Ok(())
    }

    fn decode(
        &mut self,
        _samples: &[f32],
        _cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<PathBuf, String> {
        Ok(self.name.clone())
    }
}

fn slot() -> (EngineSlot<Fake>, Arc<AtomicUsize>) {
    let warmed = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&warmed);
    let slot = EngineSlot::new(move |directory, _| {
        Ok(Fake {
            name: directory.into(),
            warmed: Arc::clone(&counter),
        })
    });
    (slot, warmed)
}

fn token() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}

fn decode(take: &Admitted<Fake>, cancel: &AtomicBool) -> Result<PathBuf, EngineError> {
    let mut model = take.lock(cancel)?;
    Ok(model.decode(&[0.0], &|| false).unwrap())
}

#[tokio::test]
async fn load_warms_once_then_admits_and_decodes() {
    let (slot, warmed) = slot();
    assert_eq!(slot.state(), EngineState::Unloaded);
    slot.load("a".into(), token()).await.unwrap();
    slot.load("a".into(), token()).await.unwrap();
    assert_eq!(slot.state(), EngineState::Ready);
    assert_eq!(warmed.load(Ordering::SeqCst), 1);
    assert_eq!(
        slot.admit(Path::new("b"), &token()).err(),
        Some(EngineError::NotLoaded)
    );
    let cancel = token();
    let take = slot.admit(Path::new("a"), &cancel).unwrap();
    assert_eq!(decode(&take, &cancel).unwrap(), Path::new("a"));
}

#[tokio::test]
async fn a_failed_warm_publishes_no_model() {
    let (slot, _) = slot();
    assert_eq!(
        slot.load("broken".into(), token()).await,
        Err(EngineError::Load("warm failed".into()))
    );
    assert_eq!(slot.state(), EngineState::Unloaded);
    assert_admission_closed(&slot);
    assert_eq!(
        slot.admit(Path::new("broken"), &token()).err(),
        Some(EngineError::Cancelled)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_concurrent_take_waits_for_the_model_and_gives_up_on_cancel() {
    let (slot, _) = slot();
    slot.load("a".into(), token()).await.unwrap();
    let first = slot.admit(Path::new("a"), &token()).unwrap();
    let cancel = token();
    let second = slot.admit(Path::new("a"), &cancel).unwrap();
    let lease = first.lock(&token()).unwrap();
    let waiting = tokio::task::spawn_blocking({
        let cancel = Arc::clone(&cancel);
        move || decode(&second, &cancel)
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!waiting.is_finished());
    cancel.store(true, Ordering::SeqCst);
    let result = tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("a cancelled take kept waiting")
        .unwrap();
    assert_eq!(result, Err(EngineError::Cancelled));
    drop(lease);
}

#[tokio::test]
async fn a_take_from_an_older_generation_never_uses_the_new_model() {
    let (slot, _) = slot();
    slot.load("a".into(), token()).await.unwrap();
    let stale = slot.admit(Path::new("a"), &token()).unwrap();
    slot.load("b".into(), token()).await.unwrap();
    assert!(stale.is_cancelled(&token()));
    assert_eq!(decode(&stale, &token()), Err(EngineError::Cancelled));
    let take = slot.admit(Path::new("b"), &token()).unwrap();
    assert_eq!(decode(&take, &token()).unwrap(), Path::new("b"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_publish_waits_for_admitted_takes_and_unload_does_not() {
    let (slot, _) = slot();
    let slot = Arc::new(slot);
    slot.load("a".into(), token()).await.unwrap();
    let take = slot.admit(Path::new("a"), &token()).unwrap();
    let publish = tokio::spawn({
        let slot = Arc::clone(&slot);
        async move { slot.unload_if_holding(Path::new("a"), &token()).await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!publish.is_finished());
    assert!(!take.is_cancelled(&token()));
    drop(take);
    tokio::time::timeout(Duration::from_secs(5), publish)
        .await
        .expect("the publish never ran")
        .unwrap();
    assert_eq!(slot.state(), EngineState::Unloaded);

    slot.load("a".into(), token()).await.unwrap();
    let take = slot.admit(Path::new("a"), &token()).unwrap();
    slot.unload().await;
    assert!(take.is_cancelled(&token()));
    assert_eq!(decode(&take, &token()), Err(EngineError::Cancelled));
}

#[tokio::test]
async fn terminal_shutdown_cannot_be_reopened() {
    let (slot, warmed) = slot();
    LocalEngine::load(&slot, "a".into(), token()).await.unwrap();
    let take = LocalEngine::admit(&slot, Path::new("a"), &token()).unwrap();
    slot.terminal_shutdown().await;
    assert_eq!(decode(&take, &token()), Err(EngineError::Cancelled));
    LocalEngine::unload(&slot).await;
    assert_eq!(
        slot.load("a".into(), token()).await,
        Err(EngineError::ShuttingDown)
    );
    assert_eq!(LocalEngine::state(&slot), EngineState::Shutdown);
    assert_eq!(warmed.load(Ordering::SeqCst), 1);
}

fn assert_admission_closed<M: LocalEngineModel>(slot: &EngineSlot<M>) {
    let hooks = slot.test_hooks();
    assert!(!hooks.admitting.load(Ordering::SeqCst));
    assert!(hooks.cancel_worker.load(Ordering::SeqCst));
}

async fn until(condition: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("condition never held");
}

/// Starts `load(directory)` while `holder` leases the current model, and
/// returns once it has moved the generation and waits for that model.
async fn load_stalled_behind(
    slot: &Arc<EngineSlot<Fake>>,
    holder: &Admitted<Fake>,
    directory: &'static str,
    cancel: Arc<AtomicBool>,
) -> tokio::task::JoinHandle<Result<(), EngineError>> {
    let load = tokio::spawn({
        let slot = Arc::clone(slot);
        async move { slot.load(directory.into(), cancel).await }
    });
    until(|| {
        !slot.test_hooks().cancel_worker.load(Ordering::SeqCst) && holder.is_cancelled(&token())
    })
    .await;
    load
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_model_switch_in_progress_never_admits_the_old_directory() {
    let (slot, _) = slot();
    let slot = Arc::new(slot);
    slot.load("a".into(), token()).await.unwrap();
    let holder = slot.admit(Path::new("a"), &token()).unwrap();
    let lease = holder.lock(&token()).unwrap();
    let load = load_stalled_behind(&slot, &holder, "b", token()).await;

    // An admission here would run on "b" once the switch lands.
    assert_eq!(
        slot.admit(Path::new("a"), &token()).err(),
        Some(EngineError::NotLoaded)
    );
    assert_eq!(slot.state(), EngineState::Unloaded);

    drop(lease);
    load.await.unwrap().unwrap();
    let take = slot.admit(Path::new("b"), &token()).unwrap();
    assert_eq!(decode(&take, &token()).unwrap(), Path::new("b"));
}

#[tokio::test]
async fn an_admitted_take_refuses_a_model_from_another_directory() {
    let (slot, _) = slot();
    slot.load("a".into(), token()).await.unwrap();
    let take = slot.admit(Path::new("a"), &token()).unwrap();
    // No public interleaving reaches this; it is the second line of defence.
    take.core.state.lock().unwrap().directory = Some("b".into());
    assert_eq!(decode(&take, &token()), Err(EngineError::NotLoaded));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_switch_leaves_no_unpublished_model_behind() {
    let (slot, warmed) = slot();
    let slot = Arc::new(slot);
    slot.load("a".into(), token()).await.unwrap();
    let holder = slot.admit(Path::new("a"), &token()).unwrap();
    let lease = holder.lock(&token()).unwrap();
    let cancel = token();
    let load = load_stalled_behind(&slot, &holder, "b", Arc::clone(&cancel)).await;
    cancel.store(true, Ordering::SeqCst);
    drop(lease);

    assert_eq!(load.await.unwrap(), Err(EngineError::Cancelled));
    assert_admission_closed(&slot);
    assert!(holder.core.state.lock().unwrap().model.is_none());
    // Its files may have been replaced since, so "a" is built again.
    slot.load("a".into(), token()).await.unwrap();
    assert_eq!(warmed.load(Ordering::SeqCst), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_overtaking_a_queued_load_leaves_no_model() {
    let (slot, warmed) = slot();
    let slot = Arc::new(slot);
    let gate = slot.test_hooks().lifecycle.lock().await;
    let load = tokio::spawn({
        let slot = Arc::clone(&slot);
        async move { slot.load("a".into(), token()).await }
    });
    // Let the load queue on the gate before shutdown does.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let shutdown = tokio::spawn({
        let slot = Arc::clone(&slot);
        async move { slot.terminal_shutdown().await }
    });
    until(|| slot.state() == EngineState::Shutdown).await;
    drop(gate);

    assert_eq!(load.await.unwrap(), Err(EngineError::ShuttingDown));
    shutdown.await.unwrap();
    assert_eq!(warmed.load(Ordering::SeqCst), 0);
    assert_admission_closed(&slot);
    assert_eq!(slot.loaded_directory(), None);
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Factory,
    Warm,
}

#[derive(Default)]
struct Probe {
    entered: AtomicBool,
    cancel_seen: AtomicBool,
}

impl Probe {
    /// Blocks like native work that only stops when it sees cancellation.
    fn run_until_cancelled(&self, cancelled: &dyn Fn() -> bool) {
        self.entered.store(true, Ordering::SeqCst);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !cancelled() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        self.cancel_seen.store(cancelled(), Ordering::SeqCst);
    }
}

struct Stalling(Option<Arc<Probe>>);

impl LocalEngineModel for Stalling {
    type Output = ();

    fn warm(&mut self, cancelled: &(dyn Fn() -> bool + Sync)) -> Result<(), String> {
        if let Some(probe) = &self.0 {
            probe.run_until_cancelled(&cancelled);
        }
        Ok(())
    }

    fn decode(
        &mut self,
        _samples: &[f32],
        _cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<(), String> {
        Ok(())
    }
}

/// Stalls a load in `stage`, runs `interrupt` there, and checks that the
/// native work saw the cancellation and nothing was published.
async fn interrupt_load(stage: Stage, terminal: bool) -> Result<(), EngineError> {
    let probe = Arc::new(Probe::default());
    let shared = Arc::clone(&probe);
    let slot = Arc::new(EngineSlot::new(move |_, cancelled| {
        if stage == Stage::Factory {
            shared.run_until_cancelled(cancelled);
            return Ok(Stalling(None));
        }
        Ok(Stalling(Some(Arc::clone(&shared))))
    }));
    let load = tokio::spawn({
        let slot = Arc::clone(&slot);
        async move { slot.load("a".into(), token()).await }
    });
    until(|| probe.entered.load(Ordering::SeqCst)).await;
    if terminal {
        slot.terminal_shutdown().await;
    } else {
        slot.unload().await;
    }
    let result = load.await.unwrap();
    assert!(probe.cancel_seen.load(Ordering::SeqCst));
    assert_admission_closed(&slot);
    assert_eq!(slot.loaded_directory(), None);
    result
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unload_supersedes_a_load_in_the_factory_or_in_warm() {
    for stage in [Stage::Factory, Stage::Warm] {
        assert_eq!(
            interrupt_load(stage, false).await,
            Err(EngineError::Cancelled)
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_during_a_load_reports_shutting_down() {
    for stage in [Stage::Factory, Stage::Warm] {
        assert_eq!(
            interrupt_load(stage, true).await,
            Err(EngineError::ShuttingDown)
        );
    }
}

#[tokio::test]
async fn unload_if_holding_ignores_other_directories_and_honours_cancel() {
    let (slot, _) = slot();
    slot.load("a".into(), token()).await.unwrap();
    let take = slot.admit(Path::new("a"), &token()).unwrap();

    // Returns at once even though a take is running.
    tokio::time::timeout(
        Duration::from_secs(5),
        slot.unload_if_holding(Path::new("b"), &token()),
    )
    .await
    .expect("another model's publish waited for this take");

    let cancel = token();
    let publish = slot.unload_if_holding(Path::new("a"), &cancel);
    tokio::pin!(publish);
    assert!(
        tokio::time::timeout(Duration::from_millis(50), &mut publish)
            .await
            .is_err()
    );
    cancel.store(true, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(5), publish)
        .await
        .expect("a cancelled publish kept waiting");

    assert_eq!(slot.state(), EngineState::Ready);
    assert_eq!(decode(&take, &token()).unwrap(), Path::new("a"));
}
