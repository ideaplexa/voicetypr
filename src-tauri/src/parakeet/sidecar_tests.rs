use super::{
    dispatch_cancellable, drain_buffered_preview_chunks, extract_json_payload,
    finalize_terminal_command_sequence, is_benign_coreml_shape_probe, parse_response_line,
    request_with_timeout, ParakeetStreamHandle, StreamEnd, StreamTerminalControl,
};
use crate::parakeet::error::ParakeetError;

#[test]
fn sidecar_diagnostics_keep_their_words_but_lose_every_absolute_path() {
    for (raw, kept, private) in [
        (
            "downloadFailed: couldn't write /Users/jane/Library/Application Support/FluidAudio/Models/x.mlmodelc (No space left)",
            "downloadFailed: couldn't write",
            "jane",
        ),
        ("Error at \"/private/var/folders/ab/T/model.bin\": permission denied", "Error at", "folders"),
        ("failed to open '/opt/models/v3' now", "failed to open", "models"),
        ("CoreML error: file:///Volumes/disk/m.mlmodelc missing", "CoreML error:", "Volumes"),
        (r"load failed: C:\Users\jane\AppData\Local\model", "load failed:", "jane"),
        ("cache=~/Library/Caches/x failed", "", "Caches"),
    ] {
        let logged = crate::utils::ring_log::redact_all_paths(raw);
        assert!(logged.starts_with(kept), "{logged}");
        assert!(!logged.contains(private), "{logged}");
    }
}
use crate::parakeet::messages::{ParakeetCommand, ParakeetResponse, SHORT_REQUEST_TIMEOUT_SECS};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

fn test_stream_finalizing() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}

#[tokio::test]
async fn an_interrupted_request_retires_its_child_and_a_clean_one_keeps_it() {
    use super::{HeldSlot, ParakeetClient, ParakeetSidecar};
    let client = ParakeetClient::new("unused");
    for (armed, kept) in [(true, false), (false, true)] {
        let (_events, rx) = tokio::sync::mpsc::channel(1);
        *client.inner.write().await = Some(ParakeetSidecar {
            rx,
            child: None,
            loaded_model: None,
        });
        drop(HeldSlot {
            loading: None,
            guard: Some(client.inner.clone().write_owned().await),
            armed,
        });
        assert_eq!(client.inner.read().await.is_some(), kept);
    }
}

#[tokio::test]
async fn the_next_holder_never_sees_a_finished_load_as_running() {
    use super::{HeldSlot, LoadingModel, ParakeetClient};
    let client = std::sync::Arc::new(ParakeetClient::new("unused"));
    let load = HeldSlot {
        loading: Some(LoadingModel::start(&client.loading_model)),
        guard: Some(client.inner.clone().write_owned().await),
        armed: false,
    };
    assert!(client.is_loading_model());
    let next = {
        let client = client.clone();
        tokio::spawn(async move {
            let _slot = client.inner.clone().write_owned().await;
            client.is_loading_model()
        })
    };

    drop(load);

    assert!(!next.await.unwrap());
}

#[tokio::test(start_paused = true)]
async fn a_cancelled_request_waiting_behind_a_stream_returns_and_sends_nothing() {
    use super::{ParakeetClient, ParakeetError, ParakeetSidecar};
    let client = ParakeetClient::new("unused");
    let (_events, rx) = tokio::sync::mpsc::channel(1);
    *client.inner.write().await = Some(ParakeetSidecar {
        rx,
        child: None,
        loaded_model: None,
    });
    let stream_owner = client.inner.clone().write_owned().await;
    let cancel = Arc::new(AtomicBool::new(false));
    let escape = cancel.clone();

    let (result, ()) = tokio::join!(
        client.send_holding_slot(
            &ParakeetCommand::Status {},
            Some(cancel),
            |_, _| {},
            || async {
                Err(ParakeetError::SpawnError(
                    "no spawn in this test".to_string(),
                ))
            },
        ),
        async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            escape.store(true, Ordering::Relaxed);
        }
    );

    assert!(matches!(
        result,
        Err(ParakeetError::SidecarError { ref code, .. }) if code == "cancelled"
    ));
    assert!(stream_owner.is_some(), "the stream keeps its sidecar");
}

#[tokio::test(start_paused = true)]
async fn a_request_stuck_behind_a_stream_returns_at_its_deadline_and_leaves_the_stream_alone() {
    use super::{ParakeetClient, ParakeetError, ParakeetSidecar};
    let client = ParakeetClient::new("unused");
    let (_events, rx) = tokio::sync::mpsc::channel(1);
    *client.inner.write().await = Some(ParakeetSidecar {
        rx,
        child: None,
        loaded_model: None,
    });
    let stream_owner = client.inner.clone().write_owned().await;

    let result = tokio::time::timeout(
        Duration::from_secs(SHORT_REQUEST_TIMEOUT_SECS * 10),
        client.send_holding_slot(
            &ParakeetCommand::Status {},
            None,
            |_, _| {},
            || async {
                Err(ParakeetError::SpawnError(
                    "no spawn in this test".to_string(),
                ))
            },
        ),
    )
    .await;

    assert!(
        matches!(result, Ok(Err(ParakeetError::Timeout { .. }))),
        "the waiter returns at its own deadline"
    );
    assert!(stream_owner.is_some(), "the stream keeps its sidecar");
}

#[tokio::test(start_paused = true)]
async fn a_dictation_load_queued_behind_a_cold_compile_gets_the_sidecar_when_it_ends() {
    use super::{ParakeetClient, ParakeetError, ParakeetSidecar};
    let client = ParakeetClient::new("unused");
    let (_events, rx) = tokio::sync::mpsc::channel(1);
    *client.inner.write().await = Some(ParakeetSidecar {
        rx,
        child: None,
        loaded_model: None,
    });
    let launch_load = client.inner.clone().write_owned().await;
    let compile = Duration::from_secs(106);
    tokio::spawn(async move {
        tokio::time::sleep(compile).await;
        drop(launch_load);
    });
    let started = tokio::time::Instant::now();

    let result = client
        .send_holding_slot(
            &ParakeetCommand::LoadModel {
                model_id: "parakeet-tdt-0.6b-v3".to_string(),
                model_version: Some("v3".to_string()),
                force_download: Some(false),
                local_path: None,
                cache_dir: None,
                precision: "bf16".to_string(),
                attention: "local".to_string(),
                local_attention_context: 256,
                chunk_duration: None,
                overlap_duration: None,
                eager_unload: None,
            },
            None,
            |_, _| {},
            || async { Err(ParakeetError::SpawnError("reached the sidecar".to_string())) },
        )
        .await;

    assert!(
        matches!(&result, Err(ParakeetError::SpawnError(m)) if m == "reached the sidecar"),
        "the queued load reaches the sidecar instead of timing out: {result:?}"
    );
    assert!(started.elapsed() >= compile);
}

#[test]
fn extract_json_payload_returns_object_slice() {
    let raw = r#"noise before {"type":"status","loadedModel":"parakeet-tdt-0.6b-v2","modelVersion":"v2"}"#;
    assert_eq!(
        extract_json_payload(raw),
        Some(r#"{"type":"status","loadedModel":"parakeet-tdt-0.6b-v2","modelVersion":"v2"}"#)
    );
}

#[test]
fn parse_response_line_accepts_clean_json() {
    let raw = r#"{"type":"status","loadedModel":"parakeet-tdt-0.6b-v2","modelVersion":"v2"}"#;
    let response = parse_response_line(raw).expect("expected valid response");

    match response {
        ParakeetResponse::Status {
            loaded_model,
            model_version,
            ..
        } => {
            assert_eq!(loaded_model.as_deref(), Some("parakeet-tdt-0.6b-v2"));
            assert_eq!(model_version.as_deref(), Some("v2"));
        }
        other => panic!("unexpected response: {:?}", other),
    }
}

#[test]
fn parse_response_line_recovers_json_after_noisy_prefix() {
    let raw = r#"E5RT encountered an STL exception. msg = Failed to PropagateInputTensorShapes: std::runtime_error during type inference for ios17.slice_by_index: zero shape error. {"type":"status","loadedModel":"parakeet-tdt-0.6b-v2","modelVersion":"v2"}"#;
    assert!(is_benign_coreml_shape_probe(raw));
    assert!(!is_benign_coreml_shape_probe(
        "downloadFailed: unauthorized"
    ));
    let response = parse_response_line(raw).expect("expected recovered response");

    match response {
        ParakeetResponse::Status {
            loaded_model,
            model_version,
            ..
        } => {
            assert_eq!(loaded_model.as_deref(), Some("parakeet-tdt-0.6b-v2"));
            assert_eq!(model_version.as_deref(), Some("v2"));
        }
        other => panic!("unexpected response: {:?}", other),
    }
}

#[test]
fn parse_response_line_accepts_progress_events() {
    let raw = r#"{"type":"progress","progress":0.42,"phase":"downloading 1/3"}"#;
    let response = parse_response_line(raw).expect("expected valid response");

    match response {
        ParakeetResponse::Progress { progress, phase } => {
            assert!((progress - 0.42).abs() < f32::EPSILON);
            assert_eq!(phase.as_deref(), Some("downloading 1/3"));
        }
        other => panic!("unexpected response: {:?}", other),
    }
}

#[tokio::test(start_paused = true)]
async fn request_with_timeout_returns_typed_timeout_for_pending_receive() {
    let err = tokio::time::timeout(
        Duration::from_secs(1),
        request_with_timeout(
            "status".to_string(),
            SHORT_REQUEST_TIMEOUT_SECS,
            Duration::from_millis(10),
            std::future::pending::<Result<ParakeetResponse, ParakeetError>>(),
        ),
    )
    .await
    .expect("the request did not time out")
    .expect_err("expected timeout");

    assert!(matches!(
        err,
        ParakeetError::Timeout {
            operation,
            timeout_secs: SHORT_REQUEST_TIMEOUT_SECS,
        } if operation == "status"
    ));
}
#[tokio::test(start_paused = true)]
async fn cancellable_dispatch_enforces_deadline_on_first_attempt_with_cancel_flag() {
    // Reproduces the bug: send_with_progress_and_cancel used to call the
    // sidecar directly (no timed_request) when a cancel_flag was present, so a
    // sidecar that stayed alive but never responded hung forever while still
    // polling cancel. The dispatch must wrap the FIRST attempt in a deadline
    // even with a cancel flag.
    //
    // Fails on the pre-fix code: without the wrap, `make_request`'s pending
    // future never resolves, the outer guard elapses, and `.expect` panics.
    let command = ParakeetCommand::Status {};
    let cancel = Some(Arc::new(AtomicBool::new(false)));
    let make_request = |_is_retry: bool, _cancel: Option<Arc<AtomicBool>>| async move {
        // A sidecar that stays alive but never sends a protocol line.
        std::future::pending::<Result<ParakeetResponse, ParakeetError>>().await
    };

    let result = tokio::time::timeout(
        Duration::from_secs(command.request_timeout_secs() * 2),
        dispatch_cancellable(&command, cancel, make_request),
    )
    .await;

    let err = result
        .expect("dispatch hung — the cancel path's first attempt is not deadline-bounded")
        .expect_err("expected a typed Timeout, not a response");
    let expected = command.request_timeout_secs();
    assert!(matches!(
        err,
        ParakeetError::Timeout { operation, timeout_secs }
            if operation == "status" && timeout_secs == expected
    ));
    assert_eq!(expected, SHORT_REQUEST_TIMEOUT_SECS);
}

#[tokio::test(start_paused = true)]
async fn cancellable_dispatch_enforces_deadline_on_retry_with_cancel_flag() {
    // The retry branch shared the same bug: when the first attempt returned
    // Terminated (sidecar died) the retry also skipped timed_request. With a
    // cancel flag present, a retry that never responds must still hit the
    // deadline rather than hang. Fails on the pre-fix code via the same
    // outer-guard panic as the first-attempt case.
    let command = ParakeetCommand::Status {};
    let cancel = Some(Arc::new(AtomicBool::new(false)));
    let make_request = |is_retry: bool, _cancel: Option<Arc<AtomicBool>>| async move {
        if is_retry {
            std::future::pending::<Result<ParakeetResponse, ParakeetError>>().await
        } else {
            Err(ParakeetError::Terminated)
        }
    };

    let result = tokio::time::timeout(
        Duration::from_secs(command.request_timeout_secs() * 2),
        dispatch_cancellable(&command, cancel, make_request),
    )
    .await;

    let err = result
        .expect("dispatch hung on retry — the cancel path's retry is not deadline-bounded")
        .expect_err("expected a typed Timeout, not a response");
    assert!(matches!(
        err,
        ParakeetError::Timeout { operation, .. } if operation == "status"
    ));
}

#[tokio::test(start_paused = true)]
async fn cancellable_dispatch_preserves_cancel_polling() {
    // The added deadline must NOT mask cancellation: when the (simulated)
    // sidecar honors the cancel flag and aborts, the dispatch surfaces the
    // cancellation promptly instead of waiting the full deadline. Proves the
    // wrap preserves cancel polling rather than always timing out.
    let command = ParakeetCommand::Status {};
    let cancel = Some(Arc::new(AtomicBool::new(true))); // already cancelled
    let make_request = |_is_retry: bool, cancel: Option<Arc<AtomicBool>>| async move {
        if cancel.as_ref().is_some_and(|f| f.load(Ordering::Relaxed)) {
            Err(ParakeetError::SidecarError {
                code: "cancelled".to_string(),
                message: "Cancelled by user".to_string(),
            })
        } else {
            std::future::pending::<Result<ParakeetResponse, ParakeetError>>().await
        }
    };

    let started = tokio::time::Instant::now();
    let err = dispatch_cancellable(&command, cancel, make_request)
        .await
        .expect_err("expected cancellation, not a response");
    // Returned promptly (well before the deadline) — cancel polling wins.
    assert!(started.elapsed() < Duration::from_secs(command.request_timeout_secs()));
    assert!(matches!(
        err,
        ParakeetError::SidecarError { code, .. } if code == "cancelled"
    ));
}

#[tokio::test]
async fn dropping_stream_handle_sends_cancel_on_terminal_channel() {
    let (chunk_tx, _chunk_rx) = tokio::sync::mpsc::channel(4);
    let (terminal_tx, mut terminal_rx) = tokio::sync::mpsc::channel(8);
    let handle = ParakeetStreamHandle {
        coverage: Default::default(),
        warm_tx: tokio::sync::mpsc::channel(1).0,
        chunk_tx,
        terminal_tx,
        stream_finalizing: test_stream_finalizing(),
        final_rx: tokio::sync::Mutex::new(None),
    };

    drop(handle);

    assert_eq!(
        terminal_rx.recv().await,
        Some(StreamTerminalControl::Cancel)
    );
}

#[test]
fn send_chunk_delivers_samples_when_capacity_available() {
    let (chunk_tx, mut chunk_rx) = tokio::sync::mpsc::channel(4);
    let (terminal_tx, _terminal_rx) = tokio::sync::mpsc::channel(8);
    let handle = ParakeetStreamHandle {
        coverage: Default::default(),
        warm_tx: tokio::sync::mpsc::channel(1).0,
        chunk_tx,
        terminal_tx,
        stream_finalizing: test_stream_finalizing(),
        final_rx: tokio::sync::Mutex::new(None),
    };

    handle.send_chunk(&[10, 20, 30]).expect("chunk send");
    assert_eq!(chunk_rx.try_recv().unwrap(), vec![10, 20, 30]);
}

#[test]
fn finalize_sequence_drains_buffered_chunks_before_finalize_command() {
    let (chunk_tx, mut chunk_rx) = tokio::sync::mpsc::channel(8);
    chunk_tx.try_send(vec![1, 2]).unwrap();
    chunk_tx.try_send(vec![3]).unwrap();

    let sequence = finalize_terminal_command_sequence(&mut chunk_rx);

    assert_eq!(sequence.len(), 3);
    assert!(matches!(sequence[0], ParakeetCommand::AudioChunk { .. }));
    assert!(matches!(sequence[1], ParakeetCommand::AudioChunk { .. }));
    assert!(matches!(
        sequence[2],
        ParakeetCommand::FinalizeStream { .. }
    ));
    assert!(chunk_rx.try_recv().is_err());
    assert!(drain_buffered_preview_chunks(&mut chunk_rx).is_empty());
}

#[test]
fn send_chunk_returns_terminated_after_finalize_requested() {
    let (chunk_tx, _chunk_rx) = tokio::sync::mpsc::channel(4);
    let (terminal_tx, _terminal_rx) = tokio::sync::mpsc::channel(8);
    let stream_finalizing = Arc::new(AtomicBool::new(true));
    let handle = ParakeetStreamHandle {
        coverage: Default::default(),
        warm_tx: tokio::sync::mpsc::channel(1).0,
        chunk_tx,
        terminal_tx,
        stream_finalizing,
        final_rx: tokio::sync::Mutex::new(None),
    };

    let err = handle.send_chunk(&[7]).expect_err("after finalize flag");
    assert!(matches!(err, ParakeetError::Terminated));
}

#[test]
fn send_chunk_returns_terminated_when_chunk_channel_closed() {
    let (chunk_tx, chunk_rx) = tokio::sync::mpsc::channel(4);
    drop(chunk_rx);
    let (terminal_tx, _terminal_rx) = tokio::sync::mpsc::channel(8);
    let handle = ParakeetStreamHandle {
        coverage: Default::default(),
        warm_tx: tokio::sync::mpsc::channel(1).0,
        chunk_tx,
        terminal_tx,
        stream_finalizing: test_stream_finalizing(),
        final_rx: tokio::sync::Mutex::new(None),
    };

    let err = handle.send_chunk(&[1]).expect_err("closed chunk channel");
    assert!(matches!(err, ParakeetError::Terminated));
}

#[tokio::test]
async fn full_queue_counts_drops_without_waiting_and_invalidates_coverage() {
    let (final_tx, final_rx) = tokio::sync::oneshot::channel();
    let (chunk_tx, mut chunk_rx) = tokio::sync::mpsc::channel(1);
    let (terminal_tx, _terminal_rx) = tokio::sync::mpsc::channel(8);
    let handle = ParakeetStreamHandle {
        coverage: Default::default(),
        warm_tx: tokio::sync::mpsc::channel(1).0,
        chunk_tx,
        terminal_tx,
        stream_finalizing: test_stream_finalizing(),
        final_rx: tokio::sync::Mutex::new(Some(final_rx)),
    };

    handle.send_chunk(&[1]).expect("first chunk queued");
    handle.send_chunk(&[2, 3]).expect("first overflow");
    handle.send_chunk(&[4, 5, 6]).expect("second overflow");

    assert_eq!(chunk_rx.try_recv().unwrap(), vec![1]);
    assert!(chunk_rx.try_recv().is_err());
    let _ = final_tx.send(Ok(StreamEnd {
        text: "partial coverage".into(),
        final_drained: true,
    }));
    let report = handle.finalize_report(0).await;
    assert_eq!(report.accepted_samples, 1);
    assert_eq!(report.dropped_chunks, 2);
    assert_eq!(report.dropped_samples, 5);
    assert!(report.final_drained);
    assert!(!report.has_complete_coverage());
}

#[tokio::test]
async fn terminal_cancel_reaches_worker_when_chunk_queue_saturated() {
    let (chunk_tx, _chunk_rx) = tokio::sync::mpsc::channel(1);
    let (terminal_tx, mut terminal_rx) = tokio::sync::mpsc::channel(8);
    let handle = ParakeetStreamHandle {
        coverage: Default::default(),
        warm_tx: tokio::sync::mpsc::channel(1).0,
        chunk_tx,
        terminal_tx,
        stream_finalizing: test_stream_finalizing(),
        final_rx: tokio::sync::Mutex::new(None),
    };

    handle.send_chunk(&[99]).expect("saturate preview queue");
    handle.cancel();

    assert_eq!(
        terminal_rx.recv().await,
        Some(StreamTerminalControl::Cancel)
    );
}

#[tokio::test]
async fn terminal_finalize_not_blocked_by_full_chunk_queue() {
    let (chunk_tx, _chunk_rx) = tokio::sync::mpsc::channel(1);
    let (terminal_tx, mut terminal_rx) = tokio::sync::mpsc::channel(8);
    let (final_tx, final_rx) = tokio::sync::oneshot::channel();
    let handle = ParakeetStreamHandle {
        coverage: Default::default(),
        warm_tx: tokio::sync::mpsc::channel(1).0,
        chunk_tx,
        terminal_tx,
        stream_finalizing: test_stream_finalizing(),
        final_rx: tokio::sync::Mutex::new(Some(final_rx)),
    };

    handle.send_chunk(&[1]).expect("fill preview queue");

    let finalize_task = tokio::spawn(async move { handle.finalize_report(1).await });
    assert_eq!(
        terminal_rx.recv().await,
        Some(StreamTerminalControl::Finalize)
    );
    let _ = final_tx.send(Ok(StreamEnd {
        text: "final".into(),
        final_drained: true,
    }));
    let report = finalize_task.await.unwrap();
    assert_eq!(report.final_text.as_deref(), Some("final"));
    assert!(report.final_drained);
    assert_eq!(report.accepted_samples, 1);
    assert_eq!(report.dropped_frames, 1);
    assert!(!report.has_complete_coverage());
}

#[tokio::test]
async fn finalize_consumes_final_rx_once() {
    let (chunk_tx, _) = tokio::sync::mpsc::channel(4);
    let (terminal_tx, mut terminal_rx) = tokio::sync::mpsc::channel(8);
    let (final_tx, final_rx) = tokio::sync::oneshot::channel();
    let handle = Arc::new(ParakeetStreamHandle {
        coverage: Default::default(),
        warm_tx: tokio::sync::mpsc::channel(1).0,
        chunk_tx,
        terminal_tx,
        stream_finalizing: test_stream_finalizing(),
        final_rx: tokio::sync::Mutex::new(Some(final_rx)),
    });

    let drain_terminal = tokio::spawn(async move {
        terminal_rx.recv().await;
    });

    let worker = handle.clone();
    let finalize_task = tokio::spawn(async move { worker.finalize().await });
    let _ = final_tx.send(Ok(StreamEnd {
        text: "once".into(),
        final_drained: true,
    }));
    assert_eq!(finalize_task.await.unwrap().unwrap(), "once");
    let _ = drain_terminal.await;

    assert!(matches!(
        handle.finalize().await,
        Err(ParakeetError::SidecarError { code, .. }) if code == "stream_already_finalized"
    ));
}

#[test]
fn parse_response_line_accepts_diarization_events() {
    let raw =
        r#"{"type":"diarization","segments":[{"speakerId":"speaker_1","start":0.5,"end":2.25}]}"#;
    let response = parse_response_line(raw).expect("expected valid response");

    match response {
        ParakeetResponse::Diarization { segments } => {
            assert_eq!(segments.len(), 1);
            assert_eq!(segments[0].speaker_id, "speaker_1");
            assert!((segments[0].start - 0.5).abs() < f32::EPSILON);
            assert!((segments[0].end - 2.25).abs() < f32::EPSILON);
        }
        other => panic!("unexpected response: {:?}", other),
    }
}

#[test]
fn sidecar_errors_and_warmup_failures_carry_no_path() {
    let raw = r#"{"type":"error","code":"file_not_found","message":"Audio file not found: /Users/maya/rec.wav"}"#;
    match parse_response_line(raw).unwrap() {
        ParakeetResponse::Error { message, .. } => {
            assert_eq!(message, "Audio file not found: [PATH_REDACTED]")
        }
        other => panic!("unexpected response: {:?}", other),
    }
    let raw = r#"{"type":"warmed","warmed":false,"ms":0,"error":"couldn't be saved in ~/Library/Caches/warm.wav"}"#;
    match parse_response_line(raw).unwrap() {
        ParakeetResponse::Warmed { error, .. } => assert_eq!(
            error.as_deref(),
            Some("couldn't be saved in [PATH_REDACTED]")
        ),
        other => panic!("unexpected response: {:?}", other),
    }
}

#[test]
fn parse_response_line_rejects_non_json_output() {
    let err = parse_response_line("definitely not json").expect_err("expected parse failure");
    assert!(matches!(err, ParakeetError::InvalidResponse));
}

#[test]
fn parse_response_line_accepts_transcription() {
    let raw = r#"{"type":"transcription","text":"Hello world","segments":[],"language":"en","duration":1.25}"#;
    let response = parse_response_line(raw).expect("expected valid transcription response");
    match response {
        ParakeetResponse::Transcription { text, duration, .. } => {
            assert_eq!(text, "Hello world");
            assert!((duration.unwrap() - 1.25_f32).abs() < 1e-4);
        }
        other => panic!("unexpected response: {:?}", other),
    }
}

#[test]
fn parse_response_line_rejects_banner_line() {
    let err = parse_response_line("🔄 LOAD MODEL REQUEST")
        .expect_err("expected parse failure for banner");
    assert!(matches!(err, ParakeetError::InvalidResponse));
}

#[test]
fn parse_response_line_recovers_transcription_from_noisy_line() {
    let raw = r#"🔄 LOAD MODEL REQUEST {"type":"transcription","text":"Noisy","segments":[]}"#;
    let response = parse_response_line(raw).expect("expected recovery via extract_json_payload");
    match response {
        ParakeetResponse::Transcription { text, .. } => {
            assert_eq!(text, "Noisy");
        }
        other => panic!("unexpected response: {:?}", other),
    }
}
