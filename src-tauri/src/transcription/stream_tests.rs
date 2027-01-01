use super::*;
use crate::commands::audio::begin_recording_generation;
use serde_json::json;

fn final_event(session_id: u64, revision: u64) -> TranscriptionStreamEvent {
    TranscriptionStreamEvent::Final {
        session_id,
        revision,
        text: "done".to_string(),
        model: None,
        transcript_language: None,
        duration_ms: None,
    }
}

fn partial_event(session_id: u64, revision: u64) -> TranscriptionStreamEvent {
    TranscriptionStreamEvent::Partial {
        session_id,
        revision,
        committed: String::new(),
        tentative: String::new(),
    }
}

fn error_event(session_id: u64, revision: u64) -> TranscriptionStreamEvent {
    TranscriptionStreamEvent::Error {
        session_id,
        revision,
        error: "boom".to_string(),
    }
}

#[test]
fn stale_session_is_dropped() {
    let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let stale_session = begin_recording_generation();
    let current_session = begin_recording_generation();
    let mut gate = StreamSessionGate::from_current_recording_generation();

    assert_eq!(gate.active_session_id(), current_session);
    assert_eq!(
        gate.admit(&final_event(stale_session, 1)),
        Admit::StaleSession
    );
    assert_eq!(gate.last_revision(), None);
}

#[test]
fn revision_ordering_rejects_stale_and_allows_forward_gaps() {
    let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let session_id = begin_recording_generation();
    let mut gate = StreamSessionGate::new(session_id);

    // Non-terminal Partials so the gate stays open across the revision checks.
    assert_eq!(gate.admit(&partial_event(session_id, 3)), Admit::Accept);
    assert_eq!(gate.last_revision(), Some(3));
    assert_eq!(
        gate.admit(&partial_event(session_id, 3)),
        Admit::StaleRevision
    );
    assert_eq!(
        gate.admit(&partial_event(session_id, 2)),
        Admit::StaleRevision
    );
    assert_eq!(gate.admit(&partial_event(session_id, 8)), Admit::Accept);
    assert_eq!(gate.last_revision(), Some(8));
}

#[test]
fn terminal_event_closes_the_gate_against_late_partials() {
    let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let session_id = begin_recording_generation();
    let mut gate = StreamSessionGate::new(session_id);

    assert_eq!(gate.admit(&partial_event(session_id, 1)), Admit::Accept);
    // A terminal Final closes the session.
    assert_eq!(gate.admit(&final_event(session_id, 2)), Admit::Accept);
    // Any later event — even a same-session, higher-revision Partial from a preview
    // decode still in flight at stop — is now rejected as Closed.
    assert_eq!(gate.admit(&partial_event(session_id, 3)), Admit::Closed);
    assert_eq!(gate.admit(&final_event(session_id, 4)), Admit::Closed);
}

#[test]
fn error_event_is_terminal_and_closes_the_gate() {
    let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let session_id = begin_recording_generation();
    let mut gate = StreamSessionGate::new(session_id);

    assert_eq!(gate.admit(&partial_event(session_id, 1)), Admit::Accept);
    // An Error ends the session (executor falls back to the batch/REST result).
    assert_eq!(gate.admit(&error_event(session_id, 2)), Admit::Accept);
    assert_eq!(gate.admit(&partial_event(session_id, 3)), Admit::Closed);
}

#[test]
fn tentative_only_partial_revisions_are_admitted_and_stale_revisions_rejected() {
    let session_id = 41;
    let mut gate = StreamSessionGate::new(session_id);
    let tentative = |revision| TranscriptionStreamEvent::Partial {
        session_id,
        revision,
        committed: String::new(),
        tentative: "こんにちは、世界！".to_string(),
    };

    assert_eq!(gate.admit(&tentative(1)), Admit::Accept);
    assert_eq!(gate.admit(&tentative(2)), Admit::Accept);
    assert_eq!(gate.admit(&tentative(2)), Admit::StaleRevision);
    assert_eq!(gate.admit(&tentative(1)), Admit::StaleRevision);
    assert_eq!(gate.admit(&final_event(session_id, 3)), Admit::Accept);
    assert_eq!(gate.admit(&tentative(4)), Admit::Closed);
}

#[test]
fn committed_monotonicity_accepts_growth_and_rejects_shrink_or_rewrite() {
    assert!(StreamSessionGate::assert_committed_monotonic("", "hello"));
    assert!(StreamSessionGate::assert_committed_monotonic(
        "hello",
        "hello world"
    ));
    assert!(StreamSessionGate::assert_committed_monotonic("é", "éclair"));
    assert!(StreamSessionGate::assert_committed_monotonic(
        "日本",
        "日本語"
    ));
    assert!(StreamSessionGate::assert_committed_monotonic(
        "hello 😀",
        "hello 😀!"
    ));

    assert!(!StreamSessionGate::assert_committed_monotonic(
        "hello", "hell"
    ));
    assert!(!StreamSessionGate::assert_committed_monotonic(
        "hello", "hullo"
    ));
    assert!(!StreamSessionGate::assert_committed_monotonic("é", "e"));
    assert!(!StreamSessionGate::assert_committed_monotonic(
        "日本語",
        "日本"
    ));
    assert!(!StreamSessionGate::assert_committed_monotonic("😀", "😃"));
}

#[test]
fn committed_monotonicity_rejects_non_char_boundary_prefix_lengths() {
    assert!(!StreamSessionGate::assert_committed_monotonic("é", "é"));
    assert!(!StreamSessionGate::assert_committed_monotonic("😀", "a😀"));
}

#[test]
fn capability_shape_for_every_current_engine() {
    assert_eq!(
        EngineStreamCapabilities::for_platform(ProviderEngine::Parakeet, "windows"),
        EngineStreamCapabilities::PARAKEET,
    );
    assert_eq!(
        EngineStreamCapabilities::for_platform(ProviderEngine::Parakeet, "linux"),
        EngineStreamCapabilities::FINAL_ONLY,
    );
    assert_eq!(
        EngineStreamCapabilities::for_platform(ProviderEngine::Parakeet, "macos"),
        EngineStreamCapabilities::PARAKEET,
    );
    // Whisper streams via decode-ahead (plan 032, no endpointing); Parakeet via
    // the sidecar decode-ahead engine (plan 051, same shape). Soniox realtime
    // streaming (plan 043) is result-authoritative (plan 043b): WS-final is the
    // pasted text; REST-on-WAV runs only as fallback. Deepgram realtime streaming
    // (plan 044) mirrors Soniox's stance. The rest are final-only.
    for local_decode_ahead in [
        ProviderEngine::Whisper,
        ProviderEngine::Parakeet,
        ProviderEngine::TinyAsr,
    ] {
        if local_decode_ahead == ProviderEngine::Parakeet
            && !cfg!(any(target_os = "macos", target_os = "windows"))
        {
            continue;
        }
        assert_eq!(
            EngineStreamCapabilities::for_engine(local_decode_ahead),
            EngineStreamCapabilities {
                supports_streaming: true,
                supports_committed_prefix: true,
                supports_tentative_tail: true,
                supports_endpointing: false,
                final_only: false,
            },
            "{local_decode_ahead:?}"
        );
    }
    assert_eq!(
        EngineStreamCapabilities::for_engine(ProviderEngine::Soniox),
        EngineStreamCapabilities {
            supports_streaming: true,
            supports_committed_prefix: true,
            supports_tentative_tail: true,
            supports_endpointing: true,
            final_only: false,
        },
    );
    assert_eq!(
        EngineStreamCapabilities::for_engine(ProviderEngine::Deepgram),
        EngineStreamCapabilities {
            supports_streaming: true,
            supports_committed_prefix: true,
            supports_tentative_tail: true,
            supports_endpointing: true,
            final_only: false,
        },
    );
    assert_eq!(
        EngineStreamCapabilities::for_engine(ProviderEngine::Muse),
        EngineStreamCapabilities {
            supports_streaming: true,
            supports_committed_prefix: true,
            supports_tentative_tail: false,
            supports_endpointing: true,
            final_only: false,
        },
    );

    assert_eq!(
        EngineStreamCapabilities::for_engine(ProviderEngine::AssemblyAi),
        EngineStreamCapabilities::ASSEMBLYAI,
    );
    assert_eq!(
        EngineStreamCapabilities::ASSEMBLYAI,
        EngineStreamCapabilities {
            supports_streaming: true,
            supports_committed_prefix: true,
            supports_tentative_tail: true,
            supports_endpointing: true,
            final_only: false,
        },
    );

    assert_eq!(
        EngineStreamCapabilities::COHERE_NANO_PREVIEW,
        EngineStreamCapabilities {
            supports_streaming: true,
            supports_committed_prefix: false,
            supports_tentative_tail: true,
            supports_endpointing: false,
            final_only: false,
        }
    );
    assert!(EngineStreamCapabilities::for_engine(ProviderEngine::Remote).supports_streaming);
    let final_only_engines = [
        ProviderEngine::Openai,
        ProviderEngine::Groq,
        ProviderEngine::Cohere,
    ];
    for engine in final_only_engines {
        assert_eq!(
            EngineStreamCapabilities::for_engine(engine),
            EngineStreamCapabilities::FINAL_ONLY,
            "{engine:?}"
        );
    }
}

#[test]
fn serde_round_trips_started_with_snake_case_tag() {
    let event = TranscriptionStreamEvent::Started {
        session_id: 7,
        engine: "whisper".to_string(),
        revision: 0,
    };

    let value = serde_json::to_value(&event).unwrap();
    assert_eq!(
        value,
        json!({
            "type": "started",
            "session_id": 7,
            "engine": "whisper",
            "revision": 0
        })
    );
    assert_eq!(
        serde_json::from_value::<TranscriptionStreamEvent>(value).unwrap(),
        event
    );
}

#[test]
fn serde_round_trips_partial_with_snake_case_tag() {
    let event = TranscriptionStreamEvent::Partial {
        session_id: 7,
        revision: 1,
        committed: "hello ".to_string(),
        tentative: "wor".to_string(),
    };

    let value = serde_json::to_value(&event).unwrap();
    assert_eq!(
        value,
        json!({
            "type": "partial",
            "session_id": 7,
            "revision": 1,
            "committed": "hello ",
            "tentative": "wor"
        })
    );
    assert_eq!(
        serde_json::from_value::<TranscriptionStreamEvent>(value).unwrap(),
        event
    );
}

#[test]
fn serde_round_trips_final_with_snake_case_tag() {
    let event = TranscriptionStreamEvent::Final {
        session_id: 7,
        revision: 2,
        text: "hello world".to_string(),
        model: None,
        transcript_language: None,
        duration_ms: None,
    };

    let value = serde_json::to_value(&event).unwrap();
    assert_eq!(
        value,
        json!({
            "type": "final",
            "session_id": 7,
            "revision": 2,
            "text": "hello world"
        })
    );
    assert_eq!(
        serde_json::from_value::<TranscriptionStreamEvent>(value).unwrap(),
        event
    );
}

#[test]
fn serde_round_trips_cancelled_with_snake_case_tag() {
    let event = TranscriptionStreamEvent::Cancelled {
        session_id: 7,
        revision: 3,
    };

    let value = serde_json::to_value(&event).unwrap();
    assert_eq!(
        value,
        json!({
            "type": "cancelled",
            "session_id": 7,
            "revision": 3
        })
    );
    assert_eq!(
        serde_json::from_value::<TranscriptionStreamEvent>(value).unwrap(),
        event
    );
}

#[test]
fn serde_round_trips_error_with_snake_case_tag() {
    let event = TranscriptionStreamEvent::Error {
        session_id: 7,
        revision: 4,
        error: "transcription failed".to_string(),
    };

    let value = serde_json::to_value(&event).unwrap();
    assert_eq!(
        value,
        json!({
            "type": "error",
            "session_id": 7,
            "revision": 4,
            "error": "transcription failed"
        })
    );
    assert_eq!(
        serde_json::from_value::<TranscriptionStreamEvent>(value).unwrap(),
        event
    );
}
