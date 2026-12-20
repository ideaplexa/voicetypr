use super::retry::{claim_terminal, retry_resolution};
use super::salvage::readable_audio;
use super::*;

/// A stopped capture shaped like a full disk leaves it: `seconds` of
/// 48 kHz stereo audio, a header whose sizes were never written, and a
/// partial frame at the end.
fn disk_full_capture(data: &Path, seconds: u32) -> (super::super::storage::CaptureFiles, PathBuf) {
    use std::io::{Seek, SeekFrom, Write};
    let files = super::super::storage::CaptureFiles::create(data).unwrap();
    let source = files.audio_path();
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 48_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(&source, spec).unwrap();
    for _ in 0..48_000 * 2 * seconds {
        writer.write_sample(3_i16).unwrap();
    }
    writer.finalize().unwrap();
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .open(&source)
        .unwrap();
    file.seek(SeekFrom::Start(4)).unwrap();
    file.write_all(&[0; 4]).unwrap();
    file.seek(SeekFrom::Start(40)).unwrap();
    file.write_all(&[0; 4]).unwrap();
    file.seek(SeekFrom::End(0)).unwrap();
    file.write_all(&[1, 2, 3]).unwrap();
    files.writer_stopped(false);
    (files, source)
}

#[test]
fn writer_enospc_keeps_partial_take_visible() {
    let data = tempfile::tempdir().unwrap();
    let (files, source) = disk_full_capture(data.path(), 2);
    assert!(!finalized_wav(&source));
    assert_eq!(salvage_stopped_capture(&source), Salvage::Audio(2_000));
    let reader = hound::WavReader::open(&source).unwrap();
    assert_eq!(reader.duration(), 96_000, "every whole frame is kept");
    drop(reader);
    // A writer that may still be running is never repaired under it.
    let (pending, live) = disk_full_capture(data.path(), 1);
    pending.writer_stopped(true);
    assert_eq!(salvage_stopped_capture(&live), Salvage::Unrepaired);
    assert!(!finalized_wav(&live));
    // A take that never got a sample past the header states its loss.
    let empty = super::super::storage::CaptureFiles::create(data.path()).unwrap();
    let header_only = empty.audio_path();
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 48_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    hound::WavWriter::create(&header_only, spec)
        .unwrap()
        .finalize()
        .unwrap();
    empty.writer_stopped(false);
    assert_eq!(salvage_stopped_capture(&header_only), Salvage::Nothing);
    drop((files, pending, empty));
}

#[test]
fn detached_writer_releases_the_take_for_repair_even_when_the_stop_races_it() {
    use super::super::storage::CaptureFiles;
    for late in [true, false] {
        let data = tempfile::tempdir().unwrap();
        let (files, path) = disk_full_capture(data.path(), 1);
        let writer = CaptureFiles::attach_writer(&path).unwrap();
        assert!(!readable_audio(&path));
        assert_eq!(salvage_stopped_capture(&path), Salvage::Unrepaired);
        if late {
            files.writer_stopped(true);
        }
        drop(writer);
        files.writer_stopped(true);
        assert!(!files.writer_pending());
        assert_eq!(salvage_stopped_capture(&path), Salvage::Audio(1000));
    }
}

#[test]
fn one_surviving_frame_is_never_a_zero_audio_loss() {
    use std::io::{Seek, SeekFrom, Write};
    let data = tempfile::tempdir().unwrap();
    let files = super::super::storage::CaptureFiles::create(data.path()).unwrap();
    let source = files.audio_path();
    super::availability_tests::writer(&source)
        .finalize()
        .unwrap();
    files.writer_stopped(false);
    assert_eq!(salvage_stopped_capture(&source), Salvage::Audio(1));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .open(&source)
        .unwrap();
    file.seek(SeekFrom::Start(40)).unwrap();
    file.write_all(&[0; 4]).unwrap();
    drop(file);
    assert_eq!(salvage_stopped_capture(&source), Salvage::Audio(1));
    assert_eq!(hound::WavReader::open(&source).unwrap().duration(), 1);
}

#[test]
fn a_failed_second_header_write_does_not_erase_surviving_samples() {
    use std::io::{Seek, SeekFrom, Write};
    let data = tempfile::tempdir().unwrap();
    let (files, path) = disk_full_capture(data.path(), 1);
    let mut file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_len(44 + 48_000 * 4).unwrap();
    file.seek(SeekFrom::Start(4)).unwrap();
    file.write_all(&(36 + 48_000 * 4_u32).to_le_bytes())
        .unwrap();
    drop(file);
    assert!(!finalized_wav(&path));
    let stopped = judge_stopped_capture(Some(&path), true, false, true, false, false);
    assert_eq!(stopped.keep, Some(RecoveryKind::Incomplete));
    assert_eq!(hound::WavReader::open(&path).unwrap().duration(), 48_000);
    drop(files);
}

#[test]
fn an_incomplete_take_is_kept_with_what_survived_never_delivered() {
    let data = tempfile::tempdir().unwrap();
    let note = |stopped: &StoppedCapture| serde_json::to_value(&stopped.note).unwrap();
    let judge = |path: &Path, disk_full: bool, pending: bool, cancelled: bool| {
        judge_stopped_capture(Some(path), true, disk_full, false, pending, cancelled)
    };
    // A repairable fragment after a full disk or another write error:
    // kept for Retry with how much survived, not transcribed now.
    for (disk_full, kind) in [(true, "disk_full"), (false, "write_failed")] {
        let (files, source) = disk_full_capture(data.path(), 1);
        let stopped = judge(&source, disk_full, false, false);
        assert!(!stopped.lost);
        assert_eq!(stopped.keep, Some(RecoveryKind::Incomplete));
        assert_eq!(
            note(&stopped),
            serde_json::json!({"kind": kind, "captured_ms": 1000})
        );
        assert!(finalized_wav(&source), "the surviving audio is repaired");
        drop(files);
    }
    // A finalized header does not make an incomplete take whole.
    let (files, whole_header) = disk_full_capture(data.path(), 1);
    assert_eq!(salvage_stopped_capture(&whole_header), Salvage::Audio(1000));
    let stopped = judge(&whole_header, false, false, false);
    assert_eq!(stopped.keep, Some(RecoveryKind::Incomplete));
    // Cancelled: nothing is said; the stop path discards the audio.
    let stopped = judge(&whole_header, false, false, true);
    assert!(stopped.note.is_none());
    drop(files);
    // A writer that may still run: kept, never repaired under it.
    let (pending, live) = disk_full_capture(data.path(), 1);
    pending.writer_stopped(true);
    let stopped = judge(&live, true, true, false);
    assert!(!stopped.lost);
    assert_eq!(stopped.keep, Some(RecoveryKind::Incomplete));
    assert_eq!(
        note(&stopped),
        serde_json::json!({"kind": "disk_full", "captured_ms": null})
    );
    assert!(!finalized_wav(&live));
    // No bytes after the header: a stated loss, nothing kept.
    let empty = super::super::storage::CaptureFiles::create(data.path()).unwrap();
    let header_only = empty.audio_path();
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 16_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    hound::WavWriter::create(&header_only, spec)
        .unwrap()
        .finalize()
        .unwrap();
    empty.writer_stopped(false);
    for (disk_full, kind) in [(true, "disk_full"), (false, "write_failed")] {
        let stopped = judge(&header_only, disk_full, false, false);
        assert!(stopped.lost);
        assert_eq!(stopped.keep, None);
        assert_eq!(
            note(&stopped),
            serde_json::json!({"kind": kind, "captured_ms": 0})
        );
    }
    drop((pending, empty));
}

#[test]
fn a_stop_that_only_lost_its_header_sizes_goes_on_whole() {
    let data = tempfile::tempdir().unwrap();
    // Not incomplete: every sample was written; only the sizes are missing.
    let (files, source) = disk_full_capture(data.path(), 1);
    let stopped = judge_stopped_capture(Some(source.as_path()), false, false, true, false, false);
    assert!(!stopped.lost && stopped.keep.is_none() && stopped.note.is_none());
    assert!(finalized_wav(&source));
    // Unfinalized behind a writer that may still run: kept, as before.
    let (pending, live) = disk_full_capture(data.path(), 1);
    pending.writer_stopped(true);
    let stopped = judge_stopped_capture(Some(live.as_path()), false, false, true, true, false);
    assert_eq!(stopped.keep, Some(RecoveryKind::Integrity));
    assert!(stopped.note.is_none());
    // Nothing written and not incomplete: the generic stated loss.
    let empty = super::super::storage::CaptureFiles::create(data.path()).unwrap();
    let header_only = empty.audio_path();
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 16_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    hound::WavWriter::create(&header_only, spec)
        .unwrap()
        .finalize()
        .unwrap();
    empty.writer_stopped(false);
    let stopped = judge_stopped_capture(
        Some(header_only.as_path()),
        false,
        false,
        true,
        false,
        false,
    );
    assert!(stopped.lost);
    assert_eq!(
        serde_json::to_value(&stopped.note).unwrap(),
        serde_json::json!({"kind": "storage_failed"})
    );
    // A clean stop is not judged.
    let stopped = judge_stopped_capture(Some(source.as_path()), false, false, false, false, false);
    assert!(!stopped.lost && stopped.keep.is_none() && stopped.note.is_none());
    drop((files, pending, empty));
}

#[test]
fn kept_take_is_always_in_history() {
    // The kept list (Home and the pill) offers Retry for a stopped take
    // whose header never finalized, instead of "Audio is still finishing"
    // until it expires.
    let data = tempfile::tempdir().unwrap();
    let (files, source) = disk_full_capture(data.path(), 1);
    let mut store = Store::default();
    let recovery = store
        .retain(
            &data.path().join("recovery"),
            &source,
            7,
            RecoveryKind::Incomplete,
        )
        .unwrap();
    assert!(recovery.retry_ready);
    let live = store.live_recoveries(Instant::now());
    assert_eq!(live.len(), 1);
    assert_eq!(live[0]["id"], recovery.id);
    assert_eq!(live[0]["retry_ready"], true);
    assert!(live[0]["expires_in_ms"].as_u64().unwrap() > 0);
    let kept = store.clips[0].path.clone();
    assert!(finalized_wav(&kept));
    drop(files);
    store.clear();
}
#[test]
fn replay_snapshot_checks_expiry_busy_retry_deletion_and_shutdown() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::default();
    let clip = clip(dir.path(), RecoveryKind::CloudFailed);
    let id = clip.recovery.id.clone();
    let expires = clip.expires;
    store.insert(clip).unwrap();
    let now = expires - Duration::from_millis(1234);
    let live = store.live_recoveries(now);
    assert_eq!(live.len(), 1);
    assert_eq!(live[0]["id"], id);
    assert_eq!(live[0]["expires_in_ms"], 1234);
    // Expired, even before the expiry task removes it from the store.
    assert!(store.live_recoveries(expires).is_empty());
    store.clips[0].busy = true;
    assert!(store.live_recoveries(now).is_empty());
    store.complete_retry(&id, false);
    assert_eq!(store.live_recoveries(now).len(), 1);
    store.closed = true;
    assert!(store.live_recoveries(now).is_empty());
    store.closed = false;
    store.complete_retry(&id, true);
    assert!(store.live_recoveries(now).is_empty());
    assert!(store.clips.is_empty());
}

#[tokio::test]
async fn capture_handoff_preserves_no_speech_and_failed_retry_audio_until_bounded_expiry() {
    for kind in [RecoveryKind::NoSpeech, RecoveryKind::CloudFailed] {
        let data = tempfile::tempdir().unwrap();
        let files = super::super::storage::CaptureFiles::create(data.path()).unwrap();
        let source = files.audio_path();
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
        files.writer_stopped(false);
        let mut store = Store::default();
        let recovery = store
            .retain(&data.path().join("recovery"), &source, u64::MAX, kind)
            .unwrap();
        let kept = store.clips[0].path.clone();
        let expires = store.clips[0].expires;
        drop(files);
        assert!(
            !source.exists(),
            "handoff moves, rather than duplicates, capture audio"
        );
        assert!(kept.exists());
        store.expire(expires - Duration::from_millis(1));
        assert!(kept.exists());
        assert_eq!(
            recovery.expires_in_ms,
            if kind == RecoveryKind::NoSpeech {
                30_000
            } else {
                600_000
            }
        );
        store.expire(expires);
        assert!(!kept.exists());
        tokio::time::timeout(Duration::from_secs(15), async {
            while source.parent().unwrap().exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }
}
pub(super) fn clip(dir: &Path, kind: RecoveryKind) -> Clip {
    let id = uuid::Uuid::new_v4().to_string();
    let path = dir.join(&id);
    super::availability_tests::writer(&path).finalize().unwrap();
    Clip {
        origin: Default::default(),
        source: std::sync::Arc::new(Mutex::new(Source::Fresh)),
        _capture_files: None,
        trace: None,
        _trace_lease: None,
        _retry_trace_lease: None,
        recovery: Recovery {
            generation: 1,
            id,
            kind,
            engine_short: "Whisper".into(),
            alt_engine_short: None,
            alt_engine_id: None,
            expires_in_ms: kind.ttl_ms(),
            retry_ready: true,
            retry_failed: false,
            partial: None,
            unsaved: false,
            delivery_issue: None,
            source_changed: false,
        },
        target: path.clone(),
        path,
        retry_generation: None,
        last_failed_retry: None,
        disk: None,
        retry_selection: None,
        expires: Instant::now() + Duration::from_millis(kind.ttl_ms()),
        busy: false,
        retire_after_retry: false,
        announced: false,
        terminal: Default::default(),
    }
}
#[test]
fn a_cloud_origin_can_use_the_sole_installed_model_after_a_switch_to_local() {
    let dir = tempfile::tempdir().unwrap();
    let mut clip = clip(dir.path(), RecoveryKind::CloudFailed);
    clip.origin = super::super::origin::Origin::Cloud("soniox".into());
    let candidate = ("small".to_string(), "whisper".to_string());
    assert_eq!(
        alternative_for(&clip, std::slice::from_ref(&candidate), Some("small")),
        Some(candidate)
    );
}

#[test]
fn recovery_resolution_uses_saved_uuid_after_mapping_eviction() {
    let dir = tempfile::tempdir().unwrap();
    let mut clip = clip(dir.path(), RecoveryKind::CloudFailed);
    clip.recovery.generation = u64::MAX;
    let id = uuid::Uuid::new_v4().to_string();
    clip.trace = Some(crate::observability::Trace {
        generation: u64::MAX,
        id: id.clone(),
        properties: vec![],
    });
    assert!(crate::observability::trace_id(u64::MAX).is_none());
    crate::product_analytics::take_test_captures();
    resolve_clip(&clip, "expired");
    resolve_clip(&clip, "discarded");
    let events = crate::product_analytics::take_test_captures();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0, "recovery_resolved");
    assert_eq!(events[0].2.as_deref(), Some(id.as_str()));
}
#[tokio::test]
async fn explicitly_discarded_retry_has_one_terminal_and_no_failure() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::default();
    let mut clip = clip(dir.path(), RecoveryKind::CloudFailed);
    clip.retry_generation = Some(2);
    clip.busy = true;
    let id = clip.recovery.id.clone();
    let terminal = clip.terminal.clone();
    store.insert(clip).unwrap();
    let (cancel, cancelled) = tokio::sync::watch::channel(false);
    store.active_retry = Some((id, 2, cancel));
    store.discard_generation(2);
    assert_eq!(
        cancellable_retry(cancelled, std::future::pending::<Result<(), String>>()).await,
        Err(RetryError::Cancelled)
    );
    assert!(
        !claim_terminal(&terminal),
        "a second terminal would be emitted"
    );
    assert_eq!(retry_resolution(false, true, false), "discarded");
    assert_eq!(retry_resolution(false, false, false), "retried_failed");
    assert_eq!(retry_resolution(true, false, true), "transcribed_anyway");
}
