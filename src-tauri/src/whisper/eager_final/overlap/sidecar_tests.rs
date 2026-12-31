//! The overlap on Parakeet, against a sidecar build driven over its JSON-line
//! protocol, the way the manager drives it. The sidecar's stderr is discarded.
use super::tests::*;
use super::*;
use crate::commands::audio::begin_recording_generation;
use crate::parakeet::manager::ParakeetManager;
use crate::parakeet::messages::{ParakeetCommand, ParakeetVocabularyTerm};
use crate::parakeet::models::ParakeetModelDefinition;
use crate::transcription::engine_priority::ENGINE;
use crate::transcription::executor::effective_parakeet_audio_duration_ms;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Mutex;

struct Sidecar {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Sidecar {
    fn request(&mut self, command: &ParakeetCommand) -> ParakeetResponse {
        let mut line = serde_json::to_string(command).unwrap();
        line.push('\n');
        self.stdin.write_all(line.as_bytes()).unwrap();
        self.stdin.flush().unwrap();
        loop {
            let mut reply = String::new();
            let read = self.stdout.read_line(&mut reply).unwrap();
            assert_ne!(read, 0, "the sidecar exited");
            match serde_json::from_str::<ParakeetResponse>(reply.trim()) {
                Ok(ParakeetResponse::Progress { .. }) | Err(_) => continue,
                Ok(response) => return response,
            }
        }
    }
}

impl Drop for Sidecar {
    fn drop(&mut self) {
        let _ = self.stdin.write_all(b"{\"type\":\"shutdown\"}\n");
        let _ = self.stdin.flush();
        for _ in 0..100 {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// One sidecar child holding one model; requests are serial, like its slot.
struct Harness {
    sidecar: Mutex<Sidecar>,
    definition: &'static ParakeetModelDefinition,
}

impl Harness {
    fn start() -> Arc<Self> {
        quiet_native_logs();
        let model = std::env::var("VOICETYPR_PARAKEET_MODEL").expect("a Parakeet model id");
        let definition = ParakeetManager::new(PathBuf::new())
            .get_model_definition(&model)
            .expect("a Parakeet model of this Mac's catalog");
        let binary = std::env::var_os("VOICETYPR_PARAKEET_SIDECAR").expect("a sidecar build");
        let mut child = Command::new(binary)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let harness = Arc::new(Self {
            sidecar: Mutex::new(Sidecar {
                child,
                stdin,
                stdout,
            }),
            definition,
        });
        let dir = scratch();
        let warm = dir.path().join("warm.wav");
        write_wav(&warm, &take_of(5));
        assert!(matches!(
            harness.transcribe(&warm, Some("en")),
            ParakeetResponse::Transcription { .. }
        ));
        harness
    }

    /// The command the manager sends for a dictation of this language.
    fn transcribe(&self, path: &Path, language: Option<&str>) -> ParakeetResponse {
        self.send(&self.command(path, language, Vec::new()))
    }

    fn command(
        &self,
        path: &Path,
        language: Option<&str>,
        vocabulary: Vec<ParakeetVocabularyTerm>,
    ) -> ParakeetCommand {
        let language = language.map(str::to_owned);
        ParakeetManager::transcribe_command(self.definition, path, language, false, vocabulary)
    }

    fn send(&self, command: &ParakeetCommand) -> ParakeetResponse {
        self.sidecar.lock().unwrap().request(command)
    }

    fn decode(self: &Arc<Self>, language: &str) -> SidecarDecode {
        self.decode_with(language, Vec::new())
    }

    fn decode_with(
        self: &Arc<Self>,
        language: &str,
        vocabulary: Vec<ParakeetVocabularyTerm>,
    ) -> SidecarDecode {
        let harness = self.clone();
        let language = language.to_owned();
        Arc::new(move |path, _| {
            let cmd = harness.command(path, Some(&language), vocabulary.clone());
            Ok(harness.send(&cmd.without_blank_recovery()))
        })
    }
}

fn sidecar_worker(
    generation: u64,
    cancellation: CancellationToken,
    raw: &Path,
    decode: SidecarDecode,
) -> Worker {
    let mut take = worker(generation, Weak::new(), cancellation);
    take.raw = raw.to_owned();
    take.sidecar = Some(decode);
    take
}

fn cut_file(raw: &Path, generation: u64) -> PathBuf {
    raw.with_file_name(format!("recording_{generation}.wav"))
}

fn takes() -> Vec<(String, String, PathBuf)> {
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
    rows[from.min(rows.len())..to.min(rows.len())].to_vec()
}

fn frames_of(path: &Path) -> (Vec<i16>, hound::WavSpec) {
    let mut reader = open_take(path);
    let spec = reader.spec();
    assert_eq!(spec.channels, 1);
    let frames = reader.samples::<i16>().map(Result::unwrap).collect();
    (frames, spec)
}

/// The raw take cut to `frames`, normalised to a WAV file the way the stop
/// prepares a take, then decoded from that file.
fn plain(
    harness: &Harness,
    dir: &Path,
    spec: hound::WavSpec,
    frames: &[i16],
    lang: &str,
) -> (ParakeetResponse, Option<u64>) {
    let raw = dir.join("plain.wav");
    let mut writer = hound::WavWriter::create(&raw, spec).unwrap();
    for &s in frames {
        writer.write_sample(s).unwrap();
    }
    writer.finalize().unwrap();
    let normalized = crate::audio::normalizer::normalize_to_whisper_wav(&raw, dir).unwrap();
    let response = harness.transcribe(&normalized, Some(lang));
    let audio_ms = match &response {
        ParakeetResponse::Transcription { duration, .. } => {
            effective_parakeet_audio_duration_ms(*duration, &normalized)
        }
        _ => None,
    };
    let _ = std::fs::remove_file(&raw);
    let _ = std::fs::remove_file(&normalized);
    (response, audio_ms)
}

#[test]
#[ignore = "Mac sidecar: VOICETYPR_PARAKEET_SIDECAR, VOICETYPR_PARAKEET_MODEL and VOICETYPR_OVERLAP_TAKES, under the crew GPU lock"]
fn overlap_sidecar_delivers_bytes_equal_to_the_plain_decode() {
    let harness = Harness::start();
    let dir = scratch();
    let mut groups: std::collections::BTreeMap<String, [usize; 5]> = Default::default();
    let mut first_mismatch = None;
    let mut classes: std::collections::BTreeMap<&str, usize> = Default::default();
    for (group, lang, path) in takes() {
        let _guard = lifecycle();
        let counts = groups.entry(group.clone()).or_default();
        counts[0] += 1;
        let (frames, spec) = frames_of(&path);
        let release = frames.len() - spec.sample_rate as usize * POST_ROLL_MS / 1000;
        let generation = begin_recording_generation();
        let raw = dir.path().join("recording.wav");
        let mut take = sidecar_worker(
            generation,
            CancellationToken::new(),
            &raw,
            harness.decode(&lang),
        );
        take.rate = spec.sample_rate;
        let (mut sink, mut pending) = take.start().unwrap();
        feed(&mut sink, &frames, release, &mut pending);
        let speculative = pending.result.take().unwrap().blocking_recv().unwrap();
        if cut_file(&raw, generation).exists() {
            counts[3] += 1;
        }
        let cut = release * RATE / spec.sample_rate as usize;
        if cut > SIDECAR_MAX_SAMPLES {
            if matches!(speculative, Err(Reason::Long)) {
                counts[4] += 1;
            } else {
                *classes.entry("cap").or_default() += 1;
                first_mismatch.get_or_insert_with(|| row_id(&group, &path));
            }
            continue;
        }
        let (stock, stock_ms) = plain(&harness, dir.path(), spec, &frames[..release], &lang);
        let differs = match (&speculative, &stock) {
            (
                Ok(Output {
                    cut: output_cut,
                    sidecar: Some(t),
                    ..
                }),
                ParakeetResponse::Transcription {
                    text,
                    segments,
                    language,
                    ..
                },
            ) => [
                (*output_cut != Some(cut), "cut"),
                (t.text != *text, "text"),
                (
                    format!("{:?}", t.segments) != format!("{segments:?}"),
                    "segments",
                ),
                (t.language != *language, "language"),
                (t.audio_ms != stock_ms, "audio_ms"),
            ]
            .into_iter()
            .find_map(|(differs, field)| differs.then_some(field)),
            (Err(Reason::Native), ParakeetResponse::Transcription { text, .. })
                if text.trim().is_empty() =>
            {
                None
            }
            (Err(_), _) => Some("speculation_failed"),
            _ => Some("plain_failed"),
        };
        if let Some(field) = differs {
            *classes.entry(field).or_default() += 1;
        }
        if differs.is_none() {
            counts[1] += 1;
            if matches!(&stock, ParakeetResponse::Transcription { text, .. } if text.is_empty()) {
                counts[2] += 1;
            }
        } else if first_mismatch.is_none() {
            first_mismatch = Some(row_id(&group, &path));
        }
    }
    let mut all = true;
    for (group, [takes, equal, empty, left, capped]) in &groups {
        println!("\noverlap_sidecar_bytes group={group} equal={equal}/{} capped={capped} empty={empty} cut_files_left={left}", takes - capped);
        all &= equal + capped == *takes && *left == 0;
    }
    println!(
        "overlap_sidecar_bytes first_mismatch={} differing_fields={classes:?}",
        first_mismatch.as_deref().unwrap_or("none")
    );
    assert!(
        all,
        "speculative bytes differ from the plain sidecar decode"
    );
}

/// Waits until the speculation holds the engine for its decode; false when it
/// returned first. Its result stays where the consume finds it.
fn decoding(pending: &mut Pending) -> bool {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(10) {
        if ENGINE.dictation_pending() {
            return true;
        }
        if let Some(Ok(result)) = pending.result.as_mut().map(|r| r.try_recv()) {
            let (send, receive) = oneshot::channel();
            let _ = send.send(result);
            pending.result = Some(receive);
            return false;
        }
        std::thread::sleep(Duration::from_micros(200));
    }
    false
}

#[test]
fn overlap_sidecar_sends_nothing_once_stopped() {
    let _guard = lifecycle();
    let dir = scratch();
    let file = dir.path().join("recording_1.wav");
    let stop = Arc::new(AtomicBool::new(false));
    let sent = Arc::new(AtomicBool::new(false));
    let (stopping, sending) = (stop.clone(), sent.clone());
    let decode: SidecarDecode = Arc::new(move |_, proceed| {
        stopping.store(true, Ordering::Release);
        if !proceed() {
            return Err(Reason::Busy);
        }
        sending.store(true, Ordering::Release);
        Err(Reason::Native)
    });
    let result = speculate_sidecar(&decode, &[0; 1600], &file, 1600, move || {
        stop.load(Ordering::Acquire)
    });
    assert_eq!(result.err(), Some(Reason::Cancelled));
    assert!(
        !sent.load(Ordering::Acquire),
        "no transcribe after the stop"
    );
    assert!(!file.exists());
}

fn engine_starts(watching: Arc<AtomicBool>) -> std::thread::JoinHandle<usize> {
    std::thread::spawn(move || {
        let (mut starts, mut held) = (0, false);
        while watching.load(Ordering::Acquire) {
            let now = ENGINE.dictation_pending();
            if now && !held {
                starts += 1;
            }
            held = now;
            std::thread::sleep(Duration::from_micros(200));
        }
        starts
    })
}

#[test]
#[ignore = "Mac sidecar: VOICETYPR_PARAKEET_SIDECAR, VOICETYPR_PARAKEET_MODEL and VOICETYPR_TEST_SPEECH_WAV, under the crew GPU lock"]
fn overlap_sidecar_discards_without_aborting_and_never_outlives_the_real_final() {
    let harness = Harness::start();
    let rt = runtime();
    let dir = scratch();
    let mut frames = take_of(30);
    let release = pause_then_post_roll(&mut frames);
    let raw = dir.path().join("recording.wav");
    write_wav(&raw, &frames);

    // Discard: the recorder heard speech in the post-roll. The speculation runs
    // to its end and the full take is decoded after it.
    {
        let _guard = lifecycle();
        let generation = begin_recording_generation();
        let take = sidecar_worker(
            generation,
            CancellationToken::new(),
            &raw,
            harness.decode("en"),
        );
        let (mut sink, mut pending) = take.start().unwrap();
        feed(&mut sink, &frames, release, &mut pending);
        assert!(
            decoding(&mut pending),
            "the speculation reached the sidecar"
        );
        let started = Instant::now();
        let result = rt.block_on(settle(
            &mut pending,
            true,
            || None,
            checks(raw.clone(), Some(true)),
            final_budget(&raw),
        ));
        assert!(matches!(result, Err(Reason::TailSpeech)));
        assert!(pending.result.is_none(), "nothing left to deliver later");
        let turn = rt
            .block_on(ENGINE.acquire(EngineUse::Dictation, || false))
            .unwrap();
        let delay = started.elapsed();
        assert!(
            !cut_file(&raw, generation).exists(),
            "the cut's file is gone"
        );
        let full = harness.transcribe(&raw, Some("en"));
        drop(turn);
        println!(
            "\noverlap_sidecar_discard final_start_after_discard_ms={}",
            delay.as_millis()
        );
        assert!(matches!(full, ParakeetResponse::Transcription { text, .. } if !text.is_empty()));
    }

    // Cancel and escape: nothing is delivered and the engine is free again.
    for case in ["cancel", "escape"] {
        let _guard = lifecycle();
        let generation = begin_recording_generation();
        let token = CancellationToken::new();
        let take = sidecar_worker(generation, token.clone(), &raw, harness.decode("en"));
        let (mut sink, mut pending) = take.start().unwrap();
        feed(&mut sink, &frames, release, &mut pending);
        assert!(
            decoding(&mut pending),
            "{case}: the speculation reached the sidecar"
        );
        if case == "escape" {
            token.cancel();
        }
        let result = rt.block_on(settle(
            &mut pending,
            true,
            || Some(Reason::Cancelled),
            checks(raw.clone(), Some(false)),
            final_budget(&raw),
        ));
        assert!(matches!(result, Err(Reason::Cancelled)), "{case}");
        assert!(pending.result.is_none(), "{case}");
        let started = Instant::now();
        while ENGINE.dictation_pending() {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "{case}: never let go"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(!cut_file(&raw, generation).exists(), "{case}");
    }

    // Errors: a busy sidecar and an error reply deliver nothing and leave no file.
    let busy: SidecarDecode = Arc::new(|_, _| Err(Reason::Busy));
    let failing: SidecarDecode = Arc::new(|_, _| {
        Ok(serde_json::from_value(serde_json::json!({
            "type": "error",
            "code": "transcription_failed",
            "message": "fixture"
        }))
        .unwrap())
    });
    let file = dir.path().join("recording_0.wav");
    for (decode, reason) in [(busy, Reason::Busy), (failing, Reason::Native)] {
        let result = speculate_sidecar(&decode, &[0; 1600], &file, 1600, || false);
        assert_eq!(result.err(), Some(reason));
        assert!(!file.exists());
    }

    // Accepted: one engine run for the take, and it is the speculation.
    let _guard = lifecycle();
    let generation = begin_recording_generation();
    let take = sidecar_worker(
        generation,
        CancellationToken::new(),
        &raw,
        harness.decode("en"),
    );
    let watching = Arc::new(AtomicBool::new(true));
    let counter = engine_starts(watching.clone());
    let (mut sink, mut pending) = take.start().unwrap();
    feed(&mut sink, &frames, release, &mut pending);
    let accepted = rt.block_on(settle(
        &mut pending,
        true,
        || None,
        checks(raw.clone(), Some(false)),
        final_budget(&raw),
    ));
    watching.store(false, Ordering::Release);
    assert_eq!(
        counter.join().unwrap(),
        1,
        "engine starts for an accepted take"
    );
    assert!(accepted.is_ok_and(|o| o.cut == Some(release) && o.sidecar.is_some()));
    assert!(!cut_file(&raw, generation).exists());
}

#[test]
fn overlap_sidecar_does_not_speculate_past_its_cap() {
    let _guard = lifecycle();
    let called = Arc::new(AtomicBool::new(false));
    let seen = called.clone();
    let decode: SidecarDecode = Arc::new(move |_, _| {
        seen.store(true, Ordering::Release);
        Err(Reason::Busy)
    });
    let dir = scratch();
    let generation = begin_recording_generation();
    let raw = dir.path().join("recording.wav");
    let take = sidecar_worker(generation, CancellationToken::new(), &raw, decode);
    let (mut sink, mut pending) = take.start().unwrap();
    let frames = vec![0_i16; SIDECAR_MAX_SAMPLES + RATE];
    for chunk in frames.chunks(CHUNK_FRAMES) {
        sink.send_frame(chunk);
        keep_pace(&sink, &mut pending);
    }
    let result = pending.result.take().unwrap().blocking_recv().unwrap();
    assert_eq!(result.err(), Some(Reason::Long));
    assert!(!called.load(Ordering::Acquire), "no decode past the cap");
    assert!(!cut_file(&raw, generation).exists());
}

const BUCKETS: [(u64, &str); 5] = [
    (10, "<10s"),
    (20, "10-20s"),
    (30, "20-30s"),
    (60, "30-60s"),
    (u64::MAX, ">=60s"),
];

#[derive(Default)]
struct Bucket {
    takes: usize,
    accepted: usize,
    delays: Vec<u128>,
    gains: Vec<i128>,
    reasons: std::collections::BTreeMap<String, usize>,
}

/// Release to text on the same takes in rotating arm order: the overlap with the
/// recorder's real verdict, the overlap forced to discard, and the plain final.
/// Every arm sees 250 ms of post-roll in real time and prepares the full take
/// to its engine WAV as the stop does.
#[test]
#[ignore = "Mac sidecar timing: VOICETYPR_PARAKEET_SIDECAR, VOICETYPR_PARAKEET_MODEL and VOICETYPR_OVERLAP_TAKES, under the GPU lock"]
fn overlap_sidecar_release_to_text_timing() {
    let harness = Harness::start();
    let rt = runtime();
    let dir = scratch();
    let post_roll = Duration::from_millis(POST_ROLL_MS as u64);
    let mut buckets: Vec<Bucket> = BUCKETS.iter().map(|_| Bucket::default()).collect();
    for (index, (_group, lang, path)) in takes().into_iter().enumerate() {
        let (frames, spec) = frames_of(&path);
        let release = frames.len() - spec.sample_rate as usize * POST_ROLL_MS / 1000;
        let prepare =
            || crate::audio::normalizer::normalize_to_whisper_wav(&path, dir.path()).unwrap();
        let overlap = |heard: bool| {
            let _guard = lifecycle();
            let generation = begin_recording_generation();
            let raw = dir.path().join("recording.wav");
            let mut take = sidecar_worker(
                generation,
                CancellationToken::new(),
                &raw,
                harness.decode(&lang),
            );
            take.rate = spec.sample_rate;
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
            let normalized = prepare();
            let settling = Instant::now();
            let result = rt.block_on(settle(
                &mut pending,
                true,
                || None,
                checks(path.clone(), Some(heard)),
                final_budget(&path),
            ));
            let (result, delay) = match result {
                Ok(_) => (Ok(()), None),
                Err(reason) => {
                    let _turn = final_turn(&|| false).unwrap();
                    let delay = settling.elapsed();
                    harness.transcribe(&normalized, Some(&lang));
                    (Err(reason), Some(delay))
                }
            };
            let _ = std::fs::remove_file(&normalized);
            (released.elapsed(), result, delay)
        };
        let stock = || {
            let released = Instant::now();
            std::thread::sleep(post_roll);
            let normalized = prepare();
            let turn = final_turn(&|| false).unwrap();
            harness.transcribe(&normalized, Some(&lang));
            drop(turn);
            let _ = std::fs::remove_file(&normalized);
            released.elapsed()
        };
        let (natural, forced, plain) = match index % 3 {
            0 => {
                let a = overlap(false);
                let b = overlap(true);
                (a, b, stock())
            }
            1 => {
                let c = stock();
                let a = overlap(false);
                (a, overlap(true), c)
            }
            _ => {
                let b = overlap(true);
                let c = stock();
                (overlap(false), b, c)
            }
        };
        let seconds = frames.len() as u64 / u64::from(spec.sample_rate);
        if seconds >= 30 {
            println!(
                "overlap_sidecar_take seconds={seconds} forced_delay_ms={} natural={} gain_ms={}",
                forced.2.map_or(-1, |d| d.as_millis() as i128),
                natural
                    .1
                    .map_or_else(|r| format!("{r:?}"), |()| "accepted".into()),
                plain.as_millis() as i128 - natural.0.as_millis() as i128
            );
        }
        let bucket = &mut buckets[BUCKETS.iter().position(|&(top, _)| seconds < top).unwrap()];
        bucket.takes += 1;
        if let Some(delay) = forced.2 {
            bucket.delays.push(delay.as_millis());
        }
        match natural.1 {
            Ok(()) => {
                bucket.accepted += 1;
                bucket
                    .gains
                    .push(plain.as_millis() as i128 - natural.0.as_millis() as i128);
            }
            Err(reason) => *bucket.reasons.entry(format!("{reason:?}")).or_default() += 1,
        }
    }
    println!();
    for ((_, name), bucket) in BUCKETS.iter().zip(&mut buckets) {
        if bucket.takes == 0 {
            continue;
        }
        bucket.delays.sort_unstable();
        bucket.gains.sort_unstable();
        let delay = |q| {
            if bucket.delays.is_empty() {
                "-".to_owned()
            } else {
                percentile(&bucket.delays, q).to_string()
            }
        };
        let gain = bucket
            .gains
            .get(bucket.gains.len().saturating_sub(1) / 2)
            .map_or("-".into(), i128::to_string);
        println!(
            "overlap_sidecar_timing bucket={name} takes={} discard_delay_p50_ms={} discard_delay_p95_ms={} accepted={} accepted_gain_p50_ms={gain} discards={:?}",
            bucket.takes,
            delay(0.5),
            delay(0.95),
            bucket.accepted,
            bucket.reasons
        );
    }
}

#[test]
#[ignore = "Mac sidecar: VOICETYPR_PARAKEET_SIDECAR, VOICETYPR_PARAKEET_MODEL (a TDT model) and VOICETYPR_TEST_SPEECH_WAV, under the crew GPU lock"]
fn dictionary_edit_mid_take_discards_the_speculation() {
    use crate::provider_capabilities::ProviderEngine;
    use crate::transcription::request::EngineSelection;
    use crate::whisper::eager_final::tests::{dictation_take, dictionary, mock_app, take_request};
    let harness = Harness::start();
    let model = harness.definition.id;
    let _guard = lifecycle();
    let (app, _root) = mock_app();
    let app = app.handle();
    app.store("settings").unwrap().set(OVERLAP_FLAG, true);
    let a = dictionary(&[
        ("Voicetypr", Some("voice typer"), "en"),
        ("Moinul", None, "en"),
        ("Grüße", None, "de"),
    ]);
    let b = dictionary(&[
        ("Kubernetes", Some("cube nettys"), "en"),
        ("Tauri", None, "en"),
        ("Straße", None, "de"),
    ]);
    crate::writing::save_writing_settings(app, &a).unwrap();
    let dir = scratch();
    let raw = dir.path().join("recording.wav");
    let frames = take_of(20);
    let release = frames.len() - RATE * POST_ROLL_MS / 1000;
    write_wav(&raw, &frames);

    let generation = dictation_take();
    assert!(sink_factory(
        app,
        (false, true),
        (PARAKEET, model),
        ("en", "en"),
        generation,
        &raw,
        |_| None,
    )
    .is_some());
    let key = SidecarKey::new(app, model, Some("en".into()), Some(generation));
    let with_a = key.vocabulary.clone();
    assert!(!with_a.is_empty(), "dictionary A reaches the speculation");
    let take = sidecar_worker(
        generation,
        CancellationToken::new(),
        &raw,
        harness.decode_with("en", with_a),
    );
    let speculation = Key {
        mode: Mode::Overlap,
        model: PathBuf::new(),
        speed: false,
        language: "en",
        prompt: String::new(),
        sidecar: Some(key),
    };
    let mut sink = start(generation, take, speculation).unwrap();
    let mut pending = with_record(generation, |r| r.eager_final.as_mut()?.pending.take())
        .flatten()
        .unwrap();

    crate::writing::save_writing_settings(app, &b).unwrap();
    feed(&mut sink, &frames, release, &mut pending);
    let started = Instant::now();
    let speculative = loop {
        match pending.result.as_mut().unwrap().try_recv() {
            Ok(result) => break result,
            Err(oneshot::error::TryRecvError::Empty)
                if started.elapsed() < Duration::from_secs(30) =>
            {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => panic!("the speculation ended without a result"),
        }
    };
    assert!(
        matches!(
            &speculative,
            Ok(Output {
                sidecar: Some(_),
                ..
            })
        ),
        "the speculation decoded with dictionary A"
    );
    let (send, receive) = oneshot::channel();
    let _ = send.send(speculative);
    pending.result = Some(receive);
    with_record(generation, |r| {
        r.eager_final.as_mut().unwrap().pending = Some(pending);
    });

    let mut request = take_request(generation);
    request.engine = EngineSelection::Explicit {
        engine: ProviderEngine::Parakeet,
        model: model.into(),
    };
    let job = TranscriptionJob {
        source: TranscriptionSource::DesktopRecording,
        engine: PARAKEET.into(),
        model: model.into(),
        spoken_language: Some("en".into()),
        task: TranscriptionTask::Transcribe,
    };
    let active = ActiveEngineSelection::Parakeet {
        model_name: model.into(),
    };
    let delivered = tauri::async_runtime::block_on(finish(app, &request, &active, &job));
    assert!(delivered.is_none(), "the stock route runs");
    let reason = with_record(generation, |r| r.eager_final.as_ref().map(|t| t.reason)).flatten();
    assert_eq!(reason, Some(Reason::Mismatch));
    assert_eq!(
        Reason::Mismatch as u8,
        8,
        "the counter line's fallback_reason"
    );

    let normalized = crate::audio::normalizer::normalize_to_whisper_wav(&raw, dir.path()).unwrap();
    let options =
        crate::transcription::executor::parakeet_options(app, model, &request, false, None);
    let stock = harness.send(&ParakeetManager::transcribe_command(
        harness.definition,
        &normalized,
        options.language,
        options.translate,
        options.custom_vocabulary,
    ));
    let with_b = crate::writing::parakeet_vocabulary_for_model(&b, model, Some("en"));
    assert!(!with_b.is_empty());
    let plain = harness.send(&harness.command(&normalized, Some("en"), with_b));
    match (stock, plain) {
        (
            ParakeetResponse::Transcription { text, segments, .. },
            ParakeetResponse::Transcription {
                text: plain_text,
                segments: plain_segments,
                ..
            },
        ) => {
            assert!(!text.is_empty());
            assert!(
                text == plain_text && format!("{segments:?}") == format!("{plain_segments:?}"),
                "the stock final differs from the plain decode with dictionary B"
            );
        }
        _ => panic!("a decode failed"),
    }
}

#[test]
fn overlap_finish_consumes_the_sidecar_result_only_once() {
    use crate::whisper::eager_final::tests::{dictation_take, mock_app, take_request};
    let _guard = lifecycle();
    let (app, dir) = mock_app();
    let app = app.handle();
    app.store("settings").unwrap().set(OVERLAP_FLAG, true);
    let model = "parakeet-ultra";
    let generation = dictation_take();
    let raw = dir.path().join("recording.wav");
    let frames = vec![0; RATE + RATE / 4];
    write_wav(&raw, &frames);
    assert!(sink_factory(
        app,
        (false, true),
        (PARAKEET, model),
        ("en", "en"),
        generation,
        &raw,
        |_| None
    )
    .is_some());
    let decode: SidecarDecode = Arc::new(|path, proceed| {
        assert!(proceed() && path.exists());
        Ok(ParakeetResponse::Transcription {
            text: "fixture".into(),
            segments: Vec::new(),
            language: Some("en".into()),
            duration: Some(1.0),
        })
    });
    let worker = sidecar_worker(generation, CancellationToken::new(), &raw, decode);
    let key = Key {
        mode: Mode::Overlap,
        model: PathBuf::new(),
        speed: false,
        language: "en",
        prompt: String::new(),
        sidecar: Some(SidecarKey::new(
            app,
            model,
            Some("en".into()),
            Some(generation),
        )),
    };
    let mut sink = start(generation, worker, key).unwrap();
    sink.send_frame(&frames[..RATE]);
    release_mark(generation);
    sink.send_frame(&frames[RATE..]);
    assert!(sink.finalize(0).is_none());
    post_roll(generation, Some(false));
    let request = take_request(generation);
    let active = ActiveEngineSelection::Parakeet {
        model_name: model.into(),
    };
    let job = TranscriptionJob {
        source: TranscriptionSource::DesktopRecording,
        engine: PARAKEET.into(),
        model: model.into(),
        spoken_language: Some("en".into()),
        task: TranscriptionTask::Transcribe,
    };
    let finish_once = || tauri::async_runtime::block_on(finish(app, &request, &active, &job));
    assert!(finish_once().is_some());
    assert!(finish_once().is_none());
    assert!(!retains_capture(generation));
    assert!(!cut_file(&raw, generation).exists());
}
