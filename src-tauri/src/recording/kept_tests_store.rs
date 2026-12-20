use super::handoff::saved_on_disk;
use super::retry::{claim_terminal, retry_error_message};
use super::tests_capture::clip;
use super::*;

fn registration() -> RetryRegistration {
    let (cancel, cancelled) = tokio::sync::watch::channel(false);
    RetryRegistration {
        generation: 77,
        cancel,
        cancelled,
    }
}
#[tokio::test]
async fn no_speech_retry_at_29s_survives_30s_then_success_or_failure_retires_audio() {
    for succeeds in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::default();
        let mut clip = clip(dir.path(), RecoveryKind::NoSpeech);
        // The 30-second lease has one second left when Retry is accepted.
        clip.expires = Instant::now() + Duration::from_secs(1);
        let deadline = clip.expires;
        let id = clip.recovery.id.clone();
        let path = clip.path.clone();
        store.insert(clip).unwrap();
        let lease = store.lease(&id, true, registration).unwrap();
        assert!(store.clips[0].busy);
        assert_eq!(store.clips[0].retry_generation, Some(77));
        assert_eq!(store.active_retry.as_ref().unwrap().1, 77);
        let (finish, finished) = tokio::sync::oneshot::channel();
        let retry = cancellable_retry(lease.cancelled.clone(), async { finished.await.unwrap() });
        tokio::pin!(retry);
        assert!(tokio::time::timeout(Duration::from_millis(1), &mut retry)
            .await
            .is_err());
        store.expire(deadline);
        assert!(
            path.exists(),
            "expiry removed the accepted retry's original"
        );
        assert!(lease.file.path().exists());
        assert!(!*lease.cancelled.borrow(), "expiry cancelled accepted work");
        assert!(store.live_recoveries(deadline).is_empty());
        assert!(tokio::time::timeout(Duration::from_millis(1), &mut retry)
            .await
            .is_err());
        finish
            .send(if succeeds {
                Ok(())
            } else {
                Err("provider failure".into())
            })
            .unwrap();
        let result = retry.await;
        assert_eq!(
            result,
            if succeeds {
                Ok(())
            } else {
                Err(RetryError::Failed)
            }
        );
        assert!(claim_terminal(&lease.terminal));
        store.complete_retry(&id, succeeds);
        assert!(!path.exists());
        assert!(store.clips.is_empty());
        assert!(store.active_retry.is_none());
        assert!(!claim_terminal(&lease.terminal));
        store.clear();
    }
}
#[test]
fn cap_eviction_preserves_busy_original_unless_retry_succeeds() {
    for succeeds in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::default();
        let first = clip(dir.path(), RecoveryKind::CloudFailed);
        let id = first.recovery.id.clone();
        let path = first.path.clone();
        store.insert(first).unwrap();
        let lease = store.lease(&id, false, registration).unwrap();
        for _ in 0..3 {
            store
                .insert(clip(dir.path(), RecoveryKind::Integrity))
                .unwrap();
        }
        assert_eq!(store.clips.len(), 3);
        assert!(path.exists());
        assert!(!*lease.cancelled.borrow());
        assert!(!store.clips[0].retire_after_retry);
        store.complete_retry(&id, succeeds);
        assert_eq!(path.exists(), !succeeds);
        assert_eq!(store.clips.len(), if succeeds { 2 } else { 3 });
        store.clear();
    }
}
#[test]
fn retired_retry_failure_never_claims_audio_is_still_kept() {
    assert_eq!(
        retry_error_message(RetryError::Failed, false),
        "Retry failed; recording is no longer available"
    );
    assert_eq!(
        retry_error_message(RetryError::Cancelled, false),
        "Retry discarded"
    );
    assert_eq!(
        retry_error_message(RetryError::Failed, true),
        "Retry failed; recording remains available until expiry"
    );
}
#[test]
fn another_retry_cannot_replace_the_accepted_cancellation_registration() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::default();
    store
        .insert(clip(dir.path(), RecoveryKind::CloudFailed))
        .unwrap();
    store
        .insert(clip(dir.path(), RecoveryKind::CloudFailed))
        .unwrap();
    let first = store.clips[0].recovery.id.clone();
    let second = store.clips[1].recovery.id.clone();
    let lease = store.lease(&first, false, registration).unwrap();
    assert_eq!(
        store.lease(&second, false, registration).err().as_deref(),
        Some("Dictation is busy")
    );
    assert_eq!(store.active_retry.as_ref().unwrap().0, first);
    assert!(!*lease.cancelled.borrow());
    store.clear();
}
#[tokio::test]
async fn cancel_pending_retry_then_new_recording_can_stop() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let flag = audio::StopInFlightGuard::flag();
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::default();
    let clip = clip(dir.path(), RecoveryKind::CloudFailed);
    let id = clip.recovery.id.clone();
    store.insert(clip).unwrap();
    retry_setup(flag.clone(), || Ok(())).unwrap();
    let (cancel, cancelled) = tokio::sync::watch::channel(false);
    store.active_retry = Some((id, 2, cancel));
    store.clips[0].retry_generation = Some(2);
    let retry = cancellable_retry(cancelled, std::future::pending::<Result<(), String>>());
    tokio::pin!(retry);
    // Poll the pending decode before Escape/Discard cancels its generation.
    assert!(tokio::time::timeout(Duration::from_millis(1), &mut retry)
        .await
        .is_err());
    assert!(
        !audio::StopInFlightGuard::is_held(&flag),
        "retry must not own capture Stop"
    );
    store.discard_generation(2);
    assert!(tokio::time::timeout(Duration::from_secs(1), retry)
        .await
        .unwrap()
        .is_err());
    // The next take's stop path can acquire the actual StopInFlightGuard.
    let recording = AtomicBool::new(true);
    let stop =
        audio::StopInFlightGuard::try_acquire(flag.clone(), audio::current_recording_generation())
            .expect("next Stop was disabled");
    recording.store(false, Ordering::SeqCst);
    drop(stop);
    assert!(!recording.load(Ordering::SeqCst));
    assert!(!audio::StopInFlightGuard::is_held(&flag));
}
#[tokio::test]
async fn new_take_cancels_retry_and_preserves_the_kept_clip() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::default();
    let mut clip = clip(dir.path(), RecoveryKind::CloudFailed);
    clip.busy = true;
    let id = clip.recovery.id.clone();
    let path = clip.path.clone();
    store.insert(clip).unwrap();
    let (cancel, cancelled) = tokio::sync::watch::channel(false);
    store.active_retry = Some((id.clone(), 2, cancel));
    store.cancel_retry();
    assert!(
        cancellable_retry(cancelled, std::future::pending::<Result<(), String>>())
            .await
            .is_err()
    );
    store.complete_retry(&id, false);
    assert!(path.exists());
    assert!(!store.clips[0].busy);
    store.clear();
}
#[test]
fn failed_storage_handoff_keeps_fallback_until_exit() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("capture.wav");
    std::fs::write(&source, b"capture").unwrap();
    let unavailable = dir.path().join("not-a-directory");
    std::fs::write(&unavailable, b"blocked").unwrap();
    let mut store = Store::default();
    store.fallback.push((source.clone(), None));
    assert!(store
        .retain(&unavailable, &source, 1, RecoveryKind::Integrity)
        .is_err());
    assert!(source.exists());
    assert!(store.clips.is_empty());
    store.clear();
    assert!(!source.exists());
}
#[test]
fn alternative_keeps_model_identifier_separate_from_label() {
    let dir = tempfile::tempdir().unwrap();
    let mut clip = clip(dir.path(), RecoveryKind::RemoteOffline);
    clip.recovery
        .set_alternative(Some(("small.en".into(), "whisper".into())));
    let value = serde_json::to_value(clip.recovery).unwrap();
    assert_eq!(value["alt_engine_short"], "Whisper Small");
    assert_eq!(value["alt_engine_id"], "small.en");
}
#[test]
fn ttl_cap_discard_retry_and_exit_delete_owned_files() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::default();
    let first = clip(dir.path(), RecoveryKind::NoSpeech);
    let path = first.path.clone();
    store.insert(first).unwrap();
    store.expire(Instant::now() + Duration::from_secs(31));
    assert!(!path.exists());
    assert_eq!(RecoveryKind::NoSpeech.ttl_ms(), 30_000);
    assert_eq!(RecoveryKind::CloudFailed.ttl_ms(), 600_000);
    assert!(!saved_on_disk(false, true, RecoveryKind::NoSpeech));
    assert!(!saved_on_disk(false, true, RecoveryKind::MicDroppedEmpty));
    assert!(saved_on_disk(false, true, RecoveryKind::CloudFailed));
    assert!(saved_on_disk(true, true, RecoveryKind::Integrity));
    assert!(saved_on_disk(true, false, RecoveryKind::CloudFailed));
    assert!(!saved_on_disk(true, true, RecoveryKind::NoSpeech));
    assert!(!saved_on_disk(false, false, RecoveryKind::CloudFailed));
    let first = clip(dir.path(), RecoveryKind::CloudFailed);
    let path = first.path.clone();
    store.insert(first).unwrap();
    for _ in 0..3 {
        store
            .insert(clip(dir.path(), RecoveryKind::Integrity))
            .unwrap();
    }
    assert_eq!(store.clips.len(), 3);
    assert!(!path.exists());
    let id = store.clips[0].recovery.id.clone();
    let path = store.clips[0].path.clone();
    store.discard(&id);
    assert!(!path.exists());
    let paths: Vec<_> = store.clips.iter().map(|c| c.path.clone()).collect();
    store.clear();
    assert!(paths.iter().all(|p| !p.exists()));
}
#[test]
fn failed_retry_retains_successful_retry_deletes_and_exit_cleans_leases() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::default();
    let mut clip = clip(dir.path(), RecoveryKind::CloudFailed);
    clip.busy = true;
    let id = clip.recovery.id.clone();
    let path = clip.path.clone();
    store.insert(clip).unwrap();
    store.complete_retry(&id, false);
    assert!(path.exists());
    assert!(!store.clips[0].busy);
    store.complete_retry(&id, true);
    assert!(!path.exists());
    assert!(store.clips.is_empty());
    let lease = dir.path().join("retry-copy.wav");
    std::fs::write(&lease, b"clip").unwrap();
    store.leases.push(lease.clone());
    store.clear();
    assert!(!lease.exists());
}
#[test]
fn discard_retires_only_its_queued_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::default();
    let first = clip(dir.path(), RecoveryKind::NoSpeech);
    let id = first.recovery.id.clone();
    let other = clip(dir.path(), RecoveryKind::CloudFailed);
    let other_id = other.recovery.id.clone();
    store.insert(first).unwrap();
    store.insert(other).unwrap();
    queue_recoveries(&store);
    store.discard(&id);
    assert!(!recovery_is_queued(&id));
    assert!(recovery_is_queued(&other_id));
    store.clear();
    assert!(!recovery_is_queued(&other_id));
}
#[test]
fn successful_retry_retires_queued_recovery_but_failure_preserves_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::default();
    let clip = clip(dir.path(), RecoveryKind::CloudFailed);
    let id = clip.recovery.id.clone();
    store.insert(clip).unwrap();
    queue_recoveries(&store);
    store.complete_retry(&id, false);
    assert!(recovery_is_queued(&id));
    store.complete_retry(&id, true);
    assert!(!recovery_is_queued(&id));
}
#[test]
fn generation_expiry_eviction_and_reset_also_retire_queued_recoveries() {
    for deletion in ["generation", "expiry", "eviction", "reset"] {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::default();
        let first = clip(dir.path(), RecoveryKind::NoSpeech);
        let id = first.recovery.id.clone();
        store.insert(first).unwrap();
        queue_recoveries(&store);
        match deletion {
            "generation" => store.discard_generation(1),
            "expiry" => store.expire(Instant::now() + Duration::from_secs(31)),
            "eviction" => {
                for _ in 0..3 {
                    store
                        .insert(clip(dir.path(), RecoveryKind::Integrity))
                        .unwrap();
                }
            }
            "reset" => store.clear(),
            _ => unreachable!(),
        }
        assert!(!recovery_is_queued(&id), "{deletion}");
        store.clear();
    }
}
fn queue_recoveries(store: &Store) {
    crate::commands::pill_feedback::with_queue_for_test(|queued| {
        for clip in &store.clips {
            queued.push((
                "dictation-recovery",
                serde_json::to_value(&clip.recovery).unwrap(),
            ));
        }
    });
}
fn recovery_is_queued(id: &str) -> bool {
    crate::commands::pill_feedback::with_queue_for_test(|queued| {
        queued.iter().any(|(event, payload)| {
            *event == "dictation-recovery" && payload["id"].as_str() == Some(id)
        })
    })
}
#[test]
fn every_recovery_kind_has_only_safe_metadata_and_the_correct_ttl() {
    let dir = tempfile::tempdir().unwrap();
    for kind in [
        RecoveryKind::CloudFailed,
        RecoveryKind::NetworkOffline,
        RecoveryKind::ModelMissing,
        RecoveryKind::RemoteOffline,
        RecoveryKind::NoSpeech,
        RecoveryKind::Integrity,
        RecoveryKind::MicDroppedEmpty,
    ] {
        let clip = clip(dir.path(), kind);
        let value = serde_json::to_value(&clip.recovery).unwrap();
        assert_eq!(value.as_object().unwrap().len(), 8);
        assert!(value.get("path").is_none());
        assert!(value.get("text").is_none());
        assert_eq!(
            value["expires_in_ms"],
            if kind == RecoveryKind::NoSpeech {
                30_000
            } else {
                600_000
            }
        );
        assert!(uuid::Uuid::parse_str(value["id"].as_str().unwrap()).is_ok());
    }
}

#[test]
fn all_problem_paths_keep_the_wav_and_emit_only_recovery_metadata() {
    use tauri::Listener;
    let dir = tempfile::tempdir().unwrap();
    let app = tauri::test::mock_app();
    let received = std::sync::Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
    let listener = received.clone();
    app.listen_any("dictation-recovery", move |event| {
        listener
            .lock()
            .unwrap()
            .push(serde_json::from_str(event.payload()).unwrap())
    });
    let mut store = Store::default();
    for kind in [
        RecoveryKind::CloudFailed,
        RecoveryKind::NetworkOffline,
        RecoveryKind::ModelMissing,
        RecoveryKind::RemoteOffline,
        RecoveryKind::NoSpeech,
        RecoveryKind::Integrity,
        RecoveryKind::MicDroppedEmpty,
    ] {
        let source = dir.path().join("capture.wav");
        let mut writer = hound::WavWriter::create(
            &source,
            hound::WavSpec {
                channels: 1,
                sample_rate: 16000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        writer.write_sample(1_i16).unwrap();
        writer.finalize().unwrap();
        let recovery = store.retain(dir.path(), &source, 42, kind).unwrap();
        assert!(!source.exists());
        assert!(store.clips[0].path.exists());
        assert_eq!(
            store.clips[0].path.file_stem().unwrap().to_str(),
            Some(recovery.id.as_str())
        );
        emit_recovery(app.handle(), &recovery);
        let mut expected = serde_json::to_value(&recovery).unwrap();
        expected["renderer_epoch"] = 0.into();
        assert_eq!(received.lock().unwrap().last(), Some(&expected));
        store.clear();
    }
    assert_eq!(received.lock().unwrap().len(), 7);
}

#[test]
fn explicit_generation_discard_is_scoped_even_for_retry_audio() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::default();
    let mut older = clip(dir.path(), RecoveryKind::CloudFailed);
    older.recovery.generation = 1;
    let older_path = older.path.clone();
    store.insert(older).unwrap();
    let mut retried = clip(dir.path(), RecoveryKind::CloudFailed);
    retried.recovery.generation = 2;
    retried.retry_generation = Some(3);
    let retry_path = retried.path.clone();
    store.insert(retried).unwrap();
    store.discard_generation(3);
    assert!(!retry_path.exists());
    assert!(older_path.exists());
    store.clear();
}

#[test]
fn live_header_is_not_retryable_until_finalized() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let mut writer = hound::WavWriter::create(
        file.path(),
        hound::WavSpec {
            channels: 1,
            sample_rate: 16000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    writer.write_sample(10_i16).unwrap();
    assert!(!finalized_wav(file.path()));
    writer.finalize().unwrap();
    assert!(finalized_wav(file.path()));
}
