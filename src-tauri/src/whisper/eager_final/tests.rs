use super::*;
use std::path::PathBuf;
use whisper_rs::{WhisperContext, WhisperContextParameters};

fn signals_and_pending() -> (
    Arc<Signals>,
    oneshot::Sender<Result<Output, Reason>>,
    Pending,
) {
    let stop = Arc::new(Signals::default());
    let (send, receive) = oneshot::channel();
    let pending = Pending {
        stop: stop.clone(),
        result: Some(receive),
    };
    (stop, send, pending)
}

fn output() -> Output {
    Output {
        pieces: vec![native::Segment("fixture".into(), 0, 100)],
        samples: native::WINDOW + 1,
        tail: Duration::ZERO,
        cut: None,
        sidecar: None,
    }
}

fn admitted(pending: &Pending) {
    pending.stop.admitted.store(1, Ordering::Relaxed);
}

fn run_worker(samples: usize) -> (Result<Output, Reason>, u32) {
    let _guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let worker = Worker {
        mode: Mode::Eager,
        cancellation: CancellationToken::new(),
        generation: crate::commands::audio::begin_recording_generation(),
        raw: PathBuf::new(),
        rate: 16_000,
        language: "en",
        prompt: String::new(),
        model: Weak::new(),
        sidecar: None,
    };
    let (mut sink, mut pending) = worker.start().unwrap();
    let frame = [0_i16; 512];
    let mut sent = 0;
    while sent < samples {
        let n = (samples - sent).min(frame.len());
        sink.send_frame(&frame[..n]);
        sent += n;
        while sink.signals.queued.load(Ordering::Acquire) > 64 * frame.len() {
            std::thread::yield_now();
        }
    }
    assert!(!sink.signals.dropped.load(Ordering::Acquire));
    sink.finalize(0);
    let result = pending.result.take().unwrap().blocking_recv().unwrap();
    (result, pending.stop.admitted.load(Ordering::Relaxed))
}

fn push_fixture(pcm: &mut Pcm, samples: &[i16]) {
    for (i, chunk) in samples.chunks(809).enumerate() {
        let split = (i * 43) % chunk.len();
        pcm.push(&chunk[..split]).unwrap();
        pcm.push(&chunk[split..]).unwrap();
    }
}

fn speech() -> (PathBuf, Vec<f32>) {
    let path =
        PathBuf::from(std::env::var_os("VOICETYPR_TEST_SPEECH_WAV").expect("pinned speech WAV"));
    let pcm = read_pre_gain_pcm(&path).unwrap();
    (path, pcm)
}

fn cpu_context() -> WhisperContext {
    let path =
        PathBuf::from(std::env::var_os("VOICETYPR_TEST_WHISPER_MODEL").expect("pinned CPU model"));
    let mut params = WhisperContextParameters::default();
    params.use_gpu(false);
    WhisperContext::new_with_params(path, params).unwrap()
}

fn same_segments(a: &[native::Segment], b: &[native::Segment]) {
    assert_eq!(a.len(), b.len(), "segment count differs");
    for (native::Segment(at, a0, a1), native::Segment(bt, b0, b1)) in a.iter().zip(b) {
        assert!(
            at.as_bytes() == bt.as_bytes() && (a0, a1) == (b0, b1),
            "segment bytes or timing differs"
        );
    }
}

#[test]
#[ignore = "requires hash-checked public speech and a CPU Whisper model; runs in native CI"]
fn eager_window_local_batch_matches_bytes_on_cpu_fixture() {
    let (_, utterance) = speech();
    let pcm_raw: Vec<f32> = utterance
        .iter()
        .copied()
        .cycle()
        .take(65 * 16_000 + 173)
        .collect();
    let quantized: Vec<i16> = pcm_raw
        .iter()
        .map(|&x| (x * f32::from(i16::MAX)).round() as i16)
        .collect();
    let pcm_raw: Vec<f32> = quantized
        .iter()
        .map(|&x| f32::from(x) / f32::from(i16::MAX))
        .collect();
    let context = cpu_context();
    let args = native::params("en");
    let mut batch = context.create_state().unwrap();
    let mut stream = context.create_state().unwrap();
    let mut batch_feed = |first, need, _| native::batch_window(&pcm_raw, first, need);
    native::run(
        &mut batch,
        args.clone(),
        &mut batch_feed,
        &|| false,
        c"",
        false,
    )
    .unwrap();
    let mut pcm = Pcm::new(16_000).unwrap();
    let mut cursor = 0;
    let mut early = 0;
    let mut streamed = |first, need, previous| {
        pcm.recycle(previous, first).ok()?;
        while cursor < need && cursor < quantized.len() {
            let n = 1 + (cursor.wrapping_mul(13) % 2047);
            let end = (cursor + n).min(quantized.len());
            pcm.push(&quantized[cursor..end]).ok()?;
            cursor = end;
        }
        if cursor == quantized.len() {
            pcm.flush().ok()?;
        } else {
            early += 1;
        }
        pcm.window(first, need).ok()
    };
    native::run(
        &mut stream,
        args.clone(),
        &mut streamed,
        &|| false,
        c"",
        false,
    )
    .unwrap();
    assert!(early >= 2);
    let mut a = native::segments(&batch, false);
    let mut b = native::segments(&stream, false);
    assert!(!a.is_empty(), "fixture must yield speech");
    same_segments(&a, &b);
    native::repair(
        &context,
        args.clone(),
        &pcm_raw,
        &mut a,
        &|| false,
        c"",
        false,
    )
    .unwrap();
    native::repair(&context, args, &pcm_raw, &mut b, &|| false, c"", false).unwrap();
    same_segments(&a, &b);
    assert!(join(&a, "en").as_bytes() == join(&b, "en").as_bytes());
}

#[test]
fn eager_only_admits_after_window_and_fft_lookahead() {
    let need = native::WINDOW + native::LOOKAHEAD;
    let mut pcm = Pcm::new(16_000).unwrap();
    pcm.extend(&vec![0.1; need - 1]);
    assert!(!use_window_local(pcm.total));
    pcm.extend(&[0.1]);
    let full = pcm.window(0, need).unwrap();
    assert_eq!(full.samples.len(), need);
    assert!(!full.eof);
    pcm.recycle(Some(full), need - native::HISTORY).unwrap();
    let tail = [0.2; 1600];
    pcm.extend(&tail);
    pcm.flush().unwrap();
    let partial = pcm
        .window(need - native::HISTORY, 2 * need - native::LOOKAHEAD)
        .unwrap();
    assert!(partial.eof);
    assert_eq!(partial.available, need + 1600);
}

#[test]
fn eager_off_uses_existing_whisper_final() {
    assert!(!eligible(false, TURBO));
    assert!(!eligible(true, "large-v3"));
    assert!(!eligible(true, "parakeet"));
    assert!(eligible(true, TURBO));
    assert!(!supported_capture(48_000, 2));
    assert!(!supported_capture(96_000, 1));
    assert!(!retains_capture(u64::MAX));
    let lease = Arc::new(native::ModelLease::default());
    let (entered, event) = mpsc::channel();
    let stock = lease.clone();
    std::thread::spawn(move || {
        let _preview = stock.preview();
        let _final = stock.final_decode();
        let _other_final = stock.final_decode();
        entered.send(()).unwrap();
    });
    event
        .recv_timeout(Duration::from_secs(2))
        .expect("without an eager session, stock preview and finals never wait on each other");
}

#[tokio::test]
async fn eager_cancel_discards_committed_windows_without_delivery() {
    let (stale, send, mut pending) = signals_and_pending();
    stale.windows.store(1, Ordering::Relaxed);
    admitted(&pending);
    assert!(send.send(Ok(output())).is_ok());
    let checks = std::cell::Cell::new(0);
    let esc_during_wait = || {
        checks.set(checks.get() + 1);
        checks.get() > 1
    };
    assert!(matches!(
        settle(&mut pending, true, esc_during_wait, EAGER_WAIT).await,
        Err(Reason::Cancelled)
    ));
    drop(pending);
    assert!(stale.abort.load(Ordering::Acquire));
    let (next, _next_send, _next_pending) = signals_and_pending();
    assert_eq!(next.windows.load(Ordering::Acquire), 0);
    assert!(!next.abort.load(Ordering::Acquire));
}

#[tokio::test]
async fn eager_final_failure_uses_full_retained_audio_once() {
    for failure in [Reason::TapGap, Reason::Mismatch, Reason::Native] {
        let (stop, send, mut pending) = signals_and_pending();
        admitted(&pending);
        assert!(send.send(Err(failure)).is_ok());
        assert!(
            matches!(settle(&mut pending, true, || false, EAGER_WAIT).await, Err(e) if e == failure)
        );
        assert!(pending.result.is_none());
        drop(pending);
        assert!(stop.abort.load(Ordering::Acquire));
    }
    let (_stop, late, mut pending) = signals_and_pending();
    admitted(&pending);
    assert!(matches!(
        settle(&mut pending, true, || false, Duration::ZERO).await,
        Err(Reason::Timeout)
    ));
    assert!(late.send(Ok(output())).is_err());
    let (_stop, _never, mut pending) = signals_and_pending();
    let started = Instant::now();
    assert!(matches!(
        settle(&mut pending, true, || false, EAGER_WAIT).await,
        Err(Reason::NoEarly)
    ));
    assert!(
        started.elapsed() < EAGER_WAIT,
        "no early window means no eager wait"
    );
    let (_stop, _send, mut pending) = signals_and_pending();
    admitted(&pending);
    assert!(matches!(
        settle(&mut pending, false, || false, EAGER_WAIT).await,
        Err(Reason::Mismatch)
    ));
}

#[test]
fn eager_preview_serializes_gpu_and_never_owns_pill() {
    fn waits_for(lease: &Arc<native::ModelLease>, held: native::Lease<'_>, eager: bool) {
        let (entered, event) = mpsc::channel();
        let other = lease.clone();
        let waiter = std::thread::spawn(move || {
            let _held = if eager {
                other.eager()
            } else {
                other.preview()
            };
            entered.send(()).unwrap();
        });
        assert!(event.recv_timeout(Duration::from_millis(50)).is_err());
        drop(held);
        event.recv_timeout(Duration::from_secs(2)).unwrap();
        waiter.join().unwrap();
    }
    let lease = Arc::new(native::ModelLease::default());
    waits_for(&lease, lease.final_decode(), true);
    waits_for(&lease, lease.preview(), true);
    waits_for(&lease, lease.eager(), false);
    let (send, _receive) = mpsc::channel();
    let mut sink = Sink {
        send,
        signals: Arc::new(Signals::default()),
        budget: usize::MAX,
        finalised: false,
    };
    sink.send_frame(&[1, 2, 3]);
    assert_eq!(sink.finalize(0), None);
}

#[test]
fn eager_quit_tracks_resident_native_state() {
    vad_shadow::for_native_drain_test(|resident, drain| {
        let model = native::ModelLease::default();
        let active = model.eager();
        assert!(!drain());
        drop(active);
        assert!(!drain(), "between windows still owns a native state");
        drop(resident);
        assert!(drain());
    });
}

#[test]
fn eager_short_take_never_starts_an_early_window() {
    for n in [
        0,
        8_000,
        native::WINDOW - 1,
        native::WINDOW,
        native::WINDOW + native::LOOKAHEAD,
    ] {
        assert!(!use_window_local(n));
    }
    assert!(use_window_local(native::WINDOW + native::LOOKAHEAD + 1));
    for n in [0, native::WINDOW, native::WINDOW + native::LOOKAHEAD] {
        let (result, early) = run_worker(n);
        assert!(matches!(result, Err(Reason::Short)), "{n} samples");
        assert_eq!(early, 0);
    }
    let (result, early) = run_worker(native::WINDOW + native::LOOKAHEAD + 1);
    assert!(
        matches!(result, Err(Reason::NoModel)),
        "one sample past the window passes the gate to native admission"
    );
    assert_eq!(early, 0);
}

#[test]
fn eager_capture_pcm_matches_authoritative_wav() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let samples: Vec<_> = (0_i32..49_693)
        .map(|i| (i.wrapping_mul(12473) % 65_536) as i16)
        .collect();
    for rate in [16_000, 44_100, 48_000] {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(file.path(), spec).unwrap();
        for &sample in &samples {
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();
        let wav = read_pre_gain_pcm(file.path()).unwrap();
        let mut pcm = Pcm::new(rate).unwrap();
        push_fixture(&mut pcm, &samples);
        pcm.flush().unwrap();
        assert!(
            pcm.matches(&wav),
            "pre-gain PCM or resampler flush differs at {rate} Hz"
        );
        let mut different = wav;
        different[0] = f32::from_bits(different[0].to_bits() ^ 1);
        assert!(!pcm.matches(&different));
    }
}

#[tokio::test]
async fn eager_short_take_final_is_byte_identical_to_stock() {
    let short = native::WINDOW + native::LOOKAHEAD;
    let (worker_result, early) = tokio::task::spawn_blocking(move || run_worker(short))
        .await
        .unwrap();
    assert!(matches!(worker_result, Err(Reason::Short)));
    let (stop, send, mut pending) = signals_and_pending();
    stop.admitted.store(early, Ordering::Relaxed);
    assert!(send.send(worker_result).is_ok());
    let started = Instant::now();
    assert!(
        matches!(
            settle(&mut pending, true, || false, EAGER_WAIT).await,
            Err(Reason::Short)
        ),
        "flag-on short takes hand the executor no eager result, so today's final runs unchanged"
    );
    assert!(started.elapsed() < EAGER_WAIT);
}

#[tokio::test]
async fn eager_wait_is_bounded_and_outside_recorder_join() {
    let recorder = include_str!("../../audio/recorder.rs");
    assert!(recorder.contains("join_within(STOP_JOIN_TIMEOUT)"));
    assert!(!recorder.contains("eager_final"));
    assert_eq!(EAGER_WAIT, Duration::from_secs(3));
    let (signals, late, mut pending) = signals_and_pending();
    assert!(matches!(
        wait_with_budget(&mut pending, Duration::ZERO).await,
        Err(Reason::Timeout)
    ));
    drop(pending);
    assert!(signals.abort.load(Ordering::Acquire));
    assert!(late.send(Ok(output())).is_err());
}

#[test]
fn eager_tap_feed_never_allocates_or_blocks_in_callback() {
    let _guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let generation = crate::commands::audio::begin_recording_generation();
    let (send, receive) = mpsc::channel();
    let signals = Arc::new(Signals::default());
    let sink = Sink {
        send,
        signals: signals.clone(),
        budget: 639,
        finalised: false,
    };
    let (tap, finish) = crate::audio::stream_tap::spawn_noop_worker(
        generation,
        640,
        Arc::new(|| false),
        Some(Box::new(sink)),
    )
    .into_rt();
    crate::audio::stream_tap::enqueue_frame_rt(&tap, &[7; 640]);
    let _hold_without_receiving = receive;
    let _summary = finish
        .finalize()
        .join_within(Duration::from_secs(2))
        .expect("tap worker must not block on full eager queue");
    assert!(signals.dropped.load(Ordering::Acquire));

    let (send, _undrained) = mpsc::channel();
    let mut sink = Sink {
        send,
        signals: Arc::new(Signals::default()),
        budget: 48_000 * FEED_SECONDS,
        finalised: false,
    };
    for _ in 0..(48_000 * FEED_SECONDS / 512) {
        sink.send_frame(&[1; 512]);
    }
    assert!(
        !sink.signals.dropped.load(Ordering::Acquire),
        "a window of 48 kHz callbacks queues while a window decodes"
    );
    sink.send_frame(&[1; 512]);
    assert!(sink.signals.dropped.load(Ordering::Acquire));
}
