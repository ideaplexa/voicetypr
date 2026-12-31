use super::{
    parakeet_segments_to_transcription_segments, should_use_active_remote,
    transcription_watchdog_budget, tries_gpu, use_whisper_vulkan, ActiveEngineSelection,
};
use std::time::Duration;

#[test]
fn vulkan_uses_default_context_and_override_uses_in_process_decoder() {
    assert!(use_whisper_vulkan("auto", None));
    assert!(use_whisper_vulkan("gpu", None));
    assert!(!use_whisper_vulkan("cpu", None));
    assert!(!use_whisper_vulkan("auto", Some(512)));
    assert!(!use_whisper_vulkan("gpu", Some(512)));
}

#[test]
fn tries_gpu_respects_permanent_refusal_latch_even_in_gpu_mode() {
    assert!(tries_gpu("auto", None, false));
    assert!(!tries_gpu("auto", Some(false), false));
    assert!(tries_gpu("gpu", Some(false), false));
    // Once permanently refused, even explicit `gpu` mode skips retries.
    assert!(!tries_gpu("gpu", Some(false), true));
    assert!(!tries_gpu("gpu", None, true));
    assert!(!tries_gpu("auto", None, true));
}

#[test]
fn parakeet_sidecar_segments_keep_their_times() {
    let response: crate::parakeet::messages::ParakeetResponse =
        serde_json::from_value(serde_json::json!({
            "type": "transcription",
            "text": "Hello there. General Kenobi.",
            "segments": [
                { "text": "Hello there.", "start": 0.0, "end": 1.2 },
                { "text": "General Kenobi.", "start": 3.5, "end": 5.0 },
                { "text": "untimed" }
            ],
            "language": "en",
            "duration": 5.0
        }))
        .unwrap();
    let crate::parakeet::messages::ParakeetResponse::Transcription { segments, .. } = response
    else {
        panic!("expected a transcription response");
    };

    let converted = parakeet_segments_to_transcription_segments(segments);

    assert_eq!(converted.len(), 3);
    assert_eq!(converted[0].start_ms, Some(0));
    assert_eq!(converted[0].end_ms, Some(1_200));
    assert_eq!(converted[1].start_ms, Some(3_500));
    assert_eq!(converted[2].start_ms, None);
}

#[tokio::test]
async fn cancelled_whisper_does_not_wait_for_or_evict_another_model() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let gate = tokio::sync::Mutex::new(());
    let held = gate.lock().await;
    let cancelled = AtomicBool::new(false);
    let wait = super::lock_local_model_gate(&gate, || cancelled.load(Ordering::SeqCst));
    let cancel = async {
        tokio::task::yield_now().await;
        cancelled.store(true, Ordering::SeqCst);
    };
    let (result, ()) =
        tokio::time::timeout(Duration::from_secs(1), async { tokio::join!(wait, cancel) })
            .await
            .expect("cancellation must not await the active native model");
    assert_eq!(result.unwrap_err(), "Transcription cancelled");
    drop(held);
}

#[tokio::test]
async fn blocking_worker_keeps_gate_after_waiting_future_is_dropped() {
    static GATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let guard = GATE.lock().await;
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (finish_tx, finish_rx) = std::sync::mpsc::channel();
    let waiting = tokio::spawn(async move {
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            started_tx.send(()).unwrap();
            finish_rx.recv().unwrap();
        })
        .await
        .unwrap();
    });
    tokio::task::spawn_blocking(move || started_rx.recv().unwrap())
        .await
        .unwrap();
    waiting.abort();
    assert!(GATE.try_lock().is_err());
    finish_tx.send(()).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if let Ok(_guard) = GATE.try_lock() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[test]
fn active_engine_routes_are_stable_for_evidence_logs() {
    let selections = [
        ActiveEngineSelection::Whisper {
            model_name: "base".to_string(),
            model_path: std::path::PathBuf::new(),
        },
        ActiveEngineSelection::Parakeet {
            model_name: "parakeet".to_string(),
        },
        ActiveEngineSelection::Cloud {
            provider: crate::cloud_stt::CloudProvider::Openai,
            model_name: "gpt-transcribe".to_string(),
        },
        ActiveEngineSelection::Remote {
            server_id: "server".to_string(),
            server_name: "Remote".to_string(),
            host: "127.0.0.1".to_string(),
            port: 47842,
            password: None,
            fingerprint: None,
            plaintext_allowed: false,
        },
    ];

    assert_eq!(ActiveEngineSelection::TinyAsr.route(), "local");
    assert_eq!(selections[0].route(), "local");
    assert_eq!(selections[1].route(), "local");
    assert_eq!(selections[2].route(), "cloud");
    assert_eq!(selections[3].route(), "remote");
}

#[test]
fn failed_history_model_omits_peer_details() {
    for label in ["Example computer", "192.0.2.55:41357", "peer.invalid:41357"] {
        let remote = ActiveEngineSelection::Remote {
            server_id: "fixture".into(),
            server_name: label.into(),
            host: "peer.invalid".into(),
            port: 41357,
            password: None,
            fingerprint: None,
            plaintext_allowed: false,
        };
        assert_eq!(remote.model_name(), label);
        assert_eq!(remote.route(), "remote");
        assert_eq!(remote.failed_history_model(), "Remote");
    }
    for selection in [
        ActiveEngineSelection::Whisper {
            model_name: "base.en".into(),
            model_path: std::path::PathBuf::new(),
        },
        ActiveEngineSelection::Parakeet {
            model_name: "parakeet-tdt-0.6b-v3".into(),
        },
        ActiveEngineSelection::Cloud {
            provider: crate::cloud_stt::CloudProvider::Openai,
            model_name: "gpt-transcribe".into(),
        },
    ] {
        assert_eq!(selection.failed_history_model(), selection.model_name());
    }
}

#[test]
fn explicit_engine_hint_bypasses_active_remote() {
    assert!(!should_use_active_remote(Some("whisper")));
    assert!(!should_use_active_remote(Some("parakeet")));
    assert!(!should_use_active_remote(Some("soniox")));
}

#[test]
fn missing_engine_hint_allows_active_remote() {
    assert!(should_use_active_remote(None));
}

#[test]
fn transcription_watchdog_budget_defaults_to_minimum_for_unknown_duration() {
    assert_eq!(
        transcription_watchdog_budget(None),
        std::time::Duration::from_secs(180)
    );
}

#[test]
fn transcription_watchdog_budget_floors_to_minimum_for_short_audio() {
    assert_eq!(
        transcription_watchdog_budget(Some(10_000)),
        std::time::Duration::from_secs(180)
    );
}

#[test]
fn transcription_watchdog_budget_scales_duration_and_adds_sixty_seconds() {
    assert_eq!(
        transcription_watchdog_budget(Some(60_000)),
        std::time::Duration::from_secs(300)
    );
}

#[test]
fn transcription_watchdog_budget_ceilings_partial_seconds_and_clamps_maximum() {
    assert_eq!(
        transcription_watchdog_budget(Some(60_001)),
        std::time::Duration::from_secs(304)
    );
    assert_eq!(
        transcription_watchdog_budget(Some(600_000)),
        std::time::Duration::from_secs(1800)
    );
}
