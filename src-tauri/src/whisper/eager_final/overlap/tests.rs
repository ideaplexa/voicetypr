use super::*;
use crate::commands::audio::begin_recording_generation;
use crate::transcription::engine_priority::ENGINE;
use std::path::PathBuf;

/// The post-roll the corpus takes are cut at: C = end - 250 ms.
pub(super) const POST_ROLL_MS: usize = 250;
/// Abort to worker exit, the brief's bound.
pub(super) const ABORT_BOUND: Duration = Duration::from_millis(150);

pub(super) fn lifecycle() -> std::sync::MutexGuard<'static, ()> {
    crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub(super) fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

pub(super) fn worker(
    generation: u64,
    model: Weak<Transcriber>,
    cancellation: CancellationToken,
) -> Worker {
    Worker {
        mode: Mode::Overlap,
        cancellation,
        generation,
        raw: PathBuf::new(),
        rate: 16_000,
        language: "en",
        prompt: String::new(),
        model,
        sidecar: None,
        gpu: true,
    }
}

/// The tap's delivery of one take in irregular frames, with the release mark set
/// when exactly `release` frames have been delivered.
pub(super) fn feed(sink: &mut Sink, frames: &[i16], release: usize, pending: &mut Pending) {
    let mut sent = 0;
    let mut step = 0_usize;
    while sent < frames.len() {
        step += 1;
        let mut n = 1 + step.wrapping_mul(97) % 1023;
        if sent < release {
            n = n.min(release - sent);
        }
        let end = (sent + n).min(frames.len());
        sink.send_frame(&frames[sent..end]);
        sent = end;
        if sent == release {
            let _ = pending
                .stop
                .release
                .set(pending.stop.delivered.load(Ordering::Acquire));
        }
        if sent < release {
            keep_pace(sink, pending);
        }
    }
    sink.finalize(0);
}

/// Waits while the worker is more than 64 Ki samples behind the tap, unless it
/// has already returned; its result stays where the consume finds it.
pub(super) fn keep_pace(sink: &Sink, pending: &mut Pending) {
    while sink.signals.queued.load(Ordering::Acquire) > 1 << 16 {
        match pending.result.as_mut().map(|r| r.try_recv()) {
            Some(Ok(result)) => {
                let (send, receive) = oneshot::channel();
                let _ = send.send(result);
                pending.result = Some(receive);
                return;
            }
            Some(Err(oneshot::error::TryRecvError::Empty)) => std::thread::yield_now(),
            _ => return,
        }
    }
}

pub(super) fn quantize(samples: &[f32]) -> Vec<i16> {
    samples
        .iter()
        .map(|&x| (x * f32::from(i16::MAX)).round() as i16)
        .collect()
}

/// Native whisper/ggml logs carry decoded tokens. Every take and fixture is
/// opened through here, and only while they go to the discard-only hook.
pub(super) fn quiet_native_logs() {
    silero_vad::initialize_logging();
    assert!(
        silero_vad::native_logs_discarded(),
        "whisper/ggml logging is on; no take is opened"
    );
}

pub(super) fn open_take(path: &Path) -> hound::WavReader<std::io::BufReader<std::fs::File>> {
    quiet_native_logs();
    hound::WavReader::open(path).unwrap()
}

pub(super) fn take_pcm(path: &Path) -> Vec<f32> {
    quiet_native_logs();
    read_pre_gain_pcm(path).unwrap()
}

pub(super) fn speech() -> Vec<f32> {
    let path =
        PathBuf::from(std::env::var_os("VOICETYPR_TEST_SPEECH_WAV").expect("pinned speech WAV"));
    let pcm = take_pcm(&path);
    // The 16 bits the tap would deliver.
    quantize(&pcm)
        .iter()
        .map(|&x| f32::from(x) / f32::from(i16::MAX))
        .collect()
}

/// Real speech long enough that its decode is still running when it is stopped.
pub(super) fn long_take() -> Vec<i16> {
    take_of(60)
}

pub(super) fn take_of(seconds: usize) -> Vec<i16> {
    let utterance = speech();
    quantize(
        &utterance
            .iter()
            .copied()
            .cycle()
            .take(seconds * 16_000)
            .collect::<Vec<_>>(),
    )
}

fn metal_model() -> Arc<Transcriber> {
    quiet_native_logs();
    let path =
        PathBuf::from(std::env::var_os("VOICETYPR_OVERLAP_MODEL").expect("a Whisper model file"));
    let model =
        Transcriber::new(&path, crate::commands::settings::DEFAULT_WHISPER_SPEED_MODE).unwrap();
    assert_eq!(model.backend(), "metal");
    Arc::new(model)
}

pub(super) fn write_wav(path: &Path, frames: &[i16]) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 16_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    for &s in frames {
        writer.write_sample(s).unwrap();
    }
    writer.finalize().unwrap();
}

pub(super) fn scratch() -> tempfile::TempDir {
    match std::env::var_os("VOICETYPR_OVERLAP_SCRATCH") {
        Some(dir) => tempfile::tempdir_in(dir).unwrap(),
        None => tempfile::tempdir().unwrap(),
    }
}

fn armed(signals: &Signals, cut: usize, wav: &[f32]) {
    signals.rate.store(16_000, Ordering::Release);
    let _ = signals.release.set(cut);
    let _ = signals.prefix.set(Prefix {
        cut,
        digest: digest(&wav[..cut]),
    });
}

/// The non-speculative final's own budget for this take.
pub(super) fn final_budget(raw: &Path) -> Option<Duration> {
    crate::transcription::executor::watchdog_budget_for(
        raw,
        &crate::transcription::request::TimeoutPolicy::Interactive,
    )
}

pub(super) type Scorer = fn(&[f32]) -> Result<Vec<f32>, &'static str>;

pub(super) fn checks(raw: PathBuf, post_roll_speech: Option<bool>) -> Checks<Scorer> {
    Checks {
        raw,
        post_roll_speech,
        silero,
    }
}

/// A speculation that only ends when it is told to stop, holding a dictation
/// engine turn like the real one. The flag turns true once it let go of it.
fn endless_speculation(signals: Arc<Signals>) -> (Pending, Arc<AtomicBool>) {
    let (done, result) = oneshot::channel();
    let stop = signals.clone();
    let returned = Arc::new(AtomicBool::new(false));
    let gone = returned.clone();
    let (held, holding) = mpsc::channel();
    std::thread::spawn(move || {
        let stopped = || stop.abort.load(Ordering::Acquire);
        let turn = final_turn(&stopped);
        held.send(()).unwrap();
        while !stopped() {
            std::thread::sleep(Duration::from_millis(1));
        }
        drop(turn);
        gone.store(true, Ordering::Release);
        let _ = done.send(Err(Reason::Cancelled));
    });
    holding.recv().unwrap();
    (
        Pending {
            stop: signals,
            result: Some(result),
        },
        returned,
    )
}

/// Silence after the speech: a pause, then the post-roll.
pub(super) fn pause_then_post_roll(frames: &mut Vec<i16>) -> usize {
    frames.extend(std::iter::repeat_n(0, RATE / 2));
    let release = frames.len();
    frames.extend(std::iter::repeat_n(0, RATE * POST_ROLL_MS / 1000));
    release
}

pub(super) fn row_id(group: &str, path: &Path) -> String {
    let name = path.file_name().unwrap().to_string_lossy();
    let digest = Sha256::digest(format!("{group}\0{name}").as_bytes());
    hex::encode(digest)[..16].to_owned()
}

#[test]
#[ignore = "Mac Metal: VOICETYPR_OVERLAP_MODEL and VOICETYPR_OVERLAP_TAKES, under the crew GPU lock"]
fn overlap_delivers_bytes_equal_to_the_non_speculative_final() {
    let model = metal_model();
    let list =
        std::fs::read_to_string(std::env::var_os("VOICETYPR_OVERLAP_TAKES").expect("a take list"))
            .unwrap();
    let rows: Vec<(String, String, PathBuf)> = list
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let mut parts = l.splitn(3, '\t');
            let group = parts.next().unwrap().to_owned();
            let lang = parts.next().unwrap().to_owned();
            (group, lang, PathBuf::from(parts.next().unwrap()))
        })
        .collect();
    let (from, to) = std::env::var("VOICETYPR_OVERLAP_RANGE")
        .ok()
        .and_then(|r| {
            let (a, b) = r.split_once(':')?;
            Some((a.parse().ok()?, b.parse().ok()?))
        })
        .unwrap_or((0, rows.len()));
    let files = std::env::var_os("VOICETYPR_OVERLAP_SCRATCH").map(|_| scratch());
    let mut groups: std::collections::BTreeMap<String, [usize; 5]> = Default::default();
    let mut first_mismatch = None;
    for (group, lang, path) in &rows[from..to.min(rows.len())] {
        let _guard = lifecycle();
        let counts = groups.entry(group.clone()).or_default();
        counts[0] += 1;
        let lang = language(Some(lang.as_str()));
        let mut reader = open_take(path);
        let spec = reader.spec();
        assert_eq!(spec.channels, 1);
        let frames: Vec<i16> = reader.samples::<i16>().map(Result::unwrap).collect();
        let release = frames.len() - spec.sample_rate as usize * POST_ROLL_MS / 1000;

        let generation = begin_recording_generation();
        let mut take = worker(generation, Arc::downgrade(&model), CancellationToken::new());
        take.rate = spec.sample_rate;
        take.language = lang;
        let (mut sink, mut pending) = take.start().unwrap();
        feed(&mut sink, &frames, release, &mut pending);
        let speculative = pending.result.take().unwrap().blocking_recv().unwrap();

        let cut = release * RATE / spec.sample_rate as usize;
        let pre = take_pcm(path);
        let (canon, _) = normalize_samples(pre[..cut].to_vec());
        let stock = model.transcribe_canon(&canon, Some(lang), Some(""), || false);
        let equal = match (&speculative, &stock) {
            (Ok(output), Ok(stock)) => {
                output.cut == Some(cut)
                    && delivered(output, lang) == (stock.raw_text.clone(), stock.segments.clone())
            }
            (Err(Reason::Native), Ok(stock)) if stock.raw_text.is_empty() => {
                counts[2] += 1;
                true
            }
            _ => false,
        };
        if equal {
            counts[1] += 1;
        } else if first_mismatch.is_none() {
            first_mismatch = Some(row_id(group, path));
        }
        // The literal stock route for public takes: the raw cut to C frames,
        // normalised to a WAV file and decoded from that file.
        if let (Some(dir), true, Ok(stock)) = (&files, group != "founder", &stock) {
            let raw = dir.path().join("raw.wav");
            let mut writer = hound::WavWriter::create(&raw, spec).unwrap();
            for &s in &frames[..release] {
                writer.write_sample(s).unwrap();
            }
            writer.finalize().unwrap();
            let normalized =
                crate::audio::normalizer::normalize_to_whisper_wav(&raw, dir.path()).unwrap();
            let file = model
                .transcribe_with_metadata_with_prompt(
                    &normalized,
                    Some(lang),
                    false,
                    None,
                    None,
                    || false,
                )
                .unwrap();
            counts[3] += 1;
            if (file.raw_text.as_str(), &file.segments)
                == (stock.raw_text.as_str(), &stock.segments)
            {
                counts[4] += 1;
            } else if first_mismatch.is_none() {
                first_mismatch = Some(row_id(group, path));
            }
            let _ = std::fs::remove_file(&raw);
            let _ = std::fs::remove_file(&normalized);
        }
    }
    let mut all = true;
    for (group, [takes, equal, empty, files, file_equal]) in &groups {
        println!(
            "\noverlap_bytes group={group} equal={equal}/{takes} empty_fallbacks={empty} file_route_equal={file_equal}/{files}"
        );
        all &= equal == takes && file_equal == files;
    }
    println!(
        "overlap_bytes first_mismatch={}",
        first_mismatch.as_deref().unwrap_or("none")
    );
    assert!(
        all,
        "speculative bytes differ from the non-speculative final"
    );
}

#[test]
#[ignore = "requires the pinned real-speech WAV (VOICETYPR_TEST_SPEECH_WAV); runs in native CI"]
fn overlap_discards_when_post_roll_holds_speech() {
    let utterance = speech();
    let whole = silero(&utterance).unwrap();
    let skip = (MIN_AUDIO_SAMPLES + RATE / 4).div_ceil(SILERO_WINDOW);
    let word = whole
        .iter()
        .enumerate()
        .skip(skip)
        .find(|(_, &p)| p >= 0.9)
        .expect("the fixture speaks after its first half second")
        .0;
    let end = ((word + 1) * SILERO_WINDOW + RATE / 10).min(utterance.len());
    let cut = end - RATE * POST_ROLL_MS / 1000;
    let spoken = &utterance[..end];
    assert_eq!(
        tail(spoken, cut, Some(false), silero),
        Err(Reason::TailSpeech)
    );
    let from = cut.saturating_sub(SILERO_CONTEXT);
    let scores = silero(&spoken[from..]).unwrap();
    let heard = scores
        .iter()
        .enumerate()
        .filter(|&(i, _)| from + (i + 1) * SILERO_WINDOW > cut)
        .map(|(_, &p)| p)
        .fold(0.0_f32, f32::max);
    println!("\noverlap_tail silero_post_roll_max_p={heard:.2}");
    assert!(
        heard >= SILERO_SPEECH,
        "Silero hears the word in the post-roll too"
    );

    let mut quiet = quantize(&utterance);
    let quiet_cut = pause_then_post_roll(&mut quiet);
    let quiet: Vec<f32> = quiet
        .iter()
        .map(|&x| f32::from(x) / f32::from(i16::MAX))
        .collect();
    assert_eq!(tail(&quiet, quiet_cut, Some(false), silero), Ok(()));
    assert_eq!(
        tail(&quiet, quiet_cut, Some(true), silero),
        Err(Reason::TailSpeech),
        "the recorder's flag alone discards"
    );
    assert_eq!(
        tail(&quiet, quiet_cut, Some(false), |_| Err("unavailable")),
        Err(Reason::TailUnknown),
        "no Silero verdict discards"
    );
    assert_eq!(
        tail(&quiet, quiet_cut, None, silero),
        Err(Reason::TailUnknown)
    );

    let dir = scratch();
    let raw = dir.path().join("recording.wav");
    write_wav(&raw, &quantize(spoken));
    let wav = take_pcm(&raw);
    let signals = Arc::new(Signals::default());
    armed(&signals, cut, &wav);
    let (mut pending, returned) = endless_speculation(signals.clone());
    let started = Instant::now();
    let verdict = runtime().block_on(settle(
        &mut pending,
        true,
        || None,
        checks(raw, Some(false)),
        Some(EAGER_WAIT),
    ));
    assert!(matches!(verdict, Err(Reason::TailSpeech)));
    assert!(
        returned.load(Ordering::Acquire),
        "the speculation stopped before the final"
    );
    assert!(signals.abort.load(Ordering::Acquire));
    assert!(pending.result.is_none(), "nothing left to deliver later");
    assert!(
        !ENGINE.dictation_pending(),
        "the full-take final is free to start"
    );
    assert!(
        started.elapsed() < EAGER_WAIT,
        "the discard never waits for the speculation"
    );
}

#[test]
#[ignore = "Mac Metal: VOICETYPR_OVERLAP_MODEL and VOICETYPR_TEST_SPEECH_WAV, under the crew GPU lock"]
fn overlap_discards_on_cancel_escape_and_error() {
    let model = metal_model();
    let frames = long_take();
    let release = frames.len() - RATE * POST_ROLL_MS / 1000;
    let rt = runtime();
    let mut bounds = Vec::new();
    for case in ["cancel", "escape"] {
        let _guard = lifecycle();
        let generation = begin_recording_generation();
        let token = CancellationToken::new();
        let take = worker(generation, Arc::downgrade(&model), token.clone());
        let (mut sink, mut pending) = take.start().unwrap();
        feed(&mut sink, &frames, release, &mut pending);
        while !ENGINE.dictation_pending() {
            std::thread::sleep(Duration::from_millis(1));
        }
        std::thread::sleep(Duration::from_millis(200));
        let receiver = pending.result.as_mut().unwrap();
        assert!(
            matches!(
                receiver.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ),
            "{case}: the decode is still running"
        );
        let started = Instant::now();
        if case == "escape" {
            token.cancel();
        }
        let stopped = || Some(Reason::Cancelled);
        let result = rt.block_on(settle(
            &mut pending,
            true,
            stopped,
            checks(PathBuf::new(), Some(false)),
            Some(EAGER_WAIT),
        ));
        let settled = started.elapsed();
        while ENGINE.dictation_pending() || Arc::strong_count(&model) != 1 {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "{case}: never let go"
            );
            std::thread::sleep(Duration::from_micros(200));
        }
        let freed = started.elapsed();
        println!(
            "\noverlap_abort case={case} settle_ms={} worker_free_ms={}",
            settled.as_millis(),
            freed.as_millis()
        );
        assert!(
            matches!(result, Err(Reason::Cancelled)),
            "{case}: nothing delivered"
        );
        assert!(pending.result.is_none());
        bounds.push((case, freed));
    }
    for (case, freed) in bounds {
        assert!(freed <= ABORT_BOUND, "{case}: {freed:?} after abort");
    }
    // A decode error: the decode returns an error and the consume delivers nothing.
    let error = speculate(&model, &[0; 100], "en", "", 100, || false);
    assert!(matches!(error, Err(Reason::Native)));
    let signals = Arc::new(Signals::default());
    let (send, receive) = oneshot::channel();
    let mut pending = Pending {
        stop: signals.clone(),
        result: Some(receive),
    };
    let dir = scratch();
    let raw = dir.path().join("recording.wav");
    let quiet = vec![0_i16; 2 * RATE];
    write_wav(&raw, &quiet);
    armed(&signals, RATE, &take_pcm(&raw));
    assert!(send.send(error).is_ok());
    let result = rt.block_on(settle(
        &mut pending,
        true,
        || None,
        checks(raw, Some(false)),
        Some(EAGER_WAIT),
    ));
    assert!(matches!(result, Err(Reason::Native)));
}

#[test]
fn overlap_discards_on_stale_generation() {
    let _guard = lifecycle();
    let rt = runtime();
    let generation = begin_recording_generation();
    let take = worker(generation, Weak::new(), CancellationToken::new());
    let (mut sink, mut pending) = take.start().unwrap();
    sink.send_frame(&[0; 1600]);
    let signals = pending.stop.clone();
    let _newer = begin_recording_generation();
    assert!(take::abandoned(generation));
    let started = Instant::now();
    let result = rt.block_on(settle(
        &mut pending,
        true,
        || take::abandoned(generation).then_some(Reason::Stale),
        checks(PathBuf::new(), Some(false)),
        Some(EAGER_WAIT),
    ));
    assert!(matches!(result, Err(Reason::Stale)));
    assert!(signals.abort.load(Ordering::Acquire));
    assert!(
        pending.result.is_none(),
        "the old speculation cannot deliver later"
    );
    assert!(started.elapsed() < RELEASE_WAIT);

    // The old take's worker also stops on its own once a newer take began.
    let old = begin_recording_generation();
    let take = worker(old, Weak::new(), CancellationToken::new());
    let (mut sink, mut pending) = take.start().unwrap();
    sink.send_frame(&[0; 1600]);
    let _newer = begin_recording_generation();
    let result = pending.result.take().unwrap().blocking_recv().unwrap();
    assert!(matches!(result, Err(Reason::Cancelled)));
    assert!(!pending.stop.abort.load(Ordering::Acquire));
}

#[test]
#[ignore = "Mac Metal: VOICETYPR_OVERLAP_MODEL and VOICETYPR_TEST_SPEECH_WAV, under the crew GPU lock"]
fn overlap_never_delays_overlaps_or_outlives_the_real_final() {
    let model = metal_model();
    let rt = runtime();
    let dir = scratch();
    let mut frames = long_take();
    let release = pause_then_post_roll(&mut frames);
    let raw = dir.path().join("recording.wav");
    write_wav(&raw, &frames);

    // Forced discard: the recorder heard speech in the post-roll.
    {
        let _guard = lifecycle();
        let generation = begin_recording_generation();
        let take = worker(generation, Arc::downgrade(&model), CancellationToken::new());
        let (mut sink, mut pending) = take.start().unwrap();
        feed(&mut sink, &frames, release, &mut pending);
        while !ENGINE.dictation_pending() {
            std::thread::sleep(Duration::from_millis(1));
        }
        std::thread::sleep(Duration::from_millis(200));
        let signals = pending.stop.clone();
        let watching = Arc::new(AtomicBool::new(true));
        let watch = watching.clone();
        let watcher = std::thread::spawn(move || {
            while watch.load(Ordering::Acquire) {
                if signals.abort.load(Ordering::Acquire) {
                    return Some(Instant::now());
                }
                std::thread::sleep(Duration::from_micros(100));
            }
            None
        });
        let started = Instant::now();
        let result = rt.block_on(settle(
            &mut pending,
            true,
            || None,
            checks(raw.clone(), Some(true)),
            Some(EAGER_WAIT),
        ));
        let settled = Instant::now();
        let free_at_return = !ENGINE.dictation_pending() && Arc::strong_count(&model) == 1;
        while ENGINE.dictation_pending() || Arc::strong_count(&model) != 1 {
            assert!(started.elapsed() < Duration::from_secs(10), "never let go");
            std::thread::sleep(Duration::from_micros(100));
        }
        let released = Instant::now();
        let turn = rt
            .block_on(ENGINE.acquire(EngineUse::Dictation, || false))
            .unwrap();
        let final_start = Instant::now();
        watching.store(false, Ordering::Release);
        let aborted = watcher
            .join()
            .unwrap()
            .expect("the discard aborted the worker");
        let release_ms = released.duration_since(aborted);
        println!(
            "\noverlap_discard checks_ms={} release_after_discard_ms={} finish_returned_after_discard_ms={} final_start_after_discard_ms={}",
            aborted.duration_since(started).as_millis(),
            release_ms.as_millis(),
            settled.duration_since(aborted).as_millis(),
            final_start.duration_since(aborted).as_millis()
        );
        assert!(matches!(result, Err(Reason::TailSpeech)));
        assert!(released <= final_start);
        assert!(
            release_ms <= ABORT_BOUND,
            "{release_ms:?} after the discard"
        );
        assert!(
            free_at_return || settled.duration_since(aborted) >= RELEASE_WAIT,
            "finish returns only after the worker let go, unless its bounded wait expired"
        );
        let pre = take_pcm(&raw);
        let (canon, _) = normalize_samples(pre);
        let full = model.transcribe_canon(&canon, Some("en"), Some(""), || false);
        drop(turn);
        assert!(
            full.is_ok_and(|o| !o.raw_text.is_empty()),
            "the real final runs on the full take"
        );
    }

    // Accepted: one engine run for the take, and it is the speculation.
    let _guard = lifecycle();
    let generation = begin_recording_generation();
    let take = worker(generation, Arc::downgrade(&model), CancellationToken::new());
    let watching = Arc::new(AtomicBool::new(true));
    let watch = watching.clone();
    let counter = std::thread::spawn(move || {
        let (mut starts, mut held) = (0, false);
        while watch.load(Ordering::Acquire) {
            let now = ENGINE.dictation_pending();
            if now && !held {
                starts += 1;
            }
            held = now;
            std::thread::sleep(Duration::from_micros(200));
        }
        starts
    });
    let (mut sink, mut pending) = take.start().unwrap();
    feed(&mut sink, &frames, release, &mut pending);
    let budget = final_budget(&raw);
    let accepted = rt.block_on(settle(
        &mut pending,
        true,
        || None,
        checks(raw, Some(false)),
        budget,
    ));
    watching.store(false, Ordering::Release);
    assert_eq!(
        counter.join().unwrap(),
        1,
        "engine starts for an accepted take"
    );
    assert!(accepted.is_ok_and(|o| o.cut == Some(release)));
}

#[test]
#[ignore = "Mac Metal: VOICETYPR_OVERLAP_MODEL and VOICETYPR_TEST_SPEECH_WAV, under the crew GPU lock"]
fn overlap_long_take_is_delivered_from_the_speculation_past_three_seconds() {
    let model = metal_model();
    let rt = runtime();
    let dir = scratch();
    let mut frames = take_of(300);
    let release = pause_then_post_roll(&mut frames);
    let raw = dir.path().join("recording.wav");
    write_wav(&raw, &frames);
    let budget = final_budget(&raw);
    assert!(budget.is_some_and(|budget| budget > EAGER_WAIT));

    let _guard = lifecycle();
    let generation = begin_recording_generation();
    let take = worker(generation, Arc::downgrade(&model), CancellationToken::new());
    let watching = Arc::new(AtomicBool::new(true));
    let watch = watching.clone();
    let counter = std::thread::spawn(move || {
        let (mut starts, mut held) = (0, false);
        while watch.load(Ordering::Acquire) {
            let now = ENGINE.dictation_pending();
            if now && !held {
                starts += 1;
            }
            held = now;
            std::thread::sleep(Duration::from_micros(200));
        }
        starts
    });
    let (mut sink, mut pending) = take.start().unwrap();
    feed(&mut sink, &frames, release, &mut pending);
    let started = Instant::now();
    let accepted = rt.block_on(settle(
        &mut pending,
        true,
        || None,
        checks(raw, Some(false)),
        budget,
    ));
    let waited = started.elapsed();
    watching.store(false, Ordering::Release);
    let starts = counter.join().unwrap();
    println!(
        "\noverlap_long waited_ms={} engine_starts={starts}",
        waited.as_millis()
    );
    assert!(
        waited > EAGER_WAIT,
        "the speculation must outlast 3 s for this test to mean anything"
    );
    assert!(
        accepted.is_ok_and(|o| o.cut == Some(release)),
        "delivered from the speculation"
    );
    assert_eq!(starts, 1, "engine starts for the take");
}

#[test]
fn overlap_opens_no_take_while_native_logging_is_on() {
    let _guard = lifecycle();
    let dir = scratch();
    let path = dir.path().join("founder.wav");
    write_wav(&path, &[0; 1600]);
    assert_eq!(open_take(&path).duration(), 1600);
    let opened = silero_vad::with_native_logs_rerouted(|| {
        std::panic::catch_unwind(|| open_take(&path).duration())
    });
    assert!(opened.is_err(), "a take opened while logging was on");
    assert!(
        silero_vad::native_logs_discarded(),
        "the discard-only hook is back"
    );
    assert_eq!(take_pcm(&path).len(), 1600);
}

#[test]
fn overlap_publishes_nothing_to_the_pill() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/src/whisper/eager_final");
    let names = "overlap ../eager_final native types capture worker pcm finish telemetry";
    for name in names.split(' ') {
        let source = std::fs::read_to_string(format!("{root}/{name}.rs")).unwrap();
        for call in ["emit", "pill", "publish", "transcription::stream"] {
            assert!(!source.contains(call), "{name} has {call}");
        }
    }
    let overlap = include_str!("../overlap.rs");
    assert!(
        !overlap.contains("AppHandle"),
        "the overlap has no handle to publish with"
    );
}

#[test]
fn overlap_rejects_when_silent_post_roll_changes_normalizer_gain() {
    let _guard = lifecycle();
    let dir = scratch();
    let raw = dir.path().join("quiet_gain_flip.wav");
    // 20 windows (400 ms) of steady quiet voiced-level signal (flat envelope -> 10x gain cap),
    // followed by 250 ms of silent post-roll (drops the 10th-percentile floor -> 32x gain).
    let cut = 20 * LEVEL_WINDOW;
    let post_roll = RATE * POST_ROLL_MS / 1000;
    let mut frames = Vec::with_capacity(cut + post_roll);
    for i in 0..cut {
        let phase = (i as f32) * 2.0 * std::f32::consts::PI * 220.0 / (RATE as f32);
        frames.push((phase.sin() * 0.02 * f32::from(i16::MAX)).round() as i16);
    }
    frames.extend(std::iter::repeat_n(0i16, post_roll));
    write_wav(&raw, &frames);

    let wav = take_pcm(&raw);
    let cut_gain = whisper_gain(&wav[..cut]);
    let full_gain = whisper_gain(&wav);
    assert!(
        (cut_gain - full_gain).abs() > 1.0,
        "fixture must trigger a normalizer gain shift (cut={cut_gain}, full={full_gain})"
    );

    let signals = Arc::new(Signals::default());
    armed(&signals, cut, &wav);
    let (tx, rx) = oneshot::channel();
    let _ = tx.send(Ok(Output {
        pieces: Vec::new(),
        samples: cut,
        tail: Duration::from_millis(1),
        cut: Some(cut),
        sidecar: None,
    }));
    let mut pending = Pending {
        stop: signals,
        result: Some(rx),
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    let result = rt.block_on(settle(
        &mut pending,
        true,
        || None,
        Checks {
            raw,
            post_roll_speech: Some(false),
            silero: |samples: &[f32]| Ok(vec![0.0; samples.len().div_ceil(SILERO_WINDOW)]),
        },
        Some(Duration::from_secs(1)),
    ));
    assert_eq!(
        result.err(),
        Some(Reason::Mismatch),
        "gain shift from post-roll must reject overlap speculation"
    );
}

#[test]
fn overlap_leaves_recorder_callback_and_stop_join_untouched() {
    for (name, source) in [
        ("recorder", include_str!("../../../audio/recorder.rs")),
        (
            "recorder_control",
            include_str!("../../../audio/recorder_control.rs"),
        ),
        (
            "recorder_metrics",
            include_str!("../../../audio/recorder_metrics.rs"),
        ),
        (
            "recorder_stream",
            include_str!("../../../audio/recorder_stream.rs"),
        ),
        (
            "recorder_writer",
            include_str!("../../../audio/recorder_writer.rs"),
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
    let audio = include_str!("../../../commands/audio_stop_exec/execution.rs");
    let start = audio.find("async fn stop_take_with_action(").unwrap();
    let stop = &audio[start..];
    let stop = &stop[..stop.find("\n}\n").unwrap()];
    let call = stop.find(".stop_recording_with_post_roll(").unwrap();
    let mark = stop.find("eager_final::release_mark(").unwrap();
    assert!(mark < call, "the release mark comes before the stop call");
    let returned = stop[call..].find("} // MutexGuard dropped here").unwrap() + call;
    for (at, _) in stop.match_indices("eager_final::") {
        assert!(
            at == mark || at > returned,
            "an overlap hook inside the stop"
        );
    }
    let guard = stop.find("DictationCompletionGuard::new(").unwrap();
    assert!(
        guard > returned,
        "the post-roll verdict hook runs after the stop returns"
    );
    let telemetry = include_str!("../../../commands/dictation_telemetry.rs");
    assert!(telemetry.contains("eager_final::post_roll("));
}

pub(super) fn percentile(sorted: &[u128], q: f64) -> u128 {
    sorted[((sorted.len() - 1) as f64 * q).round() as usize]
}

/// Release to text, paired on the same takes, arm order alternating. Both arms
/// see the post-roll as 250 ms of real time after the release, and both prepare
/// the full take as the stop does before the final.
#[test]
#[ignore = "Mac Metal timing: VOICETYPR_OVERLAP_MODEL and VOICETYPR_OVERLAP_TAKES, under the GPU lock"]
fn overlap_release_to_text_timing() {
    let model = metal_model();
    let rt = runtime();
    let list =
        std::fs::read_to_string(std::env::var_os("VOICETYPR_OVERLAP_TAKES").expect("a take list"))
            .unwrap();
    let rows: Vec<(String, PathBuf)> = list
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let mut parts = l.splitn(3, '\t');
            let _group = parts.next().unwrap();
            let lang = parts.next().unwrap().to_owned();
            (lang, PathBuf::from(parts.next().unwrap()))
        })
        .collect();
    let (from, to) = std::env::var("VOICETYPR_OVERLAP_RANGE")
        .ok()
        .and_then(|r| {
            let (a, b) = r.split_once(':')?;
            Some((a.parse().ok()?, b.parse().ok()?))
        })
        .unwrap_or((0, rows.len()));
    let post_roll = Duration::from_millis(POST_ROLL_MS as u64);
    let (mut overlap, mut stock, mut ratios) = (Vec::new(), Vec::new(), Vec::new());
    let mut past_expiry = Vec::new();
    let mut outcomes: std::collections::BTreeMap<String, usize> = Default::default();
    for (index, (lang, path)) in rows[from..to.min(rows.len())].iter().enumerate() {
        let lang = language(Some(lang.as_str()));
        let mut reader = open_take(path);
        let spec = reader.spec();
        let frames: Vec<i16> = reader.samples::<i16>().map(Result::unwrap).collect();
        let release = frames.len() - spec.sample_rate as usize * POST_ROLL_MS / 1000;
        let speculative = || {
            let _guard = lifecycle();
            let generation = begin_recording_generation();
            let mut take = worker(generation, Arc::downgrade(&model), CancellationToken::new());
            take.rate = spec.sample_rate;
            take.language = lang;
            let (mut sink, mut pending) = take.start().unwrap();
            for chunk in frames[..release].chunks(CHUNK_FRAMES) {
                sink.send_frame(chunk);
                keep_pace(&sink, &mut pending);
            }
            let _ = pending
                .stop
                .release
                .set(pending.stop.delivered.load(Ordering::Acquire));
            let released = Instant::now();
            std::thread::sleep(post_roll);
            sink.send_frame(&frames[release..]);
            sink.finalize(0);
            let (canon, _) = normalize_samples(take_pcm(path));
            let settling = Instant::now();
            let result = rt.block_on(settle(
                &mut pending,
                true,
                || None,
                checks(path.clone(), Some(false)),
                final_budget(path),
            ));
            let waited = settling.elapsed();
            let result = match result {
                Ok(_) => Ok(waited),
                Err(reason) => {
                    let _turn = final_turn(&|| false).unwrap();
                    model
                        .transcribe_canon(&canon, Some(lang), Some(""), || false)
                        .unwrap();
                    Err(reason)
                }
            };
            (released.elapsed(), result)
        };
        let non_speculative = || {
            let released = Instant::now();
            std::thread::sleep(post_roll);
            let pre = take_pcm(path);
            let (canon, _) = normalize_samples(pre);
            let _turn = final_turn(&|| false).unwrap();
            model
                .transcribe_canon(&canon, Some(lang), Some(""), || false)
                .unwrap();
            released.elapsed()
        };
        let ((a, result), b) = if index % 2 == 0 {
            let a = speculative();
            (a, non_speculative())
        } else {
            let b = non_speculative();
            (speculative(), b)
        };
        let outcome = match result {
            Ok(_) => "accepted".to_owned(),
            Err(reason) => format!("{reason:?}"),
        };
        *outcomes.entry(outcome).or_default() += 1;
        if let Ok(waited) = result {
            overlap.push(a.as_millis());
            stock.push(b.as_millis());
            ratios.push(b.as_secs_f64() / a.as_secs_f64());
            if waited > EAGER_WAIT {
                past_expiry.push((a.as_millis(), b.as_millis()));
            }
        }
    }
    past_expiry.sort_unstable();
    let mut past_stock: Vec<u128> = past_expiry.iter().map(|&(_, b)| b).collect();
    past_stock.sort_unstable();
    if !past_expiry.is_empty() {
        println!(
            "overlap_timing past_3s_expiry accepted={} overlap_p50_ms={} stock_p50_ms={}",
            past_expiry.len(),
            past_expiry[(past_expiry.len() - 1) / 2].0,
            percentile(&past_stock, 0.5)
        );
    }
    overlap.sort_unstable();
    stock.sort_unstable();
    ratios.sort_by(f64::total_cmp);
    println!("\noverlap_timing outcomes={outcomes:?}");
    if !overlap.is_empty() {
        println!(
            "overlap_timing accepted={} overlap_p50_ms={} overlap_p95_ms={} stock_p50_ms={} stock_p95_ms={} median_stock_over_overlap={:.2}",
            overlap.len(),
            percentile(&overlap, 0.5),
            percentile(&overlap, 0.95),
            percentile(&stock, 0.5),
            percentile(&stock, 0.95),
            ratios[ratios.len() / 2]
        );
    }
}
