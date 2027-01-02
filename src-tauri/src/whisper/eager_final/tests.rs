use super::*;
use crate::provider_capabilities::ProviderEngine;
use crate::recording::start_source::StartSource;
use crate::transcription::request::{
    EngineSelection, RequestContext, TimeoutPolicy, TranscriptionAudio,
};
use std::path::PathBuf;
use whisper_rs::{WhisperContext, WhisperContextParameters};

fn lifecycle() -> std::sync::MutexGuard<'static, ()> {
    crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub(super) fn mock_app() -> (tauri::App<tauri::test::MockRuntime>, tempfile::TempDir) {
    let root = tempfile::tempdir().unwrap();
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = root.path().to_str().unwrap().into();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .build(context)
        .unwrap();
    (app, root)
}

pub(super) fn dictation_take() -> u64 {
    let generation = crate::commands::audio::begin_recording_generation();
    crate::recording::queue::claim(
        &AppState::new(),
        generation,
        CancellationToken::new(),
        StartSource::Hotkey,
    );
    assert!(crate::recording::queue::desktop_dictation(generation));
    generation
}

pub(super) fn take_request(generation: u64) -> TranscriptionRequest {
    TranscriptionRequest {
        source: TranscriptionSource::DesktopRecording,
        audio: TranscriptionAudio::Bytes {
            bytes: Vec::new(),
            format_hint: None,
        },
        engine: EngineSelection::Explicit {
            engine: ProviderEngine::Whisper,
            model: TURBO.into(),
        },
        spoken_language: Some("en".into()),
        spoken_languages: Vec::new(),
        task: TranscriptionTask::Transcribe,
        context: RequestContext::default(),
        timeout: TimeoutPolicy::Interactive,
        cancellation: CancellationToken::new(),
        initial_prompt: None,
        parakeet_custom_vocabulary: None,
        audio_ctx: None,
        speed_mode_override: None,
        queue_wait: QueueWait::Take(generation),
    }
}

fn turbo_job() -> TranscriptionJob {
    TranscriptionJob {
        source: TranscriptionSource::DesktopRecording,
        engine: "whisper".into(),
        model: TURBO.into(),
        spoken_language: Some("en".into()),
        task: TranscriptionTask::Transcribe,
    }
}

fn turbo_at(path: &Path) -> ActiveEngineSelection {
    ActiveEngineSelection::Whisper {
        model_name: TURBO.into(),
        model_path: path.to_owned(),
    }
}

fn finish_on<R: Runtime>(
    app: &AppHandle<R>,
    generation: u64,
    path: &Path,
) -> Option<TranscriptionResult> {
    tauri::async_runtime::block_on(finish(
        app,
        &take_request(generation),
        &turbo_at(path),
        &turbo_job(),
    ))
}

fn model_path() -> PathBuf {
    PathBuf::from(std::env::var_os("VOICETYPR_TEST_WHISPER_MODEL").expect("pinned CPU model"))
}

fn cpu_model() -> Arc<Transcriber> {
    let model = Arc::new(Transcriber::cpu_for_test(&model_path()));
    assert_eq!(model.backend(), "cpu");
    model
}

fn speech_i16(seconds: usize) -> Vec<i16> {
    let (_, utterance) = speech();
    utterance
        .iter()
        .copied()
        .cycle()
        .take(seconds * 16_000 + 173)
        .map(|x| (x * f32::from(i16::MAX)).round() as i16)
        .collect()
}

struct CpuTake {
    sink: Sink,
    pending: Pending,
    cancellation: CancellationToken,
    raw: tempfile::NamedTempFile,
}

fn cpu_worker(
    model: &Arc<Transcriber>,
    generation: u64,
) -> (Worker, CancellationToken, tempfile::NamedTempFile) {
    let cancellation = CancellationToken::new();
    let raw = tempfile::Builder::new().suffix(".wav").tempfile().unwrap();
    let worker = Worker {
        mode: Mode::Eager,
        cancellation: cancellation.clone(),
        generation,
        raw: raw.path().to_owned(),
        rate: 16_000,
        language: "en",
        prompt: String::new(),
        model: Arc::downgrade(model),
        sidecar: None,
        gpu: false,
    };
    (worker, cancellation, raw)
}

fn cpu_take(model: &Arc<Transcriber>, generation: u64) -> CpuTake {
    let (worker, cancellation, raw) = cpu_worker(model, generation);
    let (sink, pending) = worker.start().unwrap();
    CpuTake {
        sink,
        pending,
        cancellation,
        raw,
    }
}

impl CpuTake {
    fn feed(&mut self, samples: &[i16]) {
        for chunk in samples.chunks(512) {
            wait_for(|| {
                self.sink.signals.queued.load(Ordering::Acquire) + chunk.len()
                    <= self.sink.budget / 2
                    || self.sink.signals.abort.load(Ordering::Acquire)
            });
            self.sink.send_frame(chunk);
        }
    }

    fn signals(&self) -> &Signals {
        &self.pending.stop
    }

    fn result(&mut self) -> Result<Output, Reason> {
        let mut result = self.pending.result.take().unwrap();
        let started = Instant::now();
        loop {
            match result.try_recv() {
                Ok(outcome) => return outcome,
                Err(oneshot::error::TryRecvError::Empty) => {
                    assert!(started.elapsed() < Duration::from_secs(300), "timed out");
                    std::thread::sleep(TICK);
                }
                Err(oneshot::error::TryRecvError::Closed) => panic!("worker dropped its result"),
            }
        }
    }

    fn write_raw(&self, samples: &[i16]) {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(self.raw.path(), spec).unwrap();
        for &sample in samples {
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();
        self.signals().wav_ready.store(true, Ordering::Release);
    }
}

fn wait_for(done: impl Fn() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < Duration::from_secs(300), "timed out");
        std::thread::sleep(TICK);
    }
}

fn first_window() -> usize {
    native::WINDOW + native::LOOKAHEAD + 1
}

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
        gpu: false,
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

    let _guard = lifecycle();
    let (app, _root) = mock_app();
    let generation = dictation_take();
    let compiled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let compiled_cb = compiled.clone();
    let factory = sink_factory(
        app.handle(),
        (false, false),
        ("whisper", TURBO),
        ("en", "en"),
        generation,
        Path::new("raw.wav"),
        move |_| {
            compiled_cb.store(true, std::sync::atomic::Ordering::SeqCst);
            None
        },
    );
    assert!(factory.is_none());
    assert!(
        !compiled.load(std::sync::atomic::Ordering::SeqCst),
        "flag off compiles no eager prompt"
    );
    assert_eq!(
        with_record(generation, |r| r.eager_final.is_none()),
        Some(true)
    );
    assert!(!retains_capture(generation));
    assert!(finish_on(app.handle(), generation, Path::new("turbo.bin")).is_none());
}

#[test]
#[ignore = "requires hash-checked public speech and a CPU Whisper model; runs in native CI"]
fn eager_off_cpu_backend_keeps_stock_final_on_cpu_fixture() {
    let _guard = lifecycle();
    let (app, _root) = mock_app();
    let generation = dictation_take();
    assert!(sink_factory(
        app.handle(),
        (true, false),
        ("whisper", TURBO),
        ("en", "en"),
        generation,
        Path::new("raw.wav"),
        |_| None
    )
    .is_some());
    let model = cpu_model();
    let (worker, _cancel, _raw) = cpu_worker(&model, generation);
    let key = Key {
        mode: Mode::Eager,
        model: model_path(),
        speed: false,
        language: "en",
        prompt: String::new(),
        sidecar: None,
    };
    assert!(start_on_metal(generation, worker, &model, key).is_none());
    assert_eq!(
        with_record(generation, |r| r
            .eager_final
            .as_ref()
            .map(|t| t.pending.is_none())),
        Some(Some(true)),
        "a CPU backend starts no eager worker"
    );
    assert!(!retains_capture(generation));
    assert!(finish_on(app.handle(), generation, &model_path()).is_none());
    assert_eq!(
        with_record(generation, |r| r.eager_final.as_ref().map(|t| t.reason)),
        Some(Some(Reason::NoModel)),
        "the counter line reports the stock route"
    );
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
    let lost_frames = tokio::task::spawn_blocking(|| {
        let _guard = lifecycle();
        let worker = Worker {
            mode: Mode::Eager,
            cancellation: CancellationToken::new(),
            generation: crate::commands::audio::begin_recording_generation(),
            raw: PathBuf::new(),
            rate: 48_000,
            language: "en",
            prompt: String::new(),
            model: Weak::new(),
            sidecar: None,
            gpu: false,
        };
        let (mut sink, mut pending) = worker.start().unwrap();
        sink.send_frame(&[1; 512]);
        sink.finalize(1);
        pending.result.take().unwrap().blocking_recv().unwrap()
    })
    .await
    .unwrap();
    assert!(matches!(lost_frames, Err(Reason::TapGap)));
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
        Err(Reason::Short)
    ));
    assert!(
        started.elapsed() < EAGER_WAIT,
        "no early window means no eager wait"
    );
    let (_stop, failed, mut pending) = signals_and_pending();
    assert!(failed.send(Err(Reason::TapGap)).is_ok());
    assert!(
        matches!(
            settle(&mut pending, true, || false, EAGER_WAIT).await,
            Err(Reason::TapGap)
        ),
        "a worker that failed before any window keeps its own reason"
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
    assert!(sink.finalize(0).is_none());
}

#[test]
#[ignore = "requires hash-checked public speech and a CPU Whisper model; runs in native CI"]
fn eager_cancel_after_committed_window_delivers_nothing_on_cpu_fixture() {
    let _guard = lifecycle();
    let model = cpu_model();
    let speech = speech_i16(65);
    for stale in [false, true] {
        let generation = dictation_take();
        let mut take = cpu_take(&model, generation);
        take.feed(&speech[..first_window()]);
        wait_for(|| take.signals().windows.load(Ordering::Acquire) >= 1);
        if stale {
            crate::commands::audio::begin_recording_generation();
        } else {
            take.cancellation.cancel();
        }
        let cancelled = || take.cancellation.is_cancelled() || take::abandoned(generation);
        assert!(matches!(
            tauri::async_runtime::block_on(settle(&mut take.pending, true, cancelled, EAGER_WAIT)),
            Err(Reason::Cancelled)
        ));
        assert!(
            matches!(take.result(), Err(Reason::Cancelled)),
            "stale={stale}"
        );
    }

    let generation = dictation_take();
    let mut next = cpu_take(&model, generation);
    next.feed(&speech);
    wait_for(|| next.signals().admitted.load(Ordering::Acquire) >= 1);
    next.sink.finalize(0);
    next.write_raw(&speech);
    let output = next
        .result()
        .expect("the next take decodes on a fresh state");
    assert_eq!(output.samples, speech.len());
    assert!(
        !next.signals().stages.read().contains(&NOT_REACHED),
        "a delivered take times every stage"
    );

    let short = &speech[..first_window()];
    let mut changed = cpu_take(&model, dictation_take());
    changed.feed(short);
    changed.sink.finalize(0);
    let mut other = short.to_vec();
    other[0] ^= 1;
    changed.write_raw(&other);
    assert!(matches!(changed.result(), Err(Reason::Mismatch)));
    let stages = changed.signals().stages.read();
    assert!(
        !stages[..3].contains(&NOT_REACHED) && stages[3..].iter().all(|&ms| ms == NOT_REACHED),
        "a fallback take keeps the stages it reached and marks the rest unreached"
    );
    let wav = read_pre_gain_pcm(next.raw.path()).unwrap();
    let context = model.eager_context();
    let mut batch = context.create_state().unwrap();
    let mut feed = |first, need, _| native::batch_window(&wav, first, need);
    native::run(
        &mut batch,
        native::params("en"),
        &mut feed,
        &|| false,
        c"",
        false,
    )
    .unwrap();
    let mut expected = native::segments(&batch, false);
    let gain = whisper_gain(&wav);
    let gained: Vec<f32> = wav.iter().map(|x| (x * gain).clamp(-1.0, 1.0)).collect();
    native::repair(
        context,
        native::params("en"),
        &gained,
        &mut expected,
        &|| false,
        c"",
        false,
    )
    .unwrap();
    assert!(!expected.is_empty(), "fixture must yield speech");
    same_segments(&output.pieces, &expected);
}

#[test]
#[ignore = "requires hash-checked public speech and a CPU Whisper model; runs in native CI"]
fn eager_tap_overflow_reports_tap_gap_on_cpu_fixture() {
    let _guard = lifecycle();
    let model = cpu_model();
    let speech = speech_i16(65);
    let held = ENGINE.acquire_blocking(EngineUse::Dictation);
    let mut take = cpu_take(&model, dictation_take());
    take.feed(&speech[..first_window()]);
    std::thread::sleep(Duration::from_millis(200));
    for chunk in speech[first_window()..].chunks(512) {
        take.sink.send_frame(chunk);
    }
    assert!(take.signals().dropped.load(Ordering::Acquire));
    drop(held);
    assert!(matches!(take.result(), Err(Reason::TapGap)));
    assert_eq!(take.signals().admitted.load(Ordering::Acquire), 0);
}

#[test]
#[ignore = "closes native admission for the whole process; runs alone in native CI"]
fn eager_quit_closes_admission_and_delivers_nothing_on_cpu_fixture() {
    let _guard = lifecycle();
    let model = cpu_model();
    let speech = speech_i16(65);
    let mut take = cpu_take(&model, dictation_take());
    take.feed(&speech[..first_window()]);
    wait_for(|| take.signals().admitted.load(Ordering::Acquire) >= 1);
    let mut quit = vad_shadow::begin_shutdown();
    assert!(
        vad_shadow::admit_native().is_none(),
        "quit closes admission"
    );
    quit.drain();
    assert!(matches!(
        tauri::async_runtime::block_on(settle(
            &mut take.pending,
            true,
            vad_shadow::native_stopping,
            EAGER_WAIT
        )),
        Err(Reason::Cancelled)
    ));
    assert!(matches!(take.result(), Err(Reason::Cancelled)));
    drop(quit);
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
    for (name, source) in [
        ("recorder", recorder),
        (
            "recorder_control",
            include_str!("../../audio/recorder_control.rs"),
        ),
        (
            "recorder_metrics",
            include_str!("../../audio/recorder_metrics.rs"),
        ),
        (
            "recorder_stream",
            include_str!("../../audio/recorder_stream.rs"),
        ),
        (
            "recorder_writer",
            include_str!("../../audio/recorder_writer.rs"),
        ),
    ] {
        let lower = source.to_lowercase();
        for forbidden in [
            "tail_shadow",
            "silero_vad",
            "vad_shadow",
            "eager_final",
            "overlap",
        ] {
            assert!(!lower.contains(forbidden), "{name} references {forbidden}");
        }
    }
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

/// A dictionary of `(phrase, spoken form, language)` entries, all enabled.
pub(super) fn dictionary(words: &[(&str, Option<&str>, &str)]) -> crate::writing::WritingSettings {
    crate::writing::WritingSettings {
        custom_words: words
            .iter()
            .map(|&(phrase, spoken, language)| crate::writing::CustomWord {
                scope: crate::writing::TermScope::Global,
                source: crate::writing::TermSource::Manual,
                phrase: phrase.into(),
                spoken_form: spoken.map(Into::into),
                language: Some(language.into()),
                enabled: true,
            })
            .collect(),
        ..Default::default()
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
fn overlap_admission_needs_its_own_flag_and_a_supported_sidecar() {
    for model in ["parakeet-tdt-0.6b-v3", "parakeet-ultra"] {
        assert_eq!(mode(false, false, PARAKEET, model), None);
        assert_eq!(mode(true, false, PARAKEET, model), None);
        assert_eq!(mode(true, true, PARAKEET, model), Some(Mode::Overlap));
    }
    assert_eq!(mode(false, true, PARAKEET, "parakeet-tdt-0.6b-v2"), None);
    assert_eq!(mode(false, true, "whisper", TURBO), None);
    assert_eq!(mode(true, true, "whisper", TURBO), Some(Mode::Eager));
}

#[test]
fn overlap_and_final_send_the_same_vocabulary() {
    use crate::parakeet::manager::ParakeetManager;
    let _guard = lifecycle();
    let (app, root) = mock_app();
    let app = app.handle();
    let store = app.store("settings").unwrap();
    store.set("labs_parakeet_vocabulary_bias", true);
    app.manage(AppState::new());
    app.manage(ParakeetManager::new(root.path().join("parakeet")));
    crate::writing::save_writing_settings(
        app,
        &dictionary(&[
            ("Voicetypr", Some("voice typer"), "en"),
            ("Moinul", None, "en"),
            ("Grüße", None, "de"),
        ]),
    )
    .unwrap();
    let model = "parakeet-tdt-0.6b-v3";
    let generation = dictation_take();
    let raw = root.path().join("raw.wav");
    let factory = sink_factory(
        app,
        (false, true),
        (PARAKEET, model),
        ("en", "en"),
        generation,
        &raw,
        |_| None,
    )
    .expect("an overlap take");
    drop(factory(16_000, 1).expect("the speculation starts"));
    let key = with_record(generation, |r| {
        r.eager_final.as_ref()?.key.as_ref()?.sidecar.clone()
    })
    .flatten()
    .expect("the speculation's sidecar key");

    let request = take_request(generation);
    assert!(
        key == SidecarKey::new(
            app,
            model,
            request.spoken_language.clone(),
            Some(generation)
        ),
        "finish matches the take's own key"
    );
    let definition = ParakeetManager::new(PathBuf::new())
        .get_model_definition(model)
        .unwrap();
    let audio = root.path().join("recording.wav");
    let speculative = ParakeetManager::transcribe_command(
        definition,
        &audio,
        key.language.clone(),
        false,
        key.vocabulary.clone(),
    );
    let options =
        crate::transcription::executor::parakeet_options(app, model, &request, false, None);
    assert_eq!(
        serde_json::to_value(&options.custom_vocabulary).unwrap(),
        serde_json::json!([{ "text": "Moinul" }, { "text": "Voicetypr" }]),
        "only enabled English spellings, without aliases or the German term"
    );
    let stock = ParakeetManager::transcribe_command(
        definition,
        &audio,
        options.language,
        options.translate,
        options.custom_vocabulary,
    );
    assert_eq!(
        serde_json::to_value(&speculative).unwrap(),
        serde_json::to_value(&stock).unwrap()
    );

    // Main also supports explicit request dictionaries. Even an empty override
    // must discard a speculation made with the desktop dictionary.
    store.set(OVERLAP_FLAG, true);
    let mut request = request;
    request.parakeet_custom_vocabulary = Some(Vec::new());
    let active = ActiveEngineSelection::Parakeet {
        model_name: model.into(),
    };
    let job = TranscriptionJob {
        engine: PARAKEET.into(),
        model: model.into(),
        ..turbo_job()
    };
    assert!(tauri::async_runtime::block_on(finish(app, &request, &active, &job)).is_none());
    assert_eq!(
        with_record(generation, |r| r.eager_final.as_ref().unwrap().reason),
        Some(Reason::Mismatch)
    );
    assert!(!retains_capture(generation));
}

#[test]
#[ignore = "timing harness: Metal Turbo model and a list of public 16 kHz WAVs; run by hand under the GPU lock"]
fn eager_tail_split_on_metal() {
    let _guard = lifecycle();
    let model = Arc::new(Transcriber::new(&model_path(), false).unwrap());
    assert_eq!(model.backend(), "metal");
    let list =
        std::env::var("VOICETYPR_EAGER_SPLIT_LIST").expect("file with one WAV path per line");
    let cuts: Vec<usize> = std::env::var("VOICETYPR_EAGER_SPLIT_SECONDS")
        .unwrap_or_else(|_| "0".into())
        .split(',')
        .map(|s| s.trim().parse().unwrap())
        .collect();
    println!("split take_s early_windows total_ms tail_ms decode_ms wav_wait_ms read_ms hash_ms gain_ms turn_ms repair_ms");
    for path in std::fs::read_to_string(list)
        .unwrap()
        .lines()
        .filter(|l| !l.is_empty())
    {
        let mut reader = hound::WavReader::open(path).unwrap();
        assert_eq!(reader.spec().sample_rate, 16_000);
        assert_eq!(reader.spec().channels, 1);
        let all: Vec<i16> = reader.samples::<i16>().map(Result::unwrap).collect();
        for &cut in &cuts {
            let take = if cut == 0 {
                &all[..]
            } else {
                &all[..(cut * 16_000).min(all.len())]
            };
            let generation = dictation_take();
            let raw = tempfile::Builder::new().suffix(".wav").tempfile().unwrap();
            let spec = hound::WavSpec {
                channels: 1,
                sample_rate: 16_000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            };
            let mut writer = hound::WavWriter::create(raw.path(), spec).unwrap();
            for &sample in take {
                writer.write_sample(sample).unwrap();
            }
            writer.finalize().unwrap();
            let worker = Worker {
                mode: Mode::Eager,
                cancellation: CancellationToken::new(),
                generation,
                raw: raw.path().to_owned(),
                rate: 16_000,
                language: if path.contains("/de-") { "de" } else { "en" },
                prompt: String::new(),
                model: Arc::downgrade(&model),
                sidecar: None,
                gpu: true,
            };
            let (mut sink, mut pending) = worker.start().unwrap();
            let started = Instant::now();
            for (i, chunk) in take.chunks(512).enumerate() {
                let due = Duration::from_secs_f64(((i + 1) * 512) as f64 / 16_000.0);
                if let Some(wait) = due.checked_sub(started.elapsed()) {
                    std::thread::sleep(wait);
                }
                sink.send_frame(chunk);
            }
            let released = Instant::now();
            sink.finalize(0);
            pending.stop.wav_ready.store(true, Ordering::Release);
            let out = pending
                .result
                .take()
                .unwrap()
                .blocking_recv()
                .unwrap()
                .unwrap();
            let total = released.elapsed();
            let stages = pending
                .stop
                .stages
                .read()
                .map(|ms| ms.to_string())
                .join(" ");
            println!(
                "split {:.1} {} {} {} {stages}",
                take.len() as f64 / 16_000.0,
                pending.stop.admitted.load(Ordering::Relaxed),
                total.as_millis(),
                out.tail.as_millis(),
            );
        }
    }
}

#[test]
#[ignore = "requires hash-checked public speech and a CPU Whisper model; runs in native CI"]
fn eager_admits_only_past_window_and_lookahead_on_cpu_fixture() {
    let _guard = lifecycle();
    let model = cpu_model();
    let speech = speech_i16(65);
    let mut take = cpu_take(&model, dictation_take());
    take.feed(&speech[..first_window() - 1]);
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(
        take.signals().admitted.load(Ordering::Acquire),
        0,
        "a full window plus lookahead is not enough to admit"
    );
    assert!(
        matches!(
            take.pending.result.as_mut().unwrap().try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ),
        "the worker is still waiting for one more sample"
    );
    take.feed(&speech[first_window() - 1..first_window()]);
    wait_for(|| take.signals().admitted.load(Ordering::Acquire) >= 1);
    take.cancellation.cancel();
    assert!(matches!(take.result(), Err(Reason::Cancelled)));
}

#[test]
#[ignore = "requires hash-checked public speech and a CPU Whisper model; runs in native CI"]
fn eager_and_preview_take_turns_on_the_model_on_cpu_fixture() {
    let _guard = lifecycle();
    let model = cpu_model();
    let speech = speech_i16(65);
    let mut take = cpu_take(&model, dictation_take());
    let stop = take.pending.stop.clone();

    let (entered, preview_entered) = mpsc::channel();
    let (release, preview_release) = mpsc::channel::<()>();
    let first = AtomicBool::new(true);
    let preview_model = model.clone();
    let preview = std::thread::spawn(move || {
        preview_model.decode_window(&[0.0; 16_000], Some("en"), move || {
            if first.swap(false, Ordering::AcqRel) {
                entered.send(()).unwrap();
                preview_release.recv().unwrap();
            }
            false
        })
    });
    preview_entered
        .recv_timeout(Duration::from_secs(60))
        .unwrap();
    take.feed(&speech[..first_window()]);
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(
        stop.admitted.load(Ordering::Acquire),
        0,
        "an in-flight preview holds the model, so no eager window starts"
    );
    release.send(()).unwrap();
    assert!(preview.join().unwrap().is_ok());
    wait_for(|| stop.admitted.load(Ordering::Acquire) >= 1);

    let seen = Arc::new(AtomicU32::new(u32::MAX));
    let (preview_seen, windows) = (seen.clone(), stop.clone());
    let once = AtomicBool::new(true);
    let preview_model = model.clone();
    let preview = std::thread::spawn(move || {
        preview_model.decode_window(&[0.0; 16_000], Some("en"), move || {
            if once.swap(false, Ordering::AcqRel) {
                preview_seen.store(windows.windows.load(Ordering::Acquire), Ordering::Release);
            }
            false
        })
    });
    take.feed(&speech[first_window()..]);
    assert!(preview.join().unwrap().is_ok());
    assert!(
        seen.load(Ordering::Acquire) >= 1,
        "a preview enters only after the eager window in flight has finished"
    );
    take.cancellation.cancel();
    assert!(matches!(take.result(), Err(Reason::Cancelled)));
}
