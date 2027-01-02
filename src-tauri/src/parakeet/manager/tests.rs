use super::{ParakeetManager, PreloadOutcome};
use crate::parakeet::models::AVAILABLE_MODELS;

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
mod install_sizes;

/// A stand-in sidecar diarization: runs until its cancel flag is set,
/// then stops, as the sidecar does by stopping its process.
async fn sidecar_until_cancelled(
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Result<super::ParakeetResponse, super::ParakeetError> {
    while !cancel.load(std::sync::atomic::Ordering::Relaxed) {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    Err(super::diarization_cancelled())
}

fn test_engine() -> &'static crate::transcription::engine_priority::EnginePriority {
    Box::leak(Box::new(
        crate::transcription::engine_priority::EnginePriority::new(),
    ))
}

fn engine_is_free(engine: &crate::transcription::engine_priority::EnginePriority) -> bool {
    use futures_util::FutureExt;
    engine
        .acquire(
            crate::transcription::engine_priority::EngineUse::Dictation,
            || true,
        )
        .now_or_never()
        .flatten()
        .is_some()
}

#[tokio::test(start_paused = true)]
async fn cancelling_a_running_diarization_stops_it_promptly_and_frees_the_engine() {
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = cancel.clone();
    let engine = test_engine();

    let diarize = super::diarize_in_turn(
        engine,
        move || flag.load(std::sync::atomic::Ordering::Relaxed),
        || sidecar_until_cancelled(cancel.clone()),
    );
    tokio::pin!(diarize);
    assert!(futures_util::poll!(&mut diarize).is_pending());
    assert!(!engine_is_free(engine));
    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    let result = tokio::time::timeout(std::time::Duration::from_secs(1), diarize)
        .await
        .expect("the running diarization did not stop on cancel");

    assert!(result.is_err());
    assert!(engine_is_free(engine));
}

#[tokio::test(start_paused = true)]
async fn a_diarization_waiting_for_the_engine_stops_waiting_on_cancel() {
    let engine = test_engine();
    let dictation = engine
        .acquire(
            crate::transcription::engine_priority::EngineUse::Dictation,
            || false,
        )
        .await
        .unwrap();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ran = std::sync::atomic::AtomicBool::new(false);

    let diarize = super::diarize_in_turn(
        engine,
        || cancel.load(std::sync::atomic::Ordering::Relaxed),
        || async {
            ran.store(true, std::sync::atomic::Ordering::SeqCst);
            Err(super::diarization_cancelled())
        },
    );
    tokio::pin!(diarize);
    assert!(futures_util::poll!(&mut diarize).is_pending());
    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    let result = tokio::time::timeout(std::time::Duration::from_secs(1), diarize)
        .await
        .expect("the wait for the engine did not stop on cancel");

    assert!(result.is_err());
    assert!(!ran.load(std::sync::atomic::Ordering::SeqCst));
    drop(dictation);
}

#[test]
fn switched_selection_skips_preload_without_a_failure() {
    let model = "parakeet-tdt-0.6b-v3";
    assert_eq!(
        PreloadOutcome::for_selection(Some("parakeet"), Some(model), model),
        PreloadOutcome::Loaded
    );
    assert_eq!(
        PreloadOutcome::for_selection(Some("whisper"), Some("base"), model),
        PreloadOutcome::Superseded
    );
    assert_eq!(
        PreloadOutcome::for_selection(Some("parakeet"), Some("other"), model),
        PreloadOutcome::Superseded
    );
}

#[tokio::test(start_paused = true)]
async fn cancelled_wait_for_local_model_gate_returns_promptly() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    let gate = tokio::sync::Mutex::new(());
    let held = gate.lock().await;
    let cancel = AtomicBool::new(false);
    let waiter = ParakeetManager::lock_local_model_gate_with_cancel(&gate, &cancel);
    tokio::pin!(waiter);

    assert!(futures_util::poll!(&mut waiter).is_pending());
    cancel.store(true, Ordering::SeqCst);
    let result = tokio::time::timeout(Duration::from_millis(250), waiter)
        .await
        .expect("cancelled waiter must not wait for the held gate");
    assert_eq!(result.unwrap_err().to_string(), "Transcription cancelled");
    drop(held);
}

#[test]
fn native_models_use_distinct_sidecar_versions() {
    let unified = AVAILABLE_MODELS
        .iter()
        .find(|model| model.id == "parakeet-unified-640ms")
        .expect("Unified model");
    assert_eq!(ParakeetManager::model_version_for(unified), "unified_640");

    let multilingual = AVAILABLE_MODELS
        .iter()
        .find(|model| model.id == "nemotron-multilingual-1120ms")
        .expect("Nemotron model");
    assert_eq!(
        ParakeetManager::model_version_for(multilingual),
        "nemotron_multilingual_1120"
    );

    let cohere_8bit = AVAILABLE_MODELS
        .iter()
        .find(|model| model.id == "cohere-transcribe-2-8bit")
        .expect("Cohere 8-bit full model");
    assert_eq!(
        ParakeetManager::model_version_for(cohere_8bit),
        "cohere_2_8bit"
    );

    let cohere = AVAILABLE_MODELS
        .iter()
        .find(|model| model.id == "cohere-transcribe-2-full")
        .expect("Cohere full model");
    assert_eq!(ParakeetManager::model_version_for(cohere), "cohere_2_full");
}
