use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use voicetypr_speech::chunking::SAMPLE_RATE;

struct Fake {
    calls: Arc<AtomicUsize>,
    active: Arc<AtomicBool>,
    delay: Duration,
}
impl Model for Fake {
    fn transcribe_chunk(&mut self, samples: &[f32]) -> Result<Output, String> {
        assert!(
            !self.active.swap(true, Ordering::SeqCst),
            "workers overlapped"
        );
        assert!(samples.len() <= voicetypr_speech::chunking::MAX_SAMPLES);
        self.calls.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(self.delay);
        self.active.store(false, Ordering::SeqCst);
        Ok(Output {
            text: "word".into(),
            words: vec![Word {
                text: "word".into(),
                start: 0.0,
                end: samples.len() as f32 / SAMPLE_RATE as f32,
            }],
        })
    }
}
fn slot(loads: Arc<AtomicUsize>, calls: Arc<AtomicUsize>, delay: Duration) -> Slot<Fake> {
    Slot::new(move |_| {
        loads.fetch_add(1, Ordering::SeqCst);
        Ok(Fake {
            calls: Arc::clone(&calls),
            active: Arc::new(AtomicBool::new(false)),
            delay,
        })
    })
}
fn token() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}
fn admit(slot: &Slot<Fake>) -> Admitted<Fake> {
    slot.admit(Path::new("model"), &token()).unwrap()
}

fn wav_file_with_gap(seconds: usize, gap: std::ops::Range<usize>) -> tempfile::NamedTempFile {
    let file = tempfile::NamedTempFile::new().unwrap();
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: SAMPLE_RATE as u32,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(file.path(), spec).unwrap();
    for sample in 0..seconds * SAMPLE_RATE {
        writer
            .write_sample(if gap.contains(&sample) { 0i16 } else { 100i16 })
            .unwrap();
    }
    writer.finalize().unwrap();
    file
}

fn wav_file(seconds: usize) -> tempfile::NamedTempFile {
    wav_file_with_gap(seconds, 0..0)
}

fn assert_contiguous(words: &[Word], duration: f32) {
    assert_eq!(words.first().map(|word| word.start), Some(0.0));
    assert!(words
        .windows(2)
        .all(|pair| (pair[0].end - pair[1].start).abs() < 0.001));
    assert!((words.last().unwrap().end - duration).abs() < 0.001);
}

struct Recording {
    biased: bool,
    prepared: Arc<Mutex<Vec<bool>>>,
}
impl Model for Recording {
    fn transcribe_chunk(&mut self, _samples: &[f32]) -> Result<Output, String> {
        Ok(Output {
            text: if self.biased { "biased" } else { "plain" }.into(),
            words: Vec::new(),
        })
    }

    fn use_vocabulary(&mut self, list: Option<&BiasList>) {
        self.biased = list.is_some();
        self.prepared.lock().unwrap().push(self.biased);
    }
}

#[tokio::test]
async fn take_vocabulary_reaches_every_chunk_and_resets() {
    let prepared = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&prepared);
    let slot = Slot::new(move |_| {
        Ok(Recording {
            biased: false,
            prepared: Arc::clone(&recorded),
        })
    });
    slot.load("model".into(), token()).await.unwrap();
    let list = BiasList::for_take(
        true,
        super::super::own_v3::Pilot::TryOwn,
        Some("en"),
        &[crate::parakeet::messages::ParakeetVocabularyTerm {
            text: "Voicetypr".into(),
            aliases: Vec::new(),
        }],
    )
    .map(Arc::new);
    assert!(list.is_some());
    let file = wav_file(51);
    let mut texts = Vec::new();
    for vocabulary in [None, list, None] {
        let admitted = slot.admit(Path::new("model"), &token()).unwrap();
        let (output, _, ()) = slot
            .transcribe_wav_described(admitted, file.path().into(), token(), vocabulary, |_| ())
            .await
            .unwrap();
        texts.push(output.text);
    }
    assert_eq!(texts, ["plain plain", "biased biased", "plain plain"]);
    assert_eq!(*prepared.lock().unwrap(), [false, true, false]);
}

#[tokio::test]
async fn wav_worker_uses_bounded_windows_and_offsets() {
    let calls = Arc::new(AtomicUsize::new(0));
    let slot = slot(
        Arc::new(AtomicUsize::new(0)),
        Arc::clone(&calls),
        Duration::ZERO,
    );
    slot.load("model".into(), token()).await.unwrap();
    let file = wav_file(51);
    let (output, duration) = slot
        .transcribe_wav(admit(&slot), file.path().into(), token())
        .await
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(duration, 51.0);
    assert_eq!(
        output
            .words
            .iter()
            .map(|word| word.start)
            .collect::<Vec<_>>(),
        vec![0.0, 25.0]
    );
    assert_contiguous(&output.words, duration);
}

#[tokio::test]
async fn wav_worker_cuts_in_quiet_gap_and_transcribes_remainder() {
    let calls = Arc::new(AtomicUsize::new(0));
    let slot = slot(
        Arc::new(AtomicUsize::new(0)),
        Arc::clone(&calls),
        Duration::ZERO,
    );
    slot.load("model".into(), token()).await.unwrap();
    let file = wav_file_with_gap(55, 27 * SAMPLE_RATE..29 * SAMPLE_RATE);
    let (output, duration) = slot
        .transcribe_wav(admit(&slot), file.path().into(), token())
        .await
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(duration, 55.0);
    assert!(output.words[0].end > 27.0 && output.words[0].end < 29.0);
    assert_contiguous(&output.words, duration);
}

#[tokio::test]
async fn wav_worker_continuous_speech_and_short_eof() {
    let calls = Arc::new(AtomicUsize::new(0));
    let slot = slot(
        Arc::new(AtomicUsize::new(0)),
        Arc::clone(&calls),
        Duration::ZERO,
    );
    slot.load("model".into(), token()).await.unwrap();
    let file = wav_file(100);
    let (output, duration) = slot
        .transcribe_wav(admit(&slot), file.path().into(), token())
        .await
        .unwrap();
    assert_eq!(duration, 100.0);
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    assert_eq!(output.words[0].end, 25.0);
    assert_contiguous(&output.words, duration);

    let file = wav_file(7);
    let (output, duration) = slot
        .transcribe_wav(admit(&slot), file.path().into(), token())
        .await
        .unwrap();
    assert_eq!(duration, 7.0);
    assert_eq!(output.words.len(), 1);
    assert_contiguous(&output.words, duration);
}

#[tokio::test]
async fn wav_worker_checks_cancellation_after_inference() {
    let calls = Arc::new(AtomicUsize::new(0));
    let slot = slot(
        Arc::new(AtomicUsize::new(0)),
        Arc::clone(&calls),
        Duration::from_millis(70),
    );
    slot.load("model".into(), token()).await.unwrap();
    let file = wav_file(51);
    let cancel = token();
    let future = slot.transcribe_wav(admit(&slot), file.path().into(), Arc::clone(&cancel));
    let cancel_task = async {
        while calls.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        cancel.store(true, Ordering::SeqCst);
    };
    let (result, ()) = tokio::join!(future, cancel_task);
    assert_eq!(result.unwrap_err(), "Transcription cancelled");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn idempotent_load_and_serialized_workers() {
    let loads = Arc::new(AtomicUsize::new(0));
    let calls = Arc::new(AtomicUsize::new(0));
    let slot = slot(
        Arc::clone(&loads),
        Arc::clone(&calls),
        Duration::from_millis(5),
    );
    slot.load("model".into(), token()).await.unwrap();
    slot.load("model".into(), token()).await.unwrap();
    assert_eq!(loads.load(Ordering::SeqCst), 1);
    let (a, b) = tokio::join!(
        slot.transcribe(vec![0.1], token()),
        slot.transcribe(vec![0.1], token())
    );
    assert!(a.is_ok() && b.is_ok());
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_transcription_queued_behind_another_pauses_its_clock_and_can_be_cancelled() {
    let slot = Arc::new(slot(
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicUsize::new(0)),
        Duration::from_millis(400),
    ));
    slot.load("model".into(), token()).await.unwrap();
    let file_job = tokio::spawn({
        let slot = Arc::clone(&slot);
        async move { slot.transcribe(vec![0.1], token()).await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;

    let clock = crate::transcription::engine_clock::EngineClock::new();
    let cancel = token();
    let take = tokio::spawn(clock.scope({
        let slot = Arc::clone(&slot);
        let cancel = Arc::clone(&cancel);
        async move { slot.transcribe(vec![0.1], cancel).await }
    }));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(clock.is_queued());

    cancel.store(true, Ordering::SeqCst);
    let result = tokio::time::timeout(Duration::from_millis(200), take)
        .await
        .expect("a queued take gives up on cancel without waiting for the file job")
        .unwrap();
    assert_eq!(result.unwrap_err(), "Transcription cancelled");
    assert!(!clock.is_queued());
    assert!(file_job.await.unwrap().is_ok());
}

#[tokio::test]
async fn cancel_between_chunks_and_reject_late_result() {
    let slot = slot(
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicUsize::new(0)),
        Duration::from_millis(60),
    );
    slot.load("model".into(), token()).await.unwrap();
    let cancel = token();
    let future = slot.transcribe(vec![0.1; 51 * SAMPLE_RATE], Arc::clone(&cancel));
    let cancel_task = async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        cancel.store(true, Ordering::SeqCst);
    };
    let (result, ()) = tokio::join!(future, cancel_task);
    assert_eq!(result.unwrap_err(), "Transcription cancelled");
}

#[tokio::test]
async fn own_v3_cancel_drops_late_generation() {
    struct Late {
        started: Option<tokio::sync::oneshot::Sender<()>>,
        saw_cancel: Arc<AtomicBool>,
    }

    impl Model for Late {
        fn transcribe_chunk(&mut self, _: &[f32]) -> Result<Output, String> {
            panic!("the owned adapter must receive the generation guard")
        }

        fn transcribe_chunk_with_cancel(
            &mut self,
            _: &[f32],
            cancelled: &(dyn Fn() -> bool + Sync),
        ) -> Result<Output, String> {
            if let Some(started) = self.started.take() {
                started.send(()).unwrap();
                let deadline = std::time::Instant::now() + Duration::from_secs(2);
                while !cancelled() && std::time::Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(1));
                }
                self.saw_cancel.store(cancelled(), Ordering::SeqCst);
            }
            Ok(Output {
                text: "test result".into(),
                words: vec![],
            })
        }
    }

    let (started, in_chunk) = tokio::sync::oneshot::channel();
    let started = Mutex::new(Some(started));
    let saw_cancel = token();
    let slot = Slot::new({
        let saw_cancel = Arc::clone(&saw_cancel);
        move |_| {
            Ok(Late {
                started: started.lock().unwrap().take(),
                saw_cancel: Arc::clone(&saw_cancel),
            })
        }
    });
    slot.load("own".into(), token()).await.unwrap();
    let take = slot.transcribe(vec![0.1; 320], token());
    let supersede = async {
        in_chunk.await.unwrap();
        slot.load("ort".into(), token()).await.unwrap();
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(4), async {
        tokio::join!(take, supersede)
    })
    .await
    .unwrap();
    assert!(saw_cancel.load(Ordering::SeqCst));
    assert_eq!(result.unwrap_err(), "Transcription cancelled");
    assert_eq!(
        slot.transcribe(vec![0.1; 320], token()).await.unwrap().text,
        "test result"
    );
}

#[tokio::test]
async fn queued_preload_after_shutdown_never_runs_its_factory() {
    let loads = Arc::new(AtomicUsize::new(0));
    let slot = slot(
        Arc::clone(&loads),
        Arc::new(AtomicUsize::new(0)),
        Duration::ZERO,
    );
    let local_model_gate = AsyncMutex::new(());
    let whisper_worker = local_model_gate.lock().await;
    let (queued_tx, queued_rx) = tokio::sync::oneshot::channel();
    let preload = async {
        queued_tx.send(()).unwrap();
        let _gate = local_model_gate.lock().await;
        slot.load("model".into(), token()).await
    };
    let exit = async {
        queued_rx.await.unwrap();
        // Exit must not wait for the Whisper-owned local-model gate.
        slot.shutdown().await;
        drop(whisper_worker);
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(preload, exit)
    })
    .await
    .expect("shutdown must finish before releasing the queued preload");
    assert_eq!(result.unwrap_err(), "Parakeet is shutting down");
    assert_eq!(loads.load(Ordering::SeqCst), 0);

    // Neither reusable unload nor repeated shutdown can reopen admission.
    slot.unload().await;
    slot.shutdown().await;
    assert_eq!(
        slot.load("another-model".into(), token())
            .await
            .unwrap_err(),
        "Parakeet is shutting down"
    );
    assert_eq!(loads.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn load_queued_on_lifecycle_cannot_reopen_after_shutdown_starts() {
    let loads = Arc::new(AtomicUsize::new(0));
    let slot = Arc::new(slot(
        Arc::clone(&loads),
        Arc::new(AtomicUsize::new(0)),
        Duration::ZERO,
    ));
    let lifecycle = slot.hooks().lifecycle.lock().await;
    let load = slot.load("model".into(), token());
    let exit = async {
        let closing = Arc::clone(&slot);
        let shutdown = tokio::spawn(async move { closing.shutdown().await });
        while slot.ensure_not_shutdown().is_ok() {
            tokio::task::yield_now().await;
        }
        drop(lifecycle);
        shutdown.await.unwrap();
    };
    let (result, ()) =
        tokio::time::timeout(Duration::from_secs(2), async { tokio::join!(load, exit) })
            .await
            .expect("shutdown and the queued load must drain");
    assert_eq!(result.unwrap_err(), "Parakeet is shutting down");
    assert_eq!(loads.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn ordinary_unload_still_allows_model_switching() {
    let loads = Arc::new(AtomicUsize::new(0));
    let slot = slot(
        Arc::clone(&loads),
        Arc::new(AtomicUsize::new(0)),
        Duration::ZERO,
    );
    slot.load("first-model".into(), token()).await.unwrap();
    slot.unload().await;
    slot.load("second-model".into(), token()).await.unwrap();
    assert_eq!(loads.load(Ordering::SeqCst), 2);
    assert_eq!(
        slot.transcribe(vec![0.1], token()).await.unwrap().text,
        "word"
    );
}

#[tokio::test]
async fn unload_recloses_admission_after_a_loader_crosses_its_epoch_check() {
    let slot = Arc::new(slot(
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicUsize::new(0)),
        Duration::ZERO,
    ));
    // Pause a loader after its epoch check while it owns the lifecycle gate.
    let lifecycle = slot.hooks().lifecycle.lock().await;
    let unloading = Arc::clone(&slot);
    let unload = tokio::spawn(async move { unloading.unload().await });
    tokio::time::timeout(Duration::from_secs(1), async {
        while slot.hooks().unload_epoch.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    // Reproduce the stores the paused loader can make after begin_unload.
    slot.hooks().admitting.store(true, Ordering::SeqCst);
    slot.hooks().cancel_worker.store(false, Ordering::SeqCst);
    drop(lifecycle);
    unload.await.unwrap();
    assert!(!slot.hooks().admitting.load(Ordering::SeqCst));
    assert!(slot.hooks().cancel_worker.load(Ordering::SeqCst));
    assert_eq!(
        slot.transcribe(vec![0.1], token()).await.unwrap_err(),
        "Transcription cancelled"
    );
}

#[tokio::test]
async fn replacing_another_model_leaves_the_loaded_one_running() {
    let calls = Arc::new(AtomicUsize::new(0));
    let slot = slot(
        Arc::new(AtomicUsize::new(0)),
        Arc::clone(&calls),
        Duration::from_millis(80),
    );
    slot.load("v3".into(), token()).await.unwrap();
    let take = slot.transcribe(vec![0.1], token());
    let other = async {
        while calls.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        slot.unload_if_holding(Path::new("ultra"), &token()).await;
    };
    let (result, ()) = tokio::join!(take, other);
    assert!(result.is_ok());
    slot.unload_if_holding(Path::new("v3"), &token()).await;
    assert_eq!(
        slot.transcribe(vec![0.1], token()).await.unwrap_err(),
        "Transcription cancelled"
    );
}

/// Holds every chunk in inference until the test lets it go.
struct Held {
    entered: Arc<AtomicUsize>,
    release: Arc<AtomicBool>,
}
impl Model for Held {
    fn transcribe_chunk(&mut self, _samples: &[f32]) -> Result<Output, String> {
        self.entered.fetch_add(1, Ordering::SeqCst);
        while !self.release.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(Output {
            text: "word".into(),
            words: Vec::new(),
        })
    }
}
/// Lets held workers go even when an assertion fails, so the runtime can stop.
struct ReleaseOnDrop(Arc<AtomicBool>);
impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}
fn held_slot() -> (Slot<Held>, Arc<AtomicUsize>, Arc<AtomicBool>) {
    let entered = Arc::new(AtomicUsize::new(0));
    let release = Arc::new(AtomicBool::new(false));
    let (factory_entered, factory_release) = (Arc::clone(&entered), Arc::clone(&release));
    let slot = Slot::new(move |_| {
        Ok(Held {
            entered: Arc::clone(&factory_entered),
            release: Arc::clone(&factory_release),
        })
    });
    (slot, entered, release)
}
async fn until(condition: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("condition never held");
}

#[tokio::test]
async fn publishing_the_loaded_model_lets_admitted_takes_finish_first() {
    let (slot, entered, release) = held_slot();
    let _release = ReleaseOnDrop(Arc::clone(&release));
    slot.load("v3".into(), token()).await.unwrap();
    let running = slot.transcribe(vec![0.1], token());
    let queued = slot.transcribe(vec![0.1], token());
    let publish = async {
        until(|| entered.load(Ordering::SeqCst) == 1).await;
        let never = token();
        let unload = slot.unload_if_holding(Path::new("v3"), &never);
        tokio::pin!(unload);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut unload)
                .await
                .is_err(),
            "the publish must wait for the takes"
        );
        release.store(true, Ordering::SeqCst);
        tokio::time::timeout(Duration::from_secs(5), unload)
            .await
            .expect("the publish never ran");
    };
    let (running, queued, ()) = tokio::join!(running, queued, publish);
    assert_eq!(running.unwrap().text, "word");
    assert_eq!(queued.unwrap().text, "word");
    assert_eq!(
        slot.admit(Path::new("v3"), &token()).err().unwrap(),
        "Transcription cancelled"
    );
    slot.load("v3".into(), token()).await.unwrap();
    assert!(slot.admit(Path::new("v3"), &token()).is_ok());
}

#[tokio::test]
async fn a_cancelled_publish_stops_waiting_and_keeps_the_model() {
    let (slot, entered, release) = held_slot();
    let _release = ReleaseOnDrop(Arc::clone(&release));
    slot.load("v3".into(), token()).await.unwrap();
    let running = slot.transcribe(vec![0.1], token());
    let publish = async {
        until(|| entered.load(Ordering::SeqCst) == 1).await;
        let cancel = token();
        let unload = slot.unload_if_holding(Path::new("v3"), &cancel);
        tokio::pin!(unload);
        assert!(tokio::time::timeout(Duration::from_millis(50), &mut unload)
            .await
            .is_err());
        cancel.store(true, Ordering::SeqCst);
        tokio::time::timeout(Duration::from_secs(5), unload)
            .await
            .expect("a cancelled publish kept waiting");
        release.store(true, Ordering::SeqCst);
    };
    let (running, ()) = tokio::join!(running, publish);
    assert_eq!(running.unwrap().text, "word");
    assert!(slot.admit(Path::new("v3"), &token()).is_ok());
}

#[tokio::test]
async fn a_take_is_admitted_only_on_the_model_it_names() {
    let (slot, _, release) = held_slot();
    release.store(true, Ordering::SeqCst);
    slot.load("v3".into(), token()).await.unwrap();
    assert_eq!(
        slot.admit(Path::new("ultra"), &token()).err().unwrap(),
        "Parakeet model is not loaded"
    );
    assert!(slot.admit(Path::new("v3"), &token()).is_ok());
}

#[tokio::test]
async fn unload_supersedes_in_flight_load() {
    let started = Arc::new(AtomicBool::new(false));
    let started_for_factory = Arc::clone(&started);
    let slot = Slot::new(move |_| {
        started_for_factory.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(80));
        Ok(Fake {
            calls: Arc::new(AtomicUsize::new(0)),
            active: Arc::new(AtomicBool::new(false)),
            delay: Duration::ZERO,
        })
    });
    let load = slot.load("model".into(), token());
    let unload = async {
        while !started.load(Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
        slot.unload().await;
    };
    let (result, ()) = tokio::join!(load, unload);
    assert_eq!(result.unwrap_err(), "Transcription cancelled");
    assert_eq!(
        slot.transcribe(vec![0.1], token()).await.unwrap_err(),
        "Transcription cancelled"
    );
}

#[tokio::test]
async fn unload_waits_for_worker_and_discards_its_result() {
    let calls = Arc::new(AtomicUsize::new(0));
    let slot = slot(
        Arc::new(AtomicUsize::new(0)),
        Arc::clone(&calls),
        Duration::from_millis(80),
    );
    slot.load("model".into(), token()).await.unwrap();
    let future = slot.transcribe(vec![0.1], token());
    let unload = async {
        while calls.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        slot.unload().await;
    };
    let (result, ()) = tokio::join!(future, unload);
    assert_eq!(result.unwrap_err(), "Transcription cancelled");
    assert_eq!(
        slot.transcribe(vec![0.1], token()).await.unwrap_err(),
        "Transcription cancelled"
    );
}
