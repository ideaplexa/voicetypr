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
    assert_eq!(
        slot.admit(Path::new("broken"), &token()).err(),
        Some(EngineError::NotLoaded)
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
