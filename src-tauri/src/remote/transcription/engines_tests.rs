use super::*;
use crate::transcription::engine_priority::EnginePriority;
use std::time::{Duration, Instant};

fn leaked_engine() -> &'static EnginePriority {
    Box::leak(Box::new(EnginePriority::new()))
}

fn wait_until(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while !condition() {
        assert!(Instant::now() < deadline, "condition did not become true");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn preview_takes_only_a_free_engine_and_yields_to_dictations() {
    let engine = leaked_engine();
    let idle = AtomicBool::new(false);

    // Busy engine: the preview is skipped, never queued.
    let busy = engine.acquire_blocking(EngineUse::UploadWindow);
    assert!(acquire_turn(engine, EngineUse::Preview, &idle, &idle).is_err());
    drop(busy);

    let turn = acquire_turn(engine, EngineUse::Preview, &idle, &idle).expect("free preview");
    drop(turn);

    let cancelled = AtomicBool::new(true);
    assert!(acquire_turn(engine, EngineUse::Preview, &cancelled, &idle).is_err());
    let decode_cancelled = AtomicBool::new(true);
    assert!(acquire_turn(engine, EngineUse::Preview, &idle, &decode_cancelled).is_err());

    // A waiting dictation keeps the preview out, even with a free holder slot
    // once the holder goes; the dictation is admitted first.
    let held = engine.acquire_blocking(EngineUse::UploadWindow);
    let waiter = std::thread::spawn(move || {
        let _turn = engine.acquire_blocking(EngineUse::Dictation);
    });
    wait_until(|| engine.dictation_pending());
    assert!(acquire_turn(engine, EngineUse::Preview, &idle, &idle).is_err());
    drop(held);
    waiter.join().unwrap();
    assert!(!engine.dictation_pending());
    let turn = acquire_turn(engine, EngineUse::Preview, &idle, &idle).expect("free again");
    drop(turn);
}

#[test]
fn preview_cancel_flag_follows_external_stop_and_waiting_dictation() {
    // The stream's stop flag trips the decode flag within the poll bound.
    let engine = leaked_engine();
    let external = Arc::new(AtomicBool::new(false));
    let watcher = DecodeCancel::start(engine, Some(Arc::clone(&external))).unwrap();
    let flag = watcher.flag();
    assert!(!flag.load(Ordering::Relaxed));
    external.store(true, Ordering::Relaxed);
    wait_until(|| flag.load(Ordering::Relaxed));
    drop(watcher);

    // A dictation waiting behind a preview trips it too.
    let engine = leaked_engine();
    let held = engine.acquire_blocking(EngineUse::UploadWindow);
    let watcher = DecodeCancel::start(engine, None).unwrap();
    let flag = watcher.flag();
    assert!(!flag.load(Ordering::Relaxed));
    let waiter = std::thread::spawn(move || {
        let _turn = engine.acquire_blocking(EngineUse::Dictation);
    });
    wait_until(|| flag.load(Ordering::Relaxed));
    drop(held);
    waiter.join().unwrap();
    drop(watcher);

    // Starting while a dictation already waits is cancelled immediately.
    let engine = leaked_engine();
    let held = engine.acquire_blocking(EngineUse::UploadWindow);
    let waiter = std::thread::spawn(move || {
        let _turn = engine.acquire_blocking(EngineUse::Dictation);
    });
    wait_until(|| engine.dictation_pending());
    let watcher = DecodeCancel::start(engine, None).unwrap();
    assert!(watcher.flag().load(Ordering::Relaxed));
    drop(held);
    waiter.join().unwrap();
}

#[test]
fn parakeet_engine_cancel_is_suppressed_only_for_macos_previews() {
    let flag = Arc::new(AtomicBool::new(false));
    for (os, use_case, forwarded) in [
        ("windows", EngineUse::Preview, true),
        ("macos", EngineUse::Preview, false),
        ("windows", EngineUse::Dictation, true),
        ("macos", EngineUse::Dictation, true),
        ("macos", EngineUse::UploadWindow, true),
    ] {
        let got = parakeet_engine_cancel(use_case, os, &flag);
        assert_eq!(got.is_some(), forwarded, "{os} {use_case:?}");
        if let Some(got) = got {
            assert!(Arc::ptr_eq(&got, &flag));
        }
    }
}
