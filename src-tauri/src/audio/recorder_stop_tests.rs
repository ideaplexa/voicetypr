use super::writer::{drain_final_callback, f32_to_i16, WriterMsg};
use super::*;
use std::thread;

#[test]
fn test_wait_for_recording_end_returns_thread_result() {
    let (stop_tx, _stop_rx) = mpsc::channel();
    let thread_handle =
        spawn_worker(|_| Ok::<String, String>("Recording stopped by user".to_string()));
    let handle = RecordingHandle {
        stop_tx,
        thread_handle,
        capture_metrics: Arc::new(Mutex::new(None)),
    };

    let mut recorder = AudioRecorder::new();
    {
        let mut guard = recorder.recording_handle.lock().unwrap();
        *guard = Some(handle);
    }

    let result = recorder.wait_for_recording_end().unwrap();
    assert_eq!(result, "Recording stopped by user");
    assert!(!recorder.is_recording());
}

#[test]
fn stop_recording_surfaces_worker_error_and_clears_handle() {
    let (stop_tx, _stop_rx) = mpsc::channel::<RecorderCommand>();
    let thread_handle = spawn_worker(|_| Err::<String, String>("device failed".to_string()));
    let mut recorder = AudioRecorder::new();

    *recorder.recording_handle.lock().unwrap() = Some(RecordingHandle {
        stop_tx,
        thread_handle,
        capture_metrics: recorder.last_capture_metrics.clone(),
    });

    let err = recorder.stop_recording().unwrap_err();
    assert_eq!(err, "device failed");
    assert!(!recorder.is_recording());
}

#[test]
fn stop_recording_requests_immediate_drain() {
    let (stop_tx, stop_rx) = mpsc::channel();
    let stop_requested = Arc::new(AtomicBool::new(false));
    let worker_stop_requested = stop_requested.clone();
    let thread_handle = spawn_worker(move |_| {
        let command = stop_rx.recv().unwrap();
        assert!(matches!(
            &command,
            RecorderCommand::Stop { post_roll } if post_roll.is_zero()
        ));
        let metrics = CaptureMetricsAccumulator::default();
        stop_after_post_roll(Some(&command), &stop_rx, &metrics, &worker_stop_requested);
        assert_eq!(metrics.snapshot(100, 1, false).post_roll_ms, 0);
        Ok::<String, String>("stopped".to_string())
    });
    let mut recorder = AudioRecorder::new();
    *recorder.recording_handle.lock().unwrap() = Some(RecordingHandle {
        stop_tx,
        thread_handle,
        capture_metrics: recorder.last_capture_metrics.clone(),
    });

    assert_eq!(recorder.stop_recording().unwrap(), "stopped");
    assert!(stop_requested.load(Ordering::SeqCst));
}

#[test]
fn post_roll_delays_drain_barrier() {
    let post_roll = Duration::from_millis(60);
    let command = RecorderCommand::Stop { post_roll };
    let metrics = CaptureMetricsAccumulator::default();
    let stop_requested = AtomicBool::new(false);

    assert!(!stop_requested.load(Ordering::SeqCst));
    let mut waited = false;
    control::stop_with_post_roll_wait(Some(&command), &metrics, &stop_requested, |duration| {
        assert_eq!(duration, post_roll);
        assert!(!stop_requested.load(Ordering::SeqCst));
        assert!(metrics.post_roll_active.load(Ordering::SeqCst));
        waited = true;
        Err(mpsc::RecvTimeoutError::Timeout)
    });
    assert!(waited);
    assert!(stop_requested.load(Ordering::SeqCst));
    let snapshot = metrics.snapshot(100, 1, false);
    assert!(!snapshot.post_roll_interrupted);
    assert_eq!(snapshot.post_roll_ms, 60);
}

#[test]
fn later_stop_interrupts_post_roll() {
    let (stop_tx, stop_rx) = mpsc::channel();
    stop_tx
        .send(RecorderCommand::Stop {
            post_roll: Duration::ZERO,
        })
        .unwrap();
    let command = RecorderCommand::Stop {
        post_roll: Duration::from_secs(5),
    };
    let metrics = CaptureMetricsAccumulator::default();
    let stop_requested = AtomicBool::new(false);

    stop_after_post_roll(Some(&command), &stop_rx, &metrics, &stop_requested);
    assert!(stop_requested.load(Ordering::SeqCst));
    assert!(metrics.snapshot(100, 1, false).post_roll_interrupted);
}

#[test]
fn disconnected_stop_channel_interrupts_post_roll() {
    let (stop_tx, stop_rx) = mpsc::channel::<RecorderCommand>();
    drop(stop_tx);
    let command = RecorderCommand::Stop {
        post_roll: Duration::from_secs(5),
    };
    let metrics = CaptureMetricsAccumulator::default();
    let stop_requested = AtomicBool::new(false);

    stop_after_post_roll(Some(&command), &stop_rx, &metrics, &stop_requested);
    assert!(stop_requested.load(Ordering::SeqCst));
    assert!(metrics.snapshot(100, 1, false).post_roll_interrupted);
}

#[test]
fn post_roll_start_snapshot_is_the_sample_count_at_stop() {
    let metrics = CaptureMetricsAccumulator::default();
    assert_eq!(
        metrics.snapshot(100, 1, false).samples_at_post_roll_start,
        None
    );
    metrics.observe(&[0.0; 6]);
    let command = RecorderCommand::Stop {
        post_roll: Duration::from_millis(60),
    };
    let stop_requested = AtomicBool::new(false);
    control::stop_with_post_roll_wait(Some(&command), &metrics, &stop_requested, |_| {
        metrics.observe(&[0.0; 4]);
        Err(mpsc::RecvTimeoutError::Timeout)
    });
    let snapshot = metrics.snapshot(100, 1, false);
    assert_eq!(snapshot.samples_at_post_roll_start, Some(6));
    assert_eq!(snapshot.sample_count, 10);
    assert!(stop_requested.load(Ordering::SeqCst));
}

#[test]
fn capture_metrics_snapshot_includes_post_roll_speech() {
    let metrics = CaptureMetricsAccumulator::default();
    metrics.post_roll_ms.store(250, Ordering::SeqCst);
    metrics.post_roll_active.store(true, Ordering::SeqCst);
    metrics.observe(&[0.01, 0.01]);
    metrics.post_roll_active.store(false, Ordering::SeqCst);

    let snapshot = metrics.snapshot(100, 1, false);
    assert_eq!(snapshot.post_roll_ms, 250);
    assert!(!snapshot.post_roll_interrupted);
    assert!(snapshot.post_roll_speech_detected);

    let immediate = CaptureMetricsAccumulator::default();
    immediate.observe(&[0.01, 0.01]);
    let snapshot = immediate.snapshot(100, 1, false);
    assert_eq!(snapshot.post_roll_ms, 0);
    assert!(!snapshot.post_roll_interrupted);
    assert!(!snapshot.post_roll_speech_detected);
}

#[test]
fn take_silence_event_receiver_consumes_receiver() {
    let mut recorder = AudioRecorder::new();
    let (_tx, rx) = mpsc::sync_channel::<SilenceDetectorEvent>(1);
    *recorder.silence_event_receiver.lock().unwrap() = Some(rx);

    assert!(recorder.take_silence_event_receiver().is_some());
    assert!(recorder.take_silence_event_receiver().is_none());
}
#[test]
fn recording_thread_finished_is_false_when_idle() {
    let recorder = AudioRecorder::new();
    assert!(!recorder.recording_thread_finished());
}

#[test]
fn recording_thread_finished_is_true_after_worker_self_exits() {
    let recorder = AudioRecorder::new();
    let (stop_tx, _stop_rx) = mpsc::channel::<RecorderCommand>();
    let thread_handle = spawn_worker(|_| Ok::<String, String>("stopped".to_string()));

    let start = Instant::now();
    while !thread_handle.is_finished() {
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "worker never finished"
        );
        thread::sleep(Duration::from_millis(1));
    }

    *recorder.recording_handle.lock().unwrap() = Some(RecordingHandle {
        stop_tx,
        thread_handle,
        capture_metrics: recorder.last_capture_metrics.clone(),
    });

    assert!(recorder.recording_thread_finished());
}

#[test]
fn recording_thread_finished_is_false_while_worker_runs() {
    let recorder = AudioRecorder::new();
    let (stop_tx, stop_rx) = mpsc::channel::<RecorderCommand>();
    let thread_handle = spawn_worker(move |_| {
        let _ = stop_rx.recv();
        Ok::<String, String>("stopped".to_string())
    });

    *recorder.recording_handle.lock().unwrap() = Some(RecordingHandle {
        stop_tx,
        thread_handle,
        capture_metrics: recorder.last_capture_metrics.clone(),
    });

    assert!(!recorder.recording_thread_finished());
    drop(recorder);
}
#[test]
fn capture_metrics_accumulate_rms_peak_and_duration_in_callback_pass() {
    let metrics = CaptureMetricsAccumulator::default();

    assert!((metrics.observe(&[0.5, -0.5]) - 0.5).abs() < f32::EPSILON);
    assert!((metrics.observe(&[0.25, -0.25]) - 0.25).abs() < f32::EPSILON);

    let snapshot = metrics.snapshot(2, 1, true);
    assert_eq!(snapshot.sample_count, 4);
    assert_eq!(snapshot.duration_ms, 2000);
    assert!((snapshot.rms - 0.395_284_707_521_047_44).abs() < 1e-12);
    assert!((snapshot.peak - 0.5).abs() < f32::EPSILON);
    assert!(snapshot.speech_detected);
}

#[test]
fn evidence_duration_uses_fixed_windows_across_callback_boundaries() {
    let samples: Vec<f32> = std::iter::repeat_n(0.004, 50)
        .chain(std::iter::repeat_n(0.0007, 50))
        .collect();
    let one_callback = CaptureMetricsAccumulator::new(1_000, 1);
    one_callback.observe(&samples);
    let one_snapshot = one_callback.snapshot(1_000, 1, false);

    let split_callbacks = CaptureMetricsAccumulator::new(1_000, 1);
    for chunk in samples.chunks(7) {
        split_callbacks.observe(chunk);
    }
    let split_snapshot = split_callbacks.snapshot(1_000, 1, false);

    assert_eq!(one_snapshot.ms_above_rms_floor, 50);
    assert_eq!(one_snapshot.windows_above_rms_floor, 10);
    assert_eq!(
        split_snapshot.ms_above_rms_floor,
        one_snapshot.ms_above_rms_floor
    );
    assert_eq!(
        split_snapshot.windows_above_rms_floor,
        one_snapshot.windows_above_rms_floor
    );
}

#[test]
fn evidence_duration_counts_a_short_transient_not_its_host_callback() {
    let samples: Vec<f32> = std::iter::repeat_n(0.02, 5)
        .chain(std::iter::repeat_n(0.0007, 95))
        .collect();
    let metrics = CaptureMetricsAccumulator::new(1_000, 1);
    metrics.observe(&samples);

    let snapshot = metrics.snapshot(1_000, 1, false);
    assert_eq!(snapshot.ms_above_rms_floor, 5);
    assert_eq!(snapshot.windows_above_rms_floor, 1);
}

#[test]
fn evidence_duration_rounds_up_past_transient_boundary() {
    let metrics = CaptureMetricsAccumulator::new(48_000, 1);
    let samples = vec![0.004; 961];
    metrics.observe(&samples);

    let snapshot = metrics.snapshot(48_000, 1, false);
    assert_eq!(snapshot.ms_above_rms_floor, 21);
}

#[test]
fn soft_speech_survives_fixed_window_phase_alignment() {
    let metrics = CaptureMetricsAccumulator::new(2_000, 1);
    let samples: Vec<f32> = std::iter::repeat_n(0.0007, 5)
        .chain(std::iter::repeat_n(0.004, 62))
        .chain(std::iter::repeat_n(0.0007, 133))
        .collect();
    metrics.observe(&samples);

    let snapshot = metrics.snapshot(2_000, 1, false);
    assert!(
        snapshot.ms_above_rms_floor > 20,
        "31ms soft speech measured only {}ms above floor",
        snapshot.ms_above_rms_floor
    );
}

#[test]
fn callback_rms_preserves_previous_f32_calculation_bits() {
    fn legacy_callback_rms(samples: &[f32]) -> f32 {
        let sum: f32 = samples.iter().map(|sample| sample * sample).sum();
        (sum / samples.len() as f32).sqrt()
    }

    let near_threshold = [
        crate::audio::silence_detector::VOICE_RMS_THRESHOLD - 0.000_001,
        crate::audio::silence_detector::VOICE_RMS_THRESHOLD + 0.000_001,
        -0.004_999,
        0.005_001,
    ];
    let signed_zero = [0.0, -0.0];

    for samples in [&[][..], &near_threshold[..], &signed_zero[..]] {
        let metrics = CaptureMetricsAccumulator::default();
        assert_eq!(
            metrics.observe(samples).to_bits(),
            legacy_callback_rms(samples).to_bits()
        );
    }
}

#[test]
fn capture_metrics_survive_writer_and_device_errors() {
    let expected = CaptureAudioMetrics {
        sample_count: 16_000,
        start_to_first_audio_ms: None,
        duration_ms: 1000,
        rms: 0.1,
        peak: 0.2,
        max_window_rms: 0.1,
        windows_above_rms_floor: 0,
        ms_above_rms_floor: 0,
        sample_rate: 16_000,
        channels: 1,
        speech_detected: true,
        post_roll_ms: 0,
        post_roll_interrupted: false,
        post_roll_speech_detected: false,
        samples_at_post_roll_start: None,
    };

    for (writer_result, device_error, expected_error) in [
        (Err("writer failed".to_string()), None, "writer failed"),
        (Ok(()), Some("device failed".to_string()), "device failed"),
    ] {
        let slot = Mutex::new(None);
        let error = finish_capture(&slot, expected, writer_result, device_error).unwrap_err();
        assert_eq!(error, expected_error);
        assert_eq!(slot.lock().ok().and_then(|guard| *guard), Some(expected));
    }
}

#[test]
fn take_last_capture_metrics_consumes_snapshot() {
    let recorder = AudioRecorder::new();
    let expected = CaptureAudioMetrics {
        sample_count: 16_000,
        start_to_first_audio_ms: None,
        duration_ms: 1000,
        rms: 0.1,
        peak: 0.2,
        max_window_rms: 0.1,
        windows_above_rms_floor: 0,
        ms_above_rms_floor: 0,
        sample_rate: 16_000,
        channels: 1,
        speech_detected: false,
        post_roll_ms: 0,
        post_roll_interrupted: false,
        post_roll_speech_detected: false,
        samples_at_post_roll_start: None,
    };
    if let Ok(mut guard) = recorder.last_capture_metrics.lock() {
        *guard = Some(expected);
    }

    assert_eq!(recorder.take_last_capture_metrics(), Some(expected));
    assert_eq!(recorder.take_last_capture_metrics(), None);
}
#[test]
fn drain_final_callback_feeds_capture_evidence_from_the_final_buffer() {
    use crate::audio::speech_evidence::{classify_speech_evidence, SpeechEvidenceClass};
    // Plan 060.1: the stop boundary lands right after the last word — the
    // final buffer must contribute speech evidence, or the no-speech gate
    // deletes a recording whose speech the metrics never saw.
    let metrics = CaptureMetricsAccumulator::new(16_000, 1);
    // One second of quiet room tone. Nonzero on purpose: an all-zero
    // capture would take the HighConfidenceNoInput path, not the gate.
    metrics.observe(&vec![0.0007; 16_000]);
    // Pre-fix counterfactual: without the drained final buffer the
    // evidence classifies as high-confidence no-speech — would_skip_engine
    // is true and the recording (with its final word) is deleted.
    let baseline_only = metrics.snapshot(16_000, 1, false);
    assert!(matches!(
        classify_speech_evidence(Some(baseline_only), None),
        SpeechEvidenceClass::HighConfidenceNoSpeech
    ));

    // The final drained buffer: 35ms of soft speech (0.004 > the 0.003
    // window floor, yet below the aggregate floors) — past the 20ms
    // transient allowance the gate extends to a bare click.
    let final_buf: Vec<f32> = vec![0.004; 560];
    let i16_samples: Vec<i16> = final_buf.iter().map(|&sample| f32_to_i16(sample)).collect();

    let (pool_tx, pool_rx) = mpsc::sync_channel::<Vec<i16>>(1);
    pool_tx.send(Vec::with_capacity(560)).unwrap();
    let (writer_tx, writer_rx) = mpsc::sync_channel::<WriterMsg>(1);
    let (recycle_tx, _recycle_rx) = mpsc::sync_channel::<Vec<i16>>(1);
    let dropped = AtomicU64::new(0);

    drain_final_callback(
        &final_buf,
        &i16_samples,
        &metrics,
        &pool_rx,
        &writer_tx,
        &recycle_tx,
        &dropped,
        None,
    );

    assert_eq!(dropped.load(Ordering::SeqCst), 0);
    let written = writer_rx.try_recv().ok();
    assert!(
        matches!(written.as_ref(), Some(WriterMsg::Chunk(chunk)) if *chunk == i16_samples),
        "final chunk must reach the writer verbatim"
    );
    // The gate can no longer skip this capture: the final buffer's
    // sustained above-floor windows pushed the evidence past the
    // transient threshold (engine runs, speech survives).
    let snapshot = metrics.snapshot(16_000, 1, false);
    let class = classify_speech_evidence(Some(snapshot), None);
    assert!(
        !class.would_skip_engine(),
        "final speech must not be gated away, got {class:?}"
    );
    assert!(matches!(class, SpeechEvidenceClass::Uncertain));
}

#[test]
fn drain_final_callback_writes_the_final_chunk_when_the_pool_has_room() {
    let metrics = CaptureMetricsAccumulator::new(16_000, 1);
    let samples = vec![0.2f32; 160];
    let i16_samples: Vec<i16> = samples.iter().map(|&sample| f32_to_i16(sample)).collect();

    let (pool_tx, pool_rx) = mpsc::sync_channel::<Vec<i16>>(1);
    pool_tx.send(Vec::with_capacity(160)).unwrap();
    let (writer_tx, writer_rx) = mpsc::sync_channel::<WriterMsg>(1);
    let (recycle_tx, _recycle_rx) = mpsc::sync_channel::<Vec<i16>>(1);
    let dropped = AtomicU64::new(0);

    drain_final_callback(
        &samples,
        &i16_samples,
        &metrics,
        &pool_rx,
        &writer_tx,
        &recycle_tx,
        &dropped,
        None,
    );

    assert_eq!(dropped.load(Ordering::SeqCst), 0);
    let written = writer_rx.try_recv().ok();
    assert!(
        matches!(written.as_ref(), Some(WriterMsg::Chunk(chunk)) if *chunk == i16_samples),
        "final chunk must reach the writer verbatim"
    );
}

#[test]
fn drain_final_callback_counts_pool_exhaustion_as_dropped() {
    // Pre-fix the empty-pool path silently discarded the final buffer: the
    // WAV was truncated while the dropped counter stayed zero, so the
    // integrity check passed and the no-speech gate judged (and could
    // delete) a recording that never contained its own tail.
    let metrics = CaptureMetricsAccumulator::new(16_000, 1);
    let samples = vec![0.2f32; 160];
    let i16_samples: Vec<i16> = samples.iter().map(|&sample| f32_to_i16(sample)).collect();

    let (_pool_tx, pool_rx) = mpsc::sync_channel::<Vec<i16>>(1); // empty pool
    let (writer_tx, writer_rx) = mpsc::sync_channel::<WriterMsg>(1);
    let (recycle_tx, _recycle_rx) = mpsc::sync_channel::<Vec<i16>>(1);
    let dropped = AtomicU64::new(0);

    drain_final_callback(
        &samples,
        &i16_samples,
        &metrics,
        &pool_rx,
        &writer_tx,
        &recycle_tx,
        &dropped,
        None,
    );

    assert_eq!(
        dropped.load(Ordering::SeqCst),
        1,
        "unwritable final buffer must count as dropped"
    );
    assert!(
        writer_rx.try_recv().is_err(),
        "nothing may reach the writer"
    );
}

#[test]
fn drain_final_callback_counts_queue_full_and_disconnected_writer_as_dropped() {
    let metrics = CaptureMetricsAccumulator::new(16_000, 1);
    let samples = vec![0.2f32; 160];
    let i16_samples: Vec<i16> = samples.iter().map(|&sample| f32_to_i16(sample)).collect();

    // Full queue (occupied by a Finalize, the Windows stream-drop-timeout
    // case). The occupant is irrelevant: a Chunk send into a queue with
    // no free slot reports Full carrying OUR chunk, which returns to the
    // pool while the drop is counted.
    let (pool_tx, pool_rx) = mpsc::sync_channel::<Vec<i16>>(1);
    pool_tx.send(Vec::with_capacity(160)).unwrap();
    let (writer_tx, _writer_rx) = mpsc::sync_channel::<WriterMsg>(1);
    writer_tx.send(WriterMsg::Finalize).unwrap();
    let (recycle_tx, recycle_rx) = mpsc::sync_channel::<Vec<i16>>(1);
    let dropped = AtomicU64::new(0);

    drain_final_callback(
        &samples,
        &i16_samples,
        &metrics,
        &pool_rx,
        &writer_tx,
        &recycle_tx,
        &dropped,
        None,
    );
    assert_eq!(dropped.load(Ordering::SeqCst), 1);
    assert!(
        recycle_rx.try_recv().is_ok(),
        "the borrowed chunk returns to the pool for the RT thread"
    );

    // Disconnected writer (receiver dropped) with a pool chunk available:
    // the send itself fails, and the drop is counted the same way.
    let (pool_tx, pool_rx) = mpsc::sync_channel::<Vec<i16>>(1);
    pool_tx.send(Vec::with_capacity(160)).unwrap();
    let (writer_tx, writer_rx) = mpsc::sync_channel::<WriterMsg>(1);
    drop(writer_rx);
    let dropped = AtomicU64::new(0);
    drain_final_callback(
        &samples,
        &i16_samples,
        &metrics,
        &pool_rx,
        &writer_tx,
        &recycle_tx,
        &dropped,
        None,
    );
    assert_eq!(dropped.load(Ordering::SeqCst), 1);
}

#[test]
fn drain_final_callback_counts_full_writer_queue_as_dropped_and_recycles() {
    // Queue occupied by a Chunk (the Full(Chunk) case): the buffer is
    // counted dropped and the recycled chunk returns to the pool for the
    // real-time thread.
    let metrics = CaptureMetricsAccumulator::new(16_000, 1);
    let samples = vec![0.2f32; 160];
    let i16_samples: Vec<i16> = samples.iter().map(|&sample| f32_to_i16(sample)).collect();

    let (pool_tx, pool_rx) = mpsc::sync_channel::<Vec<i16>>(1);
    pool_tx.send(Vec::with_capacity(160)).unwrap();
    let (writer_tx, _writer_rx) = mpsc::sync_channel::<WriterMsg>(1);
    writer_tx.send(WriterMsg::Chunk(Vec::new())).unwrap(); // occupy the queue
    let (recycle_tx, recycle_rx) = mpsc::sync_channel::<Vec<i16>>(1);
    let dropped = AtomicU64::new(0);

    drain_final_callback(
        &samples,
        &i16_samples,
        &metrics,
        &pool_rx,
        &writer_tx,
        &recycle_tx,
        &dropped,
        None,
    );
    assert_eq!(dropped.load(Ordering::SeqCst), 1);
    assert!(
        recycle_rx.try_recv().is_ok(),
        "Full(Chunk) returns its chunk to the pool"
    );
}

#[tokio::test]
async fn take_pending_stop_releases_recorder_mutex_and_tracks_active_stop_until_joined() {
    let recorder_state = Arc::new(Mutex::new(AudioRecorder::new()));
    let (stop_tx, stop_rx) = mpsc::channel::<RecorderCommand>();
    let (entered_post_roll_tx, entered_post_roll_rx) = oneshot::channel::<()>();
    let interrupt = CaptureInterrupt::default();
    interrupt.attach(stop_tx.clone());

    let expected_metrics = CaptureAudioMetrics {
        sample_count: 4800,
        start_to_first_audio_ms: Some(12),
        duration_ms: 300,
        rms: 0.05,
        peak: 0.2,
        max_window_rms: 0.08,
        windows_above_rms_floor: 4,
        ms_above_rms_floor: 80,
        sample_rate: 16_000,
        channels: 1,
        speech_detected: true,
        post_roll_ms: 5000,
        post_roll_interrupted: true,
        post_roll_speech_detected: false,
        samples_at_post_roll_start: Some(4800),
    };
    let take_metrics = Arc::new(Mutex::new(None));
    let worker_metrics = take_metrics.clone();

    let thread_handle = spawn_worker(move |_| {
        let cmd = stop_rx.recv().unwrap();
        let acc = CaptureMetricsAccumulator::new(16_000, 1);
        let stop_requested = AtomicBool::new(false);
        let _ = entered_post_roll_tx.send(());
        stop_after_post_roll(Some(&cmd), &stop_rx, &acc, &stop_requested);
        *worker_metrics.lock().unwrap() = Some(expected_metrics);
        Ok::<String, String>("Recording stopped by user".to_string())
    });

    {
        let recorder = recorder_state.lock().unwrap();
        *recorder.recording_handle.lock().unwrap() = Some(RecordingHandle {
            stop_tx,
            thread_handle,
            capture_metrics: take_metrics,
        });
    }

    // Take the pending stop under a short lock and immediately drop the mutex.
    let pending = {
        let mut recorder = recorder_state.lock().unwrap();
        assert!(recorder.is_recording());
        recorder.take_pending_stop().unwrap().unwrap()
    };

    // Start the blocking stop wait on spawn_blocking with a long post-roll.
    let stop_task = tokio::spawn(pending.stop_recording_with_post_roll(Duration::from_secs(5)));
    tokio::time::timeout(Duration::from_secs(2), entered_post_roll_rx)
        .await
        .expect("worker must enter post-roll promptly")
        .unwrap();

    // While stop is waiting in post-roll, RecorderState's mutex is NOT held!
    {
        let recorder = recorder_state
            .try_lock()
            .expect("RecorderState mutex must not be held during stop wait");
        assert!(!recorder.is_recording());
        assert!(!recorder.recording_thread_finished());
        assert!(!recorder.idle_for_update());
        assert!(!recorder.capture_thread_finished());
    }

    // CaptureInterrupt still cuts post-roll immediately without needing the mutex.
    interrupt.interrupt();
    let (result, metrics) = tokio::time::timeout(Duration::from_secs(2), stop_task)
        .await
        .expect("stop_recording_with_post_roll must finish promptly after interrupt")
        .unwrap();
    assert_eq!(result, Ok("Recording stopped by user".to_string()));
    assert_eq!(metrics, Some(expected_metrics));

    // Once the stop finishes and drops PendingRecordingStop, recorder is idle.
    let recorder = recorder_state.lock().unwrap();
    assert!(recorder.idle_for_update());
    assert!(recorder.capture_thread_finished());
}
