use super::{transport, ParakeetClient, ParakeetSidecar, SlotRun, StreamActive};
use crate::parakeet::error::ParakeetError;
use crate::parakeet::messages::{ParakeetCommand, ParakeetResponse, ParakeetStreamEngine};
use crate::transcription::engine_clock::EngineClock;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

fn child(script: &str) -> Result<ParakeetSidecar, ParakeetError> {
    let mut command = Command::new("/bin/sh");
    command
        .args(["-c", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    ParakeetSidecar::start(command)
}

fn start_command() -> ParakeetCommand {
    ParakeetCommand::StartStream {
        model_id: "test".into(),
        model_version: None,
        language: None,
        sample_rate: 16000,
        channels: 1,
        engine: ParakeetStreamEngine::DecodeAhead,
        config: None,
        chunk_ms: None,
        warm: false,
    }
}

#[tokio::test]
async fn preview_report_requires_a_confirmed_drain_and_uses_the_applied_hint() {
    for (reply, drained) in [
        (
            r#"{"type":"stream_final","text":"done","finalDrained":true}"#,
            true,
        ),
        (
            r#"{"type":"stream_final","text":"fallback","finalDrained":false}"#,
            false,
        ),
        (r#"{"type":"stream_final","text":"legacy"}"#, false),
    ] {
        let client = ParakeetClient::new("unused");
        let script = format!(
            r#"read -r line
            echo '{{"type":"stream_started","languageApplied":"nb-NO"}}'
            read -r line; case "$line" in *audio_chunk*) ;; *) exit 1;; esac
            read -r line; case "$line" in *finalize_stream*) echo '{reply}';; *) exit 1;; esac"#
        );
        let stream = client
            .open_stream_with(start_command(), None, |_| {}, async move { child(&script) })
            .await
            .unwrap();
        stream.send_chunk(&[1, 2, 3]).unwrap();
        let report = stream.finalize_report(0).await;
        assert_eq!(report.language_applied.as_deref(), Some("nb-NO"));
        assert_eq!(report.accepted_samples, 3);
        assert_eq!(report.final_text.as_deref(), drained.then_some("done"));
        assert_eq!(report.final_drained, drained);
        assert_eq!(report.has_complete_coverage(), drained);
    }
}

#[tokio::test]
async fn preview_capability_decline_keeps_the_batch_sidecar_alive() {
    let client = ParakeetClient::new("unused");
    let opened = client
        .open_stream_with(start_command(), None, |_| {}, async {
            child(r#"read -r line; echo '{"type":"error","code":"stream_preview_unavailable","message":"legacy install"}'
            read -r line; echo '{"type":"status"}'"#)
        })
        .await;
    assert!(matches!(
        opened,
        Err(ParakeetError::SidecarError { code, .. }) if code == "stream_preview_unavailable"
    ));
    let next = tokio::time::timeout(
        Duration::from_secs(2),
        client.send_holding_slot(
            &ParakeetCommand::Status {},
            None,
            |_, _| {},
            || async { panic!("capability decline retired the batch child") },
        ),
    )
    .await
    .unwrap();
    assert!(matches!(next, Ok(ParakeetResponse::Status { .. })));
}

#[tokio::test]
async fn stopped_warm_cannot_resume_a_queued_or_partial_write() {
    use tokio::io::AsyncReadExt;
    for partial in [false, true] {
        let (mut writer, mut reader) = tokio::io::duplex(1);
        if !partial {
            writer.write_all(b"x").await.unwrap();
        }
        let active = AtomicBool::new(true);
        let (result, byte) = tokio::join!(
            biased;
            transport::write_while_active(&mut writer, b"w\n", || active.load(Ordering::SeqCst)),
            async {
                active.store(false, Ordering::SeqCst);
                reader.read_u8().await.unwrap()
            }
        );
        if partial {
            assert_eq!(byte, b'w');
            assert!(matches!(result, Err(ParakeetError::Terminated)));
        } else {
            assert_eq!(byte, b'x');
            assert!(!result.unwrap());
        }
        drop(writer);
        assert!(reader.read_u8().await.is_err());
    }
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
#[tokio::test]
async fn stop_while_waiting_for_the_slot_prevents_a_late_warm() {
    let client = ParakeetClient::new("unused");
    let mut slot = client.inner.write().await;
    *slot = Some(child(r#"read -r line; echo '{"type":"warmed","warmed":true,"ms":1}'"#).unwrap());
    let active = AtomicBool::new(true);
    let (outcome, ()) = tokio::join!(
        client.send_when_free(&ParakeetCommand::Warmup {}, Duration::from_secs(2), || {
            active.load(Ordering::SeqCst)
        }),
        async {
            tokio::task::yield_now().await;
            active.store(false, Ordering::SeqCst);
            drop(slot);
        }
    );
    assert!(matches!(outcome, SlotRun::Closed));
    assert!(client.inner.read().await.is_some());
}

#[tokio::test]
async fn a_retired_preview_never_starts_a_warm_or_steals_a_new_slot() {
    let client = ParakeetClient::new("unused");
    let active = Arc::new(AtomicBool::new(true));
    let open: StreamActive = {
        let active = active.clone();
        Arc::new(move || active.load(Ordering::SeqCst))
    };
    let stream = client.open_stream_with(start_command(), Some(open.clone()), |_| {}, async {
        child(r#"read -r line; echo '{"type":"stream_started"}'
        read -r line
        case "$line" in *finalize_stream*) echo '{"type":"stream_final","text":"finished"}';; *) exit 1;; esac"#)
    }).await.unwrap();
    active.store(false, Ordering::SeqCst);
    assert_eq!(stream.warmer().warm().await, None);
    assert_eq!(stream.finalize().await.unwrap(), "finished");
    drop(stream);
    let stale = client
        .open_stream_with(start_command(), Some(open), |_| {}, async {
            panic!("retired preview spawned a child")
        })
        .await;
    assert!(matches!(stale, Err(ParakeetError::Terminated)));
}

#[tokio::test]
async fn a_late_open_drains_without_publishing_preview_to_the_next_take() {
    let client = ParakeetClient::new("unused");
    let checks = std::sync::atomic::AtomicUsize::new(0);
    let active: StreamActive = Arc::new(move || checks.fetch_add(1, Ordering::SeqCst) < 2);
    let opened = client
        .open_stream_with(
            start_command(),
            Some(active),
            |_| panic!("retired take emitted a preview"),
            async {
                child(
                    r#"read -r line
        echo '{"type":"stream_partial","text":"","is_confirmed":false}'
        echo '{"type":"stream_started"}'
        read -r line
        case "$line" in *finalize_stream*) ;; *) exit 1;; esac
        echo '{"type":"stream_partial","text":"","is_confirmed":false}'
        echo '{"type":"stream_final","text":""}'
        read -r line; echo '{"type":"status"}'"#,
                )
            },
        )
        .await;
    assert!(matches!(opened, Err(ParakeetError::SidecarError { code, .. }) if code == "cancelled"));
    let next = tokio::time::timeout(
        Duration::from_secs(2),
        client.send_holding_slot(
            &ParakeetCommand::Status {},
            None,
            |_, _| {},
            || async { panic!("healthy child retired") },
        ),
    )
    .await
    .unwrap();
    assert!(matches!(next, Ok(ParakeetResponse::Status { .. })));
}

#[tokio::test]
async fn saturated_preview_cannot_hold_the_next_take_after_stop_or_cancel() {
    for cancel in [false, true] {
        let client = ParakeetClient::new("unused");
        let stream = client
            .open_stream_with(start_command(), None, |_| {}, async {
                child(r#"read -r line; echo '{"type":"stream_started"}'; exec sleep 10"#)
            })
            .await
            .unwrap();
        for _ in 0..128 {
            stream.send_chunk(&[0; 4800]).unwrap();
        }
        let warmer = stream.warmer();
        let blocked = tokio::spawn(async move { warmer.warm().await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        tokio::time::timeout(Duration::from_secs(3), async {
            if cancel {
                stream.cancel();
            } else {
                assert!(matches!(
                    stream.finalize().await,
                    Err(ParakeetError::Timeout { operation, .. }) if operation == "stream_write"
                ));
            }
            assert_eq!(blocked.await.unwrap(), None);
            let next = EngineClock::new()
                .scope(client.send_holding_slot(
                    &ParakeetCommand::Status {},
                    Some(Arc::new(AtomicBool::new(false))),
                    |_, _| {},
                    || async { child(r#"read -r line; echo '{"type":"status"}'"#) },
                ))
                .await;
            assert!(matches!(next, Ok(ParakeetResponse::Status { .. })));
        })
        .await
        .expect("blocked preview retained the engine slot");
    }
}
