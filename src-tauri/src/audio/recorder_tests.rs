use super::stream::{convert_f32_bounded, convert_i16_bounded, convert_u16_bounded};
use super::writer::{
    chunk_capacity_for, enqueue_writer_chunk, join_stream_tap_bounded, join_writer_bounded,
    next_writer_action, sane_max_frames, u16_to_f32, u16_to_i16, write_block, write_failure,
    writer_pool_capacities, WriterAction, WriterMsg, CHUNK_CAPACITY_MIN, CHUNK_FALLBACK_FRAMES,
    CHUNK_POOL_SLACK, MAX_REASONABLE_CALLBACK_FRAMES, RECYCLE_CHANNEL_CAPACITY,
    WRITER_POOL_MAX_BYTES, WRITER_QUEUE_CAPACITY,
};
use super::*;
use crate::audio::stream_tap::StreamTapWorkerSummary;

/// A disk that refuses every write with `error` (an OS error code, or
/// "storage full" when `None`) while `full` is set.
struct Disk {
    data: std::io::Cursor<Vec<u8>>,
    full: std::rc::Rc<std::cell::Cell<bool>>,
    error: Option<i32>,
}
impl std::io::Write for Disk {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.full.get() {
            return Err(match self.error {
                Some(code) => std::io::Error::from_raw_os_error(code),
                None => std::io::ErrorKind::StorageFull.into(),
            });
        }
        std::io::Write::write(&mut self.data, buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl std::io::Seek for Disk {
    fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        std::io::Seek::seek(&mut self.data, pos)
    }
}
fn disk_writer() -> (hound::WavWriter<Disk>, std::rc::Rc<std::cell::Cell<bool>>) {
    disk_writer_with(None)
}
fn disk_writer_failing_with(
    code: i32,
) -> (hound::WavWriter<Disk>, std::rc::Rc<std::cell::Cell<bool>>) {
    disk_writer_with(Some(code))
}
fn disk_writer_with(
    error: Option<i32>,
) -> (hound::WavWriter<Disk>, std::rc::Rc<std::cell::Cell<bool>>) {
    let full = std::rc::Rc::new(std::cell::Cell::new(false));
    let disk = Disk {
        data: std::io::Cursor::new(Vec::new()),
        full: full.clone(),
        error,
    };
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 48_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    (hound::WavWriter::new(disk, spec).unwrap(), full)
}

#[test]
fn a_full_disk_write_is_a_disk_full_stop_with_audio_on_disk() {
    let full = std::io::Error::from_raw_os_error(if cfg!(windows) { 112 } else { 28 });
    let error = write_failure(&hound::Error::IoError(full));
    assert!(stop_error_is_disk_full(&error));
    assert!(!stop_error_is_unfinalized(&error));
    assert!(!stop_error_is_integrity_failure(&error));
    assert!(stop_error_is_incomplete(&error));
    let io = std::io::Error::from_raw_os_error(5); // EIO
    let other = write_failure(&hound::Error::IoError(io));
    assert!(stop_error_is_incomplete(&other));
    assert!(!stop_error_is_disk_full(&other));

    // The disk fills mid-take: the write fails with the disk-full reason,
    // and that reason survives the finalize that fails after it.
    let (mut writer, disk_full) = disk_writer();
    let chunk = vec![7_i16; 960];
    assert_eq!(write_block(&mut writer, &chunk), Ok(()));
    disk_full.set(true);
    let error = write_block(&mut writer, &chunk).unwrap_err();
    assert!(stop_error_is_disk_full(&error));
    assert_eq!(finish_writer(writer, Some(error.clone())), Err(error));

    // A disk that fills between the last write and the header's sizes.
    let (mut writer, disk_full) = disk_writer();
    assert_eq!(write_block(&mut writer, &chunk), Ok(()));
    disk_full.set(true);
    let error = finish_writer(writer, None).unwrap_err();
    assert!(stop_error_is_disk_full(&error), "{error}");
    assert!(stop_error_is_incomplete(&error));

    // A whole take that writes and finalizes cleanly is complete.
    let (mut writer, _) = disk_writer();
    assert_eq!(write_block(&mut writer, &chunk), Ok(()));
    assert_eq!(finish_writer(writer, None), Ok(()));
}

#[test]
fn quota_and_platform_disk_full_codes_are_not_generic_write_failures() {
    #[cfg(windows)]
    let full_codes: &[i32] = &[39, 112];
    #[cfg(unix)]
    let full_codes: &[i32] = &[libc::ENOSPC, libc::EDQUOT];
    for code in full_codes {
        let error = write_failure(&hound::Error::IoError(std::io::Error::from_raw_os_error(
            *code,
        )));
        assert!(stop_error_is_disk_full(&error), "code {code}: {error}");
        assert!(stop_error_is_incomplete(&error), "code {code}: {error}");
    }
    for kind in [
        std::io::ErrorKind::StorageFull,
        std::io::ErrorKind::QuotaExceeded,
    ] {
        let error = write_failure(&hound::Error::IoError(std::io::Error::new(
            kind,
            "disk full",
        )));
        assert!(stop_error_is_disk_full(&error), "{error}");
    }
    let eio = write_failure(&hound::Error::IoError(std::io::Error::from_raw_os_error(5)));
    assert!(!stop_error_is_disk_full(&eio));
    assert!(stop_error_is_incomplete(&eio));
}

#[test]
fn an_enospc_write_requests_an_immediate_stop_without_post_roll() {
    let code = if cfg!(windows) { 112 } else { 28 };
    let (mut writer, failing) = disk_writer_failing_with(code);
    let (stop_tx, stop_rx) = mpsc::channel();
    let chunk = vec![7_i16; 960];

    write_block_or_stop(&mut writer, &chunk, &stop_tx).unwrap();
    assert!(matches!(stop_rx.try_recv(), Err(mpsc::TryRecvError::Empty)));

    failing.set(true);
    let error = write_block_or_stop(&mut writer, &chunk, &stop_tx).unwrap_err();
    assert!(stop_error_is_disk_full(&error), "{error}");
    assert!(matches!(
        stop_rx.try_recv(),
        Ok(RecorderCommand::Stop { post_roll }) if post_roll.is_zero()
    ));
}

#[test]
fn a_write_error_after_good_writes_is_an_incomplete_take_whatever_finalize_does() {
    // EIO after the first chunks: the take is incomplete even though the
    // header then finalizes, so its prefix is never pasted as the take.
    let (mut writer, failing) = disk_writer_failing_with(5);
    let chunk = vec![7_i16; 960];
    assert_eq!(write_block(&mut writer, &chunk), Ok(()));
    assert_eq!(write_block(&mut writer, &chunk), Ok(()));
    failing.set(true);
    let error = write_block(&mut writer, &chunk).unwrap_err();
    failing.set(false);
    assert_eq!(
        finish_writer(writer, Some(error.clone())),
        Err(error.clone())
    );
    assert!(stop_error_is_incomplete(&error));
    assert!(!stop_error_is_disk_full(&error));
    assert!(!stop_error_is_integrity_failure(&error));
    // EIO at finalize alone (buffered samples may be lost): incomplete.
    let (mut writer, failing) = disk_writer_failing_with(5);
    assert_eq!(write_block(&mut writer, &chunk), Ok(()));
    failing.set(true);
    let error = finish_writer(writer, None).unwrap_err();
    assert!(stop_error_is_incomplete(&error), "{error}");
    assert!(!stop_error_is_disk_full(&error));
}
/// A capture file on a real (temp) disk whose writes fail with an OS
/// error code while `failing` holds one.
struct FailingFile {
    file: std::fs::File,
    failing: std::rc::Rc<std::cell::Cell<Option<i32>>>,
}
impl std::io::Write for FailingFile {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self.failing.get() {
            Some(code) => Err(std::io::Error::from_raw_os_error(code)),
            None => std::io::Write::write(&mut self.file, buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        std::io::Write::flush(&mut self.file)
    }
}
impl std::io::Seek for FailingFile {
    fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        std::io::Seek::seek(&mut self.file, pos)
    }
}

/// One second of good chunks through the writer worker's own write and
/// finish steps, then, with `code`, a chunk the disk refuses and a header
/// written unless `finalize_fails`. Returns what the worker returns.
fn take_on_disk(
    path: &std::path::Path,
    code: Option<i32>,
    finalize_fails: bool,
) -> Result<(), String> {
    let failing = std::rc::Rc::new(std::cell::Cell::new(None));
    let file = FailingFile {
        file: std::fs::File::create(path).unwrap(),
        failing: failing.clone(),
    };
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 48_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::new(file, spec).unwrap();
    let chunk = vec![7_i16; 960];
    for _ in 0..100 {
        assert_eq!(write_block(&mut writer, &chunk), Ok(()));
    }
    let mut write_error = None;
    if let Some(code) = code {
        failing.set(Some(code));
        write_error = Some(write_block(&mut writer, &chunk).unwrap_err());
        if !finalize_fails {
            failing.set(None);
        }
    }
    finish_writer(writer, write_error)
}

/// A take cut short after a second of good audio is kept once, with one
/// note, as exactly the frames that reached the disk; never transcribed.
fn assert_cut_short_take_is_kept(code: i32, finalize_fails: bool, note: &str) {
    let data = tempfile::tempdir().unwrap();
    let files = crate::recording::storage::CaptureFiles::create(data.path()).unwrap();
    let path = files.audio_path();
    let error = take_on_disk(&path, Some(code), finalize_fails).unwrap_err();
    files.writer_stopped(false);
    assert!(stop_error_is_incomplete(&error), "{error}");
    let stopped = crate::recording::kept::judge_stopped_capture(
        Some(&path),
        stop_error_is_incomplete(&error),
        stop_error_is_disk_full(&error),
        stop_error_is_unfinalized(&error),
        crate::recording::storage::writer_may_be_running(&error),
        false,
    );
    assert!(stopped.ends_before_delivery());
    assert!(!stopped.lost);
    assert_eq!(
        stopped.keep,
        Some(crate::recording::island::RecoveryKind::Incomplete)
    );
    assert_eq!(
        serde_json::to_value(&stopped.note).unwrap(),
        serde_json::json!({"kind": note, "captured_ms": 1000})
    );
    let mut kept = hound::WavReader::open(&path).unwrap();
    assert_eq!(kept.duration(), 48_000);
    assert!(kept.samples::<i16>().all(|sample| sample.unwrap() == 7));
}

#[test]
fn an_eio_after_good_writes_with_a_clean_finalize_is_kept_never_delivered() {
    assert_cut_short_take_is_kept(5, false, "write_failed");
}

#[test]
fn a_full_disk_after_good_writes_is_kept_never_delivered() {
    assert_cut_short_take_is_kept(if cfg!(windows) { 112 } else { 28 }, true, "disk_full");
}

#[test]
fn the_take_after_an_incomplete_stop_records_and_delivers_whole() {
    let data = tempfile::tempdir().unwrap();
    let mut recorder = AudioRecorder::new();
    let mut take = |code: Option<i32>| {
        let files = crate::recording::storage::CaptureFiles::create(data.path()).unwrap();
        let path = files.audio_path();
        assert!(!recorder.is_recording());
        let (stop_tx, _stop_rx) = mpsc::channel::<RecorderCommand>();
        let worker_path = path.clone();
        let thread_handle = spawn_worker(move |_| {
            take_on_disk(&worker_path, code, false)?;
            Ok::<String, String>("Recording stopped".to_string())
        });
        *recorder.recording_handle.lock().unwrap() = Some(RecordingHandle {
            stop_tx,
            thread_handle,
            capture_metrics: recorder.last_capture_metrics.clone(),
        });
        let result = recorder.stop_recording();
        files.writer_stopped(false);
        assert!(!recorder.is_recording());
        (result, path, files)
    };
    let (first, _, _first_files) = take(Some(5));
    assert!(stop_error_is_incomplete(&first.unwrap_err()));
    let (next, path, _next_files) = take(None);
    assert_eq!(next, Ok("Recording stopped".to_string()));
    assert_eq!(hound::WavReader::open(&path).unwrap().duration(), 48_000);
}

#[test]
fn readiness_waits_for_first_callback_flag() {
    let flag = AtomicBool::new(false);
    let (tx, rx) = oneshot::channel();
    let mut tx = Some(tx);
    let started_at = Instant::now();
    assert_eq!(report_first_callback(&flag, &mut tx, started_at), None);
    assert!(tx.is_some());
    flag.store(true, Ordering::SeqCst);
    let elapsed = report_first_callback(&flag, &mut tx, started_at).unwrap();
    assert!(tx.is_none());
    assert!(
        matches!(rx.blocking_recv(), Ok(RecordingReadiness::Ready { first_audio_ms }) if first_audio_ms == elapsed)
    );
}

#[test]
fn forced_start_error_reports_failed_once() {
    let (tx, rx) = oneshot::channel();
    let mut reporter = ReadinessReporter { tx: Some(tx) };
    control::report_start_failure(&mut reporter.tx, "device failed");
    drop(reporter);
    assert!(
        matches!(rx.blocking_recv(), Ok(RecordingReadiness::Failed(error)) if error == "device failed")
    );
}

#[test]
fn first_callback_racing_writer_stop_does_not_report_a_microphone_failure() {
    let first = AtomicBool::new(false);
    let (tx, rx) = oneshot::channel();
    let mut reporter = ReadinessReporter { tx: Some(tx) };
    let started = Instant::now();
    assert!(report_first_callback(&first, &mut reporter.tx, started).is_none());
    first.store(true, Ordering::SeqCst);
    reporter.stopped_before_ready(&first, started);
    drop(reporter);
    assert!(matches!(
        rx.blocking_recv(),
        Ok(RecordingReadiness::Ready { .. })
    ));
}

#[tokio::test]
#[serial_test::serial(headless_arm)]
async fn wav_open_enospc_reaches_readiness_as_disk_full_not_drop_mic_error() {
    let generation = u64::MAX - 23;
    let feed = FileFeed::new(vec![0.0; FRAME_SAMPLES]);
    let armed = crate::recording::headless::arm(crate::recording::headless::Spec {
        feed: feed.clone(),
        engine: None,
        model: None,
        stall_ms: None,
        faults: crate::recording::headless::Faults {
            capture_open: true,
            ..Default::default()
        },
        persist: false,
    })
    .expect("one headless take can arm");
    crate::recording::headless::bind(generation);
    assert_eq!(armed.generation(), Some(generation));

    let data = tempfile::tempdir().unwrap();
    let path = data.path().join("open.wav");
    let mut recorder = AudioRecorder::new();
    recorder.set_file_feed(feed);
    let interrupt = CaptureInterrupt::default();
    let readiness_rx = recorder
        .start_recording(
            path.to_str().unwrap(),
            None,
            false,
            generation,
            interrupt.clone(),
            Arc::new(|| false),
            None,
            Instant::now(),
        )
        .unwrap();
    let readiness = tokio::time::timeout(
        Duration::from_secs(5),
        wait_for_readiness(readiness_rx, &interrupt),
    )
    .await
    .unwrap();
    let Some(RecordingReadiness::Failed(error)) = readiness else {
        panic!("the faulted WAV open must report a start failure");
    };
    assert!(stop_error_is_disk_full(&error), "{error}");
    assert_ne!(error, "Microphone initialization failed");
    assert!(!path.exists());
    let stop_error = recorder.stop_recording().unwrap_err();
    assert!(stop_error_is_disk_full(&stop_error), "{stop_error}");
    crate::recording::headless::settled(generation);
    crate::recording::headless::finish(generation);
}

#[test]
fn a_writer_panic_drives_stop_without_another_user_press() {
    let (stop, rx) = mpsc::channel();
    let data = tempfile::tempdir().unwrap();
    let files = crate::recording::storage::CaptureFiles::create(data.path()).unwrap();
    let path = files.audio_path();
    let output = path.clone();
    let handle = spawn_worker(move |_| -> Result<(), String> {
        let _writer_guard = crate::recording::storage::CaptureFiles::attach_writer(&output);
        let mut writer = hound::WavWriter::create(
            &output,
            hound::WavSpec {
                channels: 1,
                sample_rate: 16_000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        let _stop_on_panic = control::StopOnWriterPanic(&stop);
        write_block(&mut writer, &[1; 1600]).unwrap();
        panic!("injected writer panic");
    });
    let error = join_writer_bounded(handle, Duration::from_secs(2)).unwrap_err();
    assert!(stop_error_is_incomplete(&error));
    assert!(
        matches!(rx.try_recv(), Ok(RecorderCommand::Stop { post_roll }) if post_roll.is_zero())
    );
    assert!(!files.writer_pending());
    assert_eq!(hound::WavReader::open(path).unwrap().duration(), 1600);
}

#[test]
fn early_worker_exit_reports_failed() {
    let (tx, rx) = oneshot::channel();
    drop(ReadinessReporter { tx: Some(tx) });
    assert!(
        matches!(rx.blocking_recv(), Ok(RecordingReadiness::Failed(error)) if error == "Microphone initialization failed")
    );
}

#[test]
fn next_writer_action_writes_chunk() {
    assert!(matches!(
        next_writer_action(Ok(WriterMsg::Chunk(vec![1, 2, 3])), false),
        WriterAction::Write(s) if s == vec![1, 2, 3]
    ));
}

#[test]
fn next_writer_action_stops_on_finalize_message() {
    assert!(matches!(
        next_writer_action(Ok(WriterMsg::Finalize), false),
        WriterAction::Stop
    ));
}

#[test]
fn next_writer_action_stops_on_disconnect() {
    assert!(matches!(
        next_writer_action(Err(std::sync::mpsc::RecvTimeoutError::Disconnected), false),
        WriterAction::Stop
    ));
}

#[test]
fn next_writer_action_idles_on_timeout_without_flag() {
    assert!(matches!(
        next_writer_action(Err(std::sync::mpsc::RecvTimeoutError::Timeout), false),
        WriterAction::Idle
    ));
}

#[test]
fn next_writer_action_finalizes_on_timeout_with_flag() {
    // P1 fix: even when the channel never disconnects (a callback sender
    // clone is still alive) and no Finalize message arrives, the finalize
    // flag makes the writer stop and finalize the WAV.
    assert!(matches!(
        next_writer_action(Err(std::sync::mpsc::RecvTimeoutError::Timeout), true),
        WriterAction::Stop
    ));
}

#[test]
fn stop_error_is_unfinalized_distinguishes_finalized_from_unfinalized() {
    // Worker did not finish -> WAV not finalized -> must not transcribe.
    assert!(stop_error_is_unfinalized(
        "Recording thread failed to stop within timeout"
    ));
    assert!(stop_error_is_unfinalized("Recording thread panicked"));
    assert!(stop_error_is_unfinalized("Writer thread panicked"));
    assert!(stop_error_is_incomplete("Writer thread panicked"));
    assert!(stop_error_is_unfinalized(
        "WAV finalize failed: failed to seek"
    ));
    assert!(stop_error_is_unfinalized(
        "Writer thread failed to finalize within timeout"
    ));
    // Worker finished with an error -> WAV finalized -> recoverable, transcribe.
    assert!(!stop_error_is_unfinalized(
        "Audio device error: device disconnected"
    ));
}

#[test]
fn stop_error_is_integrity_failure_matches_dropped_chunk_marker() {
    assert!(stop_error_is_integrity_failure(
        "Recording integrity failure: dropped 2 audio chunks before WAV finalization"
    ));
    assert!(!stop_error_is_integrity_failure(
        "WAV finalize failed: failed to seek"
    ));
}

#[test]
fn stream_tap_join_timeout_detaches_slow_worker() {
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let finished = Arc::new(AtomicBool::new(false));
    let worker_finished = finished.clone();
    let handle = spawn_worker(move |_| {
        let _ = release_rx.recv_timeout(Duration::from_secs(10));
        worker_finished.store(true, Ordering::SeqCst);
        StreamTapWorkerSummary {
            generation: 1,
            frames: 0,
            samples: 0,
            dropped: 0,
            cancelled: false,
            stale: false,
        }
    });

    let summary = join_stream_tap_bounded(handle, Duration::from_millis(10));

    assert!(summary.is_none());
    assert!(
        !finished.load(Ordering::SeqCst),
        "the join returned only after the worker finished"
    );
    let _ = release_tx.send(());
}

#[test]
fn test_recording_size_check() {
    // Under 500MB should be accepted
    let under_limit: u64 = 499 * 1024 * 1024;
    assert!(RecordingSize::check(under_limit).is_ok());

    // Exactly 500MB should be accepted
    let exactly_limit: u64 = 500 * 1024 * 1024;
    assert!(RecordingSize::check(exactly_limit).is_ok());

    // Over 500MB should be rejected
    let over_limit: u64 = 500 * 1024 * 1024 + 1;
    assert!(RecordingSize::check(over_limit).is_err());

    // Zero bytes is fine
    assert!(RecordingSize::check(0).is_ok());
}
#[test]
fn chunk_pool_depth_covers_max_inflight_buffers() {
    // Invariant for the no-alloc RT audio callback (plan 008): the
    // preallocated pool must hold more buffers than can ever be in flight at
    // once. At most WRITER_QUEUE_CAPACITY sit in the bounded writer queue, one
    // is mid-write in the writer thread, and one is being assembled in the
    // callback — so the slack must cover those two extra slots. By conservation
    // this guarantees the recycle channel is never empty during capture, so the
    // callback only ever reuses a buffer and never allocates on the audio thread.
    const _: () = assert!(
        CHUNK_POOL_SLACK >= 2,
        "pool slack must cover the writer-in-progress + callback-in-progress buffers"
    );
}

#[test]
fn chunk_capacity_covers_any_realistic_callback_without_growing() {
    // Reproduces the real-time allocation bug: a recycled chunk preallocated
    // to a FIXED capacity smaller than a real callback forces
    // `extend_from_slice` to reallocate on the audio thread. The pre-fix code
    // used a hard-coded 4096-sample capacity, which a 4096-frame * 2-channel
    // callback (8192 samples) already exceeds. The capacity must always be
    // >= the full callback payload (max_frames * channels).
    for &(frames, channels) in &[
        (512usize, 2usize),
        (1024, 2),
        (2048, 2),
        (4096, 2),
        (8192, 1),
        (8192, 2),
    ] {
        let payload = frames * channels;
        let cap = chunk_capacity_for(frames, channels);
        assert!(
            cap >= payload,
            "frames={frames} channels={channels}: chunk capacity {cap} < callback payload \
                 {payload}; the RT thread would reallocate on extend_from_slice"
        );
    }
}

#[test]
fn chunk_capacity_floored_above_underreported_ranges() {
    // A device that under-reports its buffer range must still leave headroom
    // so a reused buffer never grows. The pre-fix 4096-capacity chunks
    // violated this for any callback larger than 4096 samples.
    assert!(chunk_capacity_for(64, 1) >= CHUNK_CAPACITY_MIN);
    assert!(chunk_capacity_for(64, 1) > 4096);
}

#[test]
fn sane_max_frames_rejects_bogus_wasapi_max() {
    // The v2.0.0 Windows crash: cpal's WASAPI software stack reports
    // `SupportedBufferSize::Range { max: u32::MAX }`. Trusting it made the
    // chunk pool preallocate terabytes and abort the process. The sanitizer
    // must reject u32::MAX (and 0) so callers fall back to a safe default.
    assert_eq!(sane_max_frames(u32::MAX), None);
    assert_eq!(sane_max_frames(0), None);
    assert_eq!(sane_max_frames(480), Some(480));
    assert_eq!(
        sane_max_frames(MAX_REASONABLE_CALLBACK_FRAMES as u32),
        Some(MAX_REASONABLE_CALLBACK_FRAMES)
    );
    assert_eq!(
        sane_max_frames(MAX_REASONABLE_CALLBACK_FRAMES as u32 + 1),
        None
    );

    // Fallback path stays tiny: a rejected/unknown max yields a bounded
    // per-chunk capacity (no giant preallocation).
    assert!(chunk_capacity_for(CHUNK_FALLBACK_FRAMES, 2) <= CHUNK_FALLBACK_FRAMES * 2);
}

#[test]
fn recycle_channel_is_bounded_so_rt_return_is_alloc_free() {
    // Reproduces the recycle-path allocation bug: the queue-full drop branch
    // returns a chunk through the recycle channel ON the real-time thread. An
    // UNBOUNDED mpsc::channel heap-allocates a node per send — an allocation
    // on the RT thread. A bounded sync_channel is backed by a fixed ring
    // buffer (no per-send allocation) and, by conservation, never fills, so
    // the RT try_send always succeeds without allocating or blocking.

    // The conservation invariant: the channel bound must equal the whole
    // preallocated pool depth, so returning a buffer always has room.
    assert_eq!(
        RECYCLE_CHANNEL_CAPACITY,
        WRITER_QUEUE_CAPACITY + CHUNK_POOL_SLACK
    );

    // The entire pool must fit the bounded channel without blocking
    // (mirrors pool population in start_recording). One more must eventually
    // be refused — proving the channel is bounded (fixed ring buffer, hence
    // alloc-free), unlike an unbounded channel which accepts indefinitely.
    let (tx, _rx) = mpsc::sync_channel::<Vec<i16>>(RECYCLE_CHANNEL_CAPACITY);
    for _ in 0..RECYCLE_CHANNEL_CAPACITY {
        assert!(
            tx.try_send(Vec::new()).is_ok(),
            "pool population must fit the bounded recycle channel"
        );
    }
    // Try a few extra sends: a bounded channel must refuse at least one.
    let refused = (0..CHUNK_POOL_SLACK + 1).any(|_| tx.try_send(Vec::new()).is_err());
    assert!(
        refused,
        "sync_channel must be bounded; an unbounded channel would accept all sends"
    );
}

#[test]
fn test_drain_flag_signaling() {
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use std::thread;
    use std::time::Duration;

    let stop_requested = Arc::new(AtomicBool::new(false));
    let callback_drained = Arc::new(AtomicBool::new(false));

    let stop_clone = stop_requested.clone();
    let drained_clone = callback_drained.clone();

    // Spawn a thread simulating the audio callback
    let handle = thread::spawn(move || {
        // Simulate callback loop checking the drain flag
        while !stop_clone.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(1));
        }
        // Acknowledge drain
        drained_clone.store(true, Ordering::SeqCst);
    });

    // Main thread signals stop
    stop_requested.store(true, Ordering::SeqCst);

    // Spin-wait for drain acknowledgment with 200ms timeout
    let drain_start = Instant::now();
    while !callback_drained.load(Ordering::SeqCst) {
        if drain_start.elapsed() > Duration::from_millis(200) {
            panic!("Drain flag was not set within 200ms timeout");
        }
        thread::sleep(Duration::from_millis(1));
    }

    handle.join().expect("Callback thread should not panic");
    assert!(callback_drained.load(Ordering::SeqCst));
}

#[test]
fn test_f32_to_i16_clamps_at_unit_bounds() {
    assert_eq!(f32_to_i16(1.5), 32767);
    assert_eq!(f32_to_i16(1.0), 32767);
    assert_eq!(f32_to_i16(0.0), 0);
    assert_eq!(f32_to_i16(-1.0), -32767);
    assert_eq!(f32_to_i16(-1.5), -32767);
}

#[test]
fn test_u16_to_i16_midpoint_and_symmetry() {
    assert_eq!(u16_to_i16(32768), 0);
    assert_eq!(u16_to_i16(32769), 1);
    assert_eq!(u16_to_i16(32767), -1);
    assert_eq!(u16_to_i16(u16::MAX), i16::MAX);
    assert_eq!(u16_to_i16(0), i16::MIN);
}

#[test]
fn test_u16_to_f32_midpoint_and_symmetry() {
    assert_eq!(u16_to_f32(32768), 0.0);
    assert_eq!(u16_to_f32(0), -1.0);
    assert!((u16_to_f32(u16::MAX) - (32767.0 / 32768.0)).abs() < f32::EPSILON);
    assert_eq!(u16_to_f32(32769), 1.0 / 32768.0);
    assert_eq!(u16_to_f32(32767), -1.0 / 32768.0);
}

#[test]
fn oversized_rt_callbacks_never_reallocate_scratch_buffers() {
    let cap = 64;
    let total = cap * 3 + 17;

    let f32_input: Vec<f32> = (0..total)
        .map(|i| ((i % 100) as f32 / 100.0) - 0.5)
        .collect();
    let mut i16_scratch = Vec::with_capacity(cap);
    let orig_ptr = i16_scratch.as_ptr();
    let orig_cap = i16_scratch.capacity();
    let mut collected_i16 = Vec::new();
    convert_f32_bounded(&f32_input, &mut i16_scratch, |f, i| {
        assert_eq!(f.len(), i.len());
        assert!(i.len() <= orig_cap);
        collected_i16.extend_from_slice(i);
    });
    assert_eq!(i16_scratch.capacity(), orig_cap);
    assert_eq!(i16_scratch.as_ptr(), orig_ptr);
    assert_eq!(collected_i16.len(), total);

    let i16_input: Vec<i16> = (0..total).map(|i| (i as i16).wrapping_mul(37)).collect();
    let mut f32_scratch = Vec::with_capacity(cap);
    let orig_f32_ptr = f32_scratch.as_ptr();
    let orig_f32_cap = f32_scratch.capacity();
    let mut collected_f32 = Vec::new();
    convert_i16_bounded(&i16_input, &mut f32_scratch, |f, i| {
        assert_eq!(f.len(), i.len());
        assert!(f.len() <= orig_f32_cap);
        collected_f32.extend_from_slice(f);
    });
    assert_eq!(f32_scratch.capacity(), orig_f32_cap);
    assert_eq!(f32_scratch.as_ptr(), orig_f32_ptr);
    assert_eq!(collected_f32.len(), total);

    let u16_input: Vec<u16> = (0..total).map(|i| (i as u16).wrapping_mul(113)).collect();
    let mut u16_f32 = Vec::with_capacity(cap);
    let mut u16_i16 = Vec::with_capacity(cap);
    let orig_u16_f32_cap = u16_f32.capacity();
    let orig_u16_i16_cap = u16_i16.capacity();
    let mut u16_count = 0usize;
    convert_u16_bounded(&u16_input, &mut u16_f32, &mut u16_i16, |f, i| {
        assert_eq!(f.len(), i.len());
        assert!(f.len() <= orig_u16_f32_cap.min(orig_u16_i16_cap));
        u16_count += f.len();
    });
    assert_eq!(u16_f32.capacity(), orig_u16_f32_cap);
    assert_eq!(u16_i16.capacity(), orig_u16_i16_cap);
    assert_eq!(u16_count, total);
}

#[test]
fn enqueue_writer_chunk_splits_oversized_input_without_reallocating() {
    let chunk_cap = 8;
    let (pool_tx, pool_rx) = mpsc::sync_channel::<Vec<i16>>(4);
    let mut expected_caps = Vec::new();
    for _ in 0..2 {
        let v = Vec::with_capacity(chunk_cap);
        expected_caps.push(v.capacity());
        pool_tx.send(v).unwrap();
    }
    let (writer_tx, writer_rx) = mpsc::sync_channel::<WriterMsg>(4);
    let (recycle_tx, _recycle_rx) = mpsc::sync_channel::<Vec<i16>>(4);
    let dropped = AtomicU64::new(0);

    // 20 samples require 3 chunks of capacity 8, but only 2 are in the pool:
    // the first 2 chunks are written without growing, and the 3rd is dropped.
    let samples: Vec<i16> = (1..=20).collect();
    enqueue_writer_chunk(&samples, &pool_rx, &writer_tx, &recycle_tx, &dropped, false);

    assert_eq!(dropped.load(Ordering::SeqCst), 1);
    let mut received = Vec::new();
    while let Ok(WriterMsg::Chunk(buf)) = writer_rx.try_recv() {
        assert_eq!(buf.capacity(), expected_caps[0]);
        received.extend_from_slice(&buf);
    }
    assert_eq!(received, (1..=16).collect::<Vec<i16>>());
}

#[test]
fn writer_and_stream_pools_stay_within_memory_budget() {
    for &chunk_capacity in &[8_192usize, 16_384, 32_768, 65_536, 131_072] {
        let (queue_cap, recycle_cap) = writer_pool_capacities(chunk_capacity);
        assert_eq!(recycle_cap, queue_cap + CHUNK_POOL_SLACK);
        assert!(queue_cap >= 8);
        let bytes = recycle_cap * chunk_capacity * std::mem::size_of::<i16>();
        // Typical sizes stay <= 2 MiB; extreme 256 KiB chunks stay <= 3 MiB.
        assert!(
            bytes <= WRITER_POOL_MAX_BYTES.max(12 * chunk_capacity * 2),
            "chunk_capacity={chunk_capacity}: writer pool {bytes} bytes too large"
        );
        assert!(
            bytes <= 4 * 1024 * 1024,
            "chunk_capacity={chunk_capacity}: writer pool {bytes} bytes exceeded 4 MiB"
        );

        let (tap_q, tap_r) = crate::audio::stream_tap::stream_pool_capacities(chunk_capacity);
        assert_eq!(tap_r, tap_q + crate::audio::stream_tap::STREAM_POOL_SLACK);
        let tap_bytes = tap_r * chunk_capacity * std::mem::size_of::<i16>();
        assert!(
            tap_bytes <= 2 * 1024 * 1024,
            "chunk_capacity={chunk_capacity}: stream tap pool {tap_bytes} bytes exceeded 2 MiB"
        );
    }
}
