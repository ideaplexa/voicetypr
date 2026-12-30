//! Regression tests for RT callback bounds, oversized final drain across all
//! sample formats, compact duration-sized pools, synchronous stop dispatch, and
//! concurrent cancel/start coordination while a stop is in flight.
use super::stream::{
    convert_f32_bounded, convert_i16_bounded, convert_u16_bounded, CallbackDrainState,
    CallbackPhase, CallbackSlice,
};
use super::writer::{
    drain_final_callback, enqueue_writer_chunk, pool_chunk_capacity, writer_pool_layout, WriterMsg,
    CHUNK_POOL_SLACK,
};
use super::*;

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
    let mut slices = Vec::new();
    convert_f32_bounded(&f32_input, &mut i16_scratch, |f, i, slice| {
        assert_eq!(f.len(), i.len());
        assert!(i.len() <= orig_cap);
        collected_i16.extend_from_slice(i);
        slices.push(slice);
    });
    assert_eq!(i16_scratch.capacity(), orig_cap);
    assert_eq!(i16_scratch.as_ptr(), orig_ptr);
    assert_eq!(collected_i16.len(), total);
    assert!(slices.first().unwrap().first && !slices.first().unwrap().last);
    assert!(!slices.last().unwrap().first && slices.last().unwrap().last);

    let i16_input: Vec<i16> = (0..total).map(|i| (i as i16).wrapping_mul(37)).collect();
    let mut f32_scratch = Vec::with_capacity(cap);
    let orig_f32_ptr = f32_scratch.as_ptr();
    let orig_f32_cap = f32_scratch.capacity();
    let mut collected_f32 = Vec::new();
    convert_i16_bounded(&i16_input, &mut f32_scratch, |f, i, _| {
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
    convert_u16_bounded(&u16_input, &mut u16_f32, &mut u16_i16, |f, i, _| {
        assert_eq!(f.len(), i.len());
        assert!(f.len() <= orig_u16_f32_cap.min(orig_u16_i16_cap));
        u16_count += f.len();
    });
    assert_eq!(u16_f32.capacity(), orig_u16_f32_cap);
    assert_eq!(u16_i16.capacity(), orig_u16_i16_cap);
    assert_eq!(u16_count, total);
}

#[test]
fn oversized_final_drain_writes_every_slice_for_f32_i16_and_u16() {
    type SliceSink<'a> = dyn FnMut(&[f32], &[i16], CallbackSlice) + 'a;

    let cap = 32;
    let total = cap * 3 + 11;

    let run_drain_check = |drive: &dyn Fn(&mut SliceSink<'_>)| {
        let drain_state = CallbackDrainState::default();
        let stop_requested = AtomicBool::new(true);
        let callback_drained = AtomicBool::new(false);
        let first_callback = AtomicBool::new(false);
        let metrics = CaptureMetricsAccumulator::new(16_000, 1);
        let (pool_tx, pool_rx) = mpsc::sync_channel::<Vec<i16>>(8);
        for _ in 0..8 {
            pool_tx.send(Vec::with_capacity(cap)).unwrap();
        }
        let (writer_tx, writer_rx) = mpsc::sync_channel::<WriterMsg>(8);
        let (recycle_tx, _recycle_rx) = mpsc::sync_channel::<Vec<i16>>(8);
        let dropped = AtomicU64::new(0);

        let mut dispatch = |f32_s: &[f32], i16_s: &[i16], slice: CallbackSlice| {
            let phase = drain_state.begin_slice(
                slice,
                false,
                &stop_requested,
                &callback_drained,
                &first_callback,
            );
            if phase == CallbackPhase::Draining {
                assert!(
                    !callback_drained.load(Ordering::SeqCst),
                    "callback_drained must stay false until the final slice completes"
                );
                drain_final_callback(
                    f32_s,
                    i16_s,
                    &metrics,
                    &pool_rx,
                    &writer_tx,
                    &recycle_tx,
                    &dropped,
                    None,
                );
            }
            drain_state.finish_slice(slice, phase, &callback_drained);
        };

        // First physical callback after stop_requested: drains ALL slices.
        drive(&mut dispatch);
        assert!(callback_drained.load(Ordering::SeqCst));
        assert_eq!(dropped.load(Ordering::SeqCst), 0);

        // Second physical callback after drain: skipped completely.
        drive(&mut dispatch);

        let mut written = Vec::new();
        while let Ok(WriterMsg::Chunk(chunk)) = writer_rx.try_recv() {
            written.extend_from_slice(&chunk);
        }
        assert_eq!(
            written.len(),
            total,
            "every slice of final callback must write"
        );
        assert_eq!(
            metrics.snapshot(16_000, 1, false).sample_count,
            total as u64
        );
    };

    // F32
    let f32_input: Vec<f32> = (0..total)
        .map(|i| (i as f32 / total as f32) - 0.5)
        .collect();
    run_drain_check(&|cb| {
        let mut scratch = Vec::with_capacity(cap);
        convert_f32_bounded(&f32_input, &mut scratch, |f, i, s| cb(f, i, s));
    });

    // I16
    let i16_input: Vec<i16> = (0..total).map(|i| (i as i16).wrapping_mul(19)).collect();
    run_drain_check(&|cb| {
        let mut scratch = Vec::with_capacity(cap);
        convert_i16_bounded(&i16_input, &mut scratch, |f, i, s| cb(f, i, s));
    });

    // U16
    let u16_input: Vec<u16> = (0..total)
        .map(|i| 32768u16.wrapping_add(i as u16 * 17))
        .collect();
    run_drain_check(&|cb| {
        let mut f32_s = Vec::with_capacity(cap);
        let mut i16_s = Vec::with_capacity(cap);
        convert_u16_bounded(&u16_input, &mut f32_s, &mut i16_s, |f, i, s| cb(f, i, s));
    });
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
fn small_128_frame_callbacks_survive_two_second_consumer_stall_within_budget() {
    // Even if a host advertises 65,536 stereo frames, actual 128-frame stereo
    // callbacks at 48 kHz must buffer >= 2.0 seconds (750 callbacks) without
    // dropping chunks while staying within ~3 MiB of writer memory.
    let (chunk_samples, queue_cap, recycle_cap) = writer_pool_layout(48_000, 2);
    assert_eq!(chunk_samples % 2, 0, "stereo chunks must be frame-aligned");
    assert_eq!(recycle_cap, queue_cap + CHUNK_POOL_SLACK);
    assert!(queue_cap >= 750, "must buffer >= 2s of 128-frame @ 48kHz");
    let writer_bytes = recycle_cap * chunk_samples * std::mem::size_of::<i16>();
    assert!(
        writer_bytes <= 4 * 1024 * 1024,
        "writer pool {writer_bytes} bytes exceeded 4 MiB"
    );

    let (tap_q, tap_r) = crate::audio::stream_tap::stream_pool_capacities(pool_chunk_capacity(2));
    assert_eq!(tap_r, tap_q + crate::audio::stream_tap::STREAM_POOL_SLACK);
    let tap_bytes = tap_r * chunk_samples * std::mem::size_of::<i16>();
    assert!(tap_bytes <= 2 * 1024 * 1024);

    // Simulate 750 consecutive 128-frame stereo callbacks with a stalled consumer.
    let (writer_tx, _stalled_rx) = mpsc::sync_channel::<WriterMsg>(queue_cap);
    let (recycle_tx, recycle_rx) = mpsc::sync_channel::<Vec<i16>>(recycle_cap);
    for _ in 0..recycle_cap {
        recycle_tx.send(Vec::with_capacity(chunk_samples)).unwrap();
    }
    let dropped = AtomicU64::new(0);
    let small_callback = vec![42_i16; 128 * 2];
    for _ in 0..750 {
        enqueue_writer_chunk(
            &small_callback,
            &recycle_rx,
            &writer_tx,
            &recycle_tx,
            &dropped,
            false,
        );
    }
    assert_eq!(
        dropped.load(Ordering::SeqCst),
        0,
        "2 seconds of 128-frame callbacks must fit without drops"
    );
}

#[tokio::test]
async fn take_pending_stop_dispatches_synchronously_and_blocks_replacement_until_teardown() {
    let recorder_state = Arc::new(Mutex::new(AudioRecorder::new()));
    let (stop_tx, stop_rx) = mpsc::channel::<RecorderCommand>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let (worker_got_stop_tx, worker_got_stop_rx) = mpsc::channel::<Duration>();
    let interrupt = CaptureInterrupt::default();
    interrupt.attach(stop_tx.clone());

    let thread_handle = spawn_worker(move |_| {
        let cmd = stop_rx.recv().unwrap();
        let post_roll = match cmd {
            RecorderCommand::Stop { post_roll } => post_roll,
        };
        let _ = worker_got_stop_tx.send(post_roll);
        let _ = release_rx.recv_timeout(Duration::from_secs(5));
        Ok::<String, String>("Recording stopped by user".to_string())
    });

    {
        let recorder = recorder_state.lock().unwrap();
        *recorder.recording_handle.lock().unwrap() = Some(RecordingHandle {
            generation: 42,
            stop_tx,
            thread_handle,
            capture_metrics: Arc::new(Mutex::new(None)),
            interrupt: Some(interrupt.clone()),
        });
    }

    // 1. Detaching the pending stop dispatches RecorderCommand::Stop
    //    SYNCHRONOUSLY before `pending.wait()` is even polled/spawned!
    let pending = {
        let mut recorder = recorder_state.lock().unwrap();
        recorder
            .take_pending_stop(Duration::from_millis(250))
            .unwrap()
            .unwrap()
    };
    let received_post_roll = worker_got_stop_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("stop command must be sent synchronously before spawn_blocking");
    assert_eq!(received_post_roll, Duration::from_millis(250));

    // 2. While the stop is in flight, a replacement start is rejected AND a
    //    concurrent cancel discovers `in_flight_stop_for(42)` and awaits it.
    let in_flight = {
        let mut recorder = recorder_state.lock().unwrap();
        assert!(recorder.has_in_flight_stop());
        assert!(recorder.in_flight_stop_for(99).is_none());
        let start_err = recorder
            .start_recording(
                "/tmp/must-not-open.wav",
                None,
                false,
                43,
                CaptureInterrupt::default(),
                Arc::new(|| false),
                None,
                Instant::now(),
            )
            .unwrap_err();
        assert_eq!(start_err, "Already recording");
        recorder.in_flight_stop_for(42).unwrap()
    };

    let stop_task = tokio::spawn(pending.wait());
    let cancel_waiter = tokio::spawn(async move {
        in_flight.interrupt_now();
        in_flight.wait_async().await;
    });

    // Give cancel_waiter a tick to register; it must NOT complete while worker is still running.
    tokio::task::yield_now().await;
    assert!(interrupt.is_interrupted());
    assert!(!cancel_waiter.is_finished());

    // Release worker -> both stop_task and cancel_waiter complete, slot clears.
    release_tx.send(()).unwrap();
    let (res, _) = tokio::time::timeout(Duration::from_secs(2), stop_task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(res, Ok("Recording stopped by user".to_string()));
    tokio::time::timeout(Duration::from_secs(2), cancel_waiter)
        .await
        .unwrap()
        .unwrap();

    let recorder = recorder_state.lock().unwrap();
    assert!(!recorder.has_in_flight_stop());
    assert!(recorder.idle_for_update());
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
            generation: 1,
            stop_tx,
            thread_handle,
            capture_metrics: take_metrics,
            interrupt: Some(interrupt.clone()),
        });
    }

    let pending = {
        let mut recorder = recorder_state.lock().unwrap();
        assert!(recorder.is_recording());
        recorder
            .take_pending_stop(Duration::from_secs(5))
            .unwrap()
            .unwrap()
    };

    let stop_task = tokio::spawn(pending.stop_recording_with_post_roll(Duration::from_secs(5)));
    tokio::time::timeout(Duration::from_secs(2), entered_post_roll_rx)
        .await
        .expect("worker must enter post-roll promptly")
        .unwrap();

    {
        let recorder = recorder_state
            .try_lock()
            .expect("RecorderState mutex must not be held during stop wait");
        assert!(!recorder.is_recording());
        assert!(!recorder.recording_thread_finished());
        assert!(!recorder.idle_for_update());
        assert!(!recorder.capture_thread_finished());
    }

    interrupt.interrupt();
    let (result, metrics) = tokio::time::timeout(Duration::from_secs(2), stop_task)
        .await
        .expect("stop_recording_with_post_roll must finish promptly after interrupt")
        .unwrap();
    assert_eq!(result, Ok("Recording stopped by user".to_string()));
    assert_eq!(metrics, Some(expected_metrics));

    let recorder = recorder_state.lock().unwrap();
    assert!(recorder.idle_for_update());
    assert!(recorder.capture_thread_finished());
}
