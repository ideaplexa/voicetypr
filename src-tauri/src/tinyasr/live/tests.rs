use std::sync::atomic::AtomicUsize;
use std::time::{Duration, Instant};

use super::*;
use crate::transcription::request::CancellationToken;
use crate::transcription::stream::{Admit, StreamSessionGate};
use tinyasr::Word;

const HZ: u32 = 16_000;

fn word(text: &str) -> Word {
    Word {
        text: text.into(),
        start: 0.0,
        end: 0.0,
        join: false,
    }
}

fn words(text: &str) -> Vec<Word> {
    text.split_whitespace().map(word).collect()
}

fn partial(open: &str, tail: &str) -> Event {
    Event::Partial {
        open: words(open),
        tail: words(tail),
    }
}

type Push = Box<dyn FnMut(usize) -> Vec<Event> + Send>;

/// A session that answers by how much audio it has heard.
struct Scripted {
    /// Called with the samples heard so far, the lead silence not counted.
    push: Push,
    finish: Box<dyn Fn() -> Vec<Event> + Send>,
    /// From this many samples on, an `auto` take's language is clear.
    language_at: usize,
    open: Result<(), &'static str>,
    revoked: Arc<AtomicBool>,
    heard: Arc<AtomicUsize>,
    loudest: Arc<Mutex<f32>>,
    /// Sessions alive now: none may outlive its take.
    alive: Arc<AtomicUsize>,
}

/// Settles one sentence on the first audio, then `wait`s on each push.
fn settling(wait: Duration) -> Push {
    let mut settled = false;
    Box::new(move |heard| {
        std::thread::sleep(wait);
        if heard == 0 || std::mem::replace(&mut settled, true) {
            return Vec::new();
        }
        vec![Event::Commit(words("First."))]
    })
}

impl Default for Scripted {
    fn default() -> Self {
        Self {
            push: settling(Duration::ZERO),
            finish: Box::new(|| vec![Event::Commit(words("the whole take."))]),
            language_at: usize::MAX,
            open: Ok(()),
            revoked: Arc::default(),
            heard: Arc::default(),
            loudest: Arc::default(),
            alive: Arc::default(),
        }
    }
}

impl Decoder for Scripted {
    fn push(&mut self, audio: &[f32]) -> Vec<Event> {
        let heard = self.heard.fetch_add(audio.len(), Ordering::SeqCst) + audio.len();
        let peak = audio.iter().fold(0.0f32, |peak, x| peak.max(x.abs()));
        let mut loudest = self.loudest.lock().unwrap();
        *loudest = loudest.max(peak);
        drop(loudest);
        (self.push)(heard.saturating_sub(LEAD))
    }
    fn finish(&mut self) -> Vec<Event> {
        (self.finish)()
    }
    fn revoked(&self) -> bool {
        self.revoked.load(Ordering::SeqCst)
    }
    fn revocation(&self) -> Arc<AtomicBool> {
        self.revoked.clone()
    }
}

impl Recognizer for Scripted {
    fn language(&mut self, heard: &[f32], _last: bool) -> Result<Option<String>, &'static str> {
        Ok((heard.len() >= self.language_at).then(|| "bn".into()))
    }
    fn open(&mut self, _language: &str, stream: Stream<'_>) -> Result<(), &'static str> {
        self.open?;
        let alive = self.alive.clone();
        alive.fetch_add(1, Ordering::SeqCst);
        stream(self, vec!["Voicetypr".into()]);
        alive.fetch_sub(1, Ordering::SeqCst);
        Ok(())
    }
}

/// One take with its own handoff and the pill's own admission gate.
struct Take {
    finals: Finals,
    sink: LiveSink,
    shown: Arc<Mutex<Vec<TranscriptionStreamEvent>>>,
}

const TAKE: u64 = 7;

impl Take {
    fn start(requested: &str, recognizer: Scripted) -> Self {
        Self::start_at(HZ, requested, recognizer)
    }

    fn start_at(rate: u32, requested: &str, recognizer: Scripted) -> Self {
        let finals = Finals::default();
        let shown = Arc::new(Mutex::new(Vec::new()));
        let (gate, out) = (Mutex::new(StreamSessionGate::new(TAKE)), shown.clone());
        let emit = Arc::new(move |event: TranscriptionStreamEvent| {
            assert_eq!(gate.lock().unwrap().admit(&event), Admit::Accept);
            out.lock().unwrap().push(event);
        });
        let sink = open_with(
            &finals,
            TAKE,
            requested,
            recognizer,
            (rate, 1),
            emit,
            |_| false,
        )
        .unwrap();
        Self {
            finals,
            sink,
            shown,
        }
    }

    fn speak(&mut self, seconds: usize) {
        for _ in 0..seconds * 10 {
            self.sink.send_frame(&[1000; HZ as usize / 10]);
        }
    }

    /// Until the worker has taken everything said, as a real take lets it.
    fn caught_up(&self) {
        wait_until(|| self.sink.shared.queued.load(Ordering::SeqCst) == 0);
    }

    /// Key-up after the first sentence is final.
    fn stop(&mut self) {
        wait_until(|| self.sink.shared.settled.load(Ordering::SeqCst));
        assert!(self.sink.finalize(0).is_none(), "the tap waits for nothing");
    }

    async fn result(&self) -> Option<Final> {
        self.result_for("en", &CancellationToken::new()).await
    }

    async fn result_for(&self, requested: &str, cancel: &CancellationToken) -> Option<Final> {
        let phrases = |_: &str| vec!["Voicetypr".to_string()];
        self.finals.take(TAKE, requested, phrases, cancel).await
    }

    fn partials(&self) -> Vec<(String, String)> {
        let shown = self.shown.lock().unwrap();
        shown
            .iter()
            .filter_map(|event| match event {
                TranscriptionStreamEvent::Partial {
                    committed,
                    tentative,
                    ..
                } => Some((committed.clone(), tentative.clone())),
                _ => None,
            })
            .collect()
    }
}

fn wait_until(done: impl Fn() -> bool) {
    let began = Instant::now();
    while !done() {
        assert!(began.elapsed() < Duration::from_secs(5), "never happened");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[tokio::test]
async fn revised_words_stay_tentative_and_committed_text_only_grows() {
    let mut script = vec![
        vec![partial("i scream", "")],
        vec![partial("Ice cream", "is")],
        vec![Event::Commit(words("Ice cream.")), partial("", "is")],
        vec![partial("It is", "cold")],
        vec![Event::Commit(words("It is cold.")), partial("", "")],
    ]
    .into_iter();
    let mut take = Take::start(
        "en",
        Scripted {
            push: Box::new(move |heard| match heard {
                0 => Vec::new(),
                _ => script.next().unwrap_or_default(),
            }),
            finish: Box::new(|| {
                vec![
                    Event::Commit(words("Really.")),
                    Event::Replace(words("Ice cream is cold. Really.")),
                ]
            }),
            ..Default::default()
        },
    );
    take.speak(1);
    wait_until(|| take.partials().len() == 5);
    take.sink.finalize(0);

    let partials = take.partials();
    let expected = [
        ("", "i scream"),
        ("", "Ice cream is"),
        ("Ice cream.", " is"),
        ("Ice cream.", " It is cold"),
        ("Ice cream. It is cold.", ""),
    ];
    for (shown, (committed, tentative)) in partials.iter().zip(expected) {
        assert_eq!((shown.0.as_str(), shown.1.as_str()), (committed, tentative));
    }
    for pair in partials.windows(2) {
        assert!(StreamSessionGate::assert_committed_monotonic(
            &pair[0].0, &pair[1].0
        ));
    }
    // A rewrite of committed words reaches the final text, never the preview.
    let result = take.result().await.unwrap();
    assert_eq!(result.text, "Ice cream is cold. Really.");
    assert_eq!(result.language, "en");
    assert_eq!(take.partials().len(), 5);
}

#[tokio::test]
async fn the_final_has_heard_every_sample_once() {
    for (rate, sent) in [(HZ, 12_345_usize), (48_000, 100_001)] {
        let heard = Arc::new(AtomicUsize::new(0));
        let mut take = Take::start_at(
            rate,
            "en",
            Scripted {
                heard: heard.clone(),
                ..Default::default()
            },
        );
        for frame in vec![1000_i16; sent].chunks(479) {
            take.sink.send_frame(frame);
        }
        take.stop();
        assert!(take.result().await.is_some());
        let expected = (sent * RATE).div_ceil(rate as usize);
        assert_eq!(heard.load(Ordering::SeqCst), LEAD + expected, "{rate} Hz");
    }
}

#[tokio::test]
async fn a_quiet_speaker_is_levelled_and_near_silence_is_left_to_the_recording() {
    let loudest = Arc::new(Mutex::new(0.0f32));
    for (level, expected) in [(1000_i16, Some(0.8)), (20_000, Some(0.8)), (30, None)] {
        *loudest.lock().unwrap() = 0.0;
        let script = Scripted {
            loudest: loudest.clone(),
            ..Default::default()
        };
        let mut take = Take::start("en", script);
        take.sink.send_frame(&[level; HZ as usize]);
        take.stop();
        assert_eq!(take.result().await.is_some(), expected.is_some(), "{level}");
        if let Some(expected) = expected {
            let heard = *loudest.lock().unwrap();
            assert!((heard - expected).abs() < 0.01, "{level}: {heard}");
        }
    }
}

#[tokio::test]
async fn cancel_ends_the_session_mid_stream_and_nothing_follows_it() {
    let (heard, alive) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let mut count = 0;
    let mut take = Take::start(
        "en",
        Scripted {
            push: Box::new(move |_| {
                count += 1;
                std::thread::sleep(Duration::from_millis(5));
                vec![partial(&format!("word{count}"), "")]
            }),
            heard: heard.clone(),
            alive: alive.clone(),
            ..Default::default()
        },
    );
    take.speak(20);
    wait_until(|| take.partials().len() > 2);
    take.sink.cancel();
    let shown = take.shown.lock().unwrap().len();
    wait_until(|| alive.load(Ordering::SeqCst) == 0);
    assert!(heard.load(Ordering::SeqCst) < 10 * RATE, "queue abandoned");
    take.speak(1);
    take.sink.finalize(0);
    assert_eq!(take.result().await, None);
    let events = take.shown.lock().unwrap();
    assert_eq!(events.len(), shown);
    assert!(matches!(
        events.last(),
        Some(TranscriptionStreamEvent::Cancelled { .. })
    ));
}

#[tokio::test]
async fn any_gap_or_failure_leaves_the_take_to_the_recording() {
    // The recorder lost frames before the sink.
    let mut take = Take::start("en", Scripted::default());
    take.speak(1);
    wait_until(|| take.sink.shared.settled.load(Ordering::SeqCst));
    take.sink.finalize(1);
    assert_eq!(take.result().await, None, "dropped frames");

    // The recorder went away without an end.
    let mut take = Take::start("en", Scripted::default());
    take.speak(1);
    take.sink.end();
    assert_eq!(take.result().await, None, "no end");

    // The pack does not load.
    let failing = Scripted {
        open: Err("Cannot load TinyASR pack"),
        ..Default::default()
    };
    let mut take = Take::start("en", failing);
    take.speak(1);
    take.sink.finalize(0);
    assert_eq!(take.result().await, None, "no pack");

    // The pack is unloaded while speaking.
    let (revoked, alive) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicUsize::new(0)),
    );
    let script = Scripted {
        revoked: revoked.clone(),
        alive: alive.clone(),
        ..Default::default()
    };
    let mut take = Take::start("en", script);
    wait_until(|| alive.load(Ordering::SeqCst) == 1);
    revoked.store(true, Ordering::SeqCst);
    take.speak(1);
    wait_until(|| alive.load(Ordering::SeqCst) == 0);
    take.sink.finalize(0);
    assert_eq!(take.result().await, None, "unloaded pack");

    // The session panics.
    let mut settle = settling(Duration::ZERO);
    let panicking = Scripted {
        push: Box::new(move |heard| {
            assert!(heard < RATE, "scripted");
            settle(heard)
        }),
        ..Default::default()
    };
    let mut take = Take::start("en", panicking);
    take.speak(1);
    take.stop();
    assert_eq!(take.result().await, None, "panic");

    // An empty text is not proof of silence.
    let empty = Scripted {
        finish: Box::new(|| vec![Event::Replace(Vec::new())]),
        ..Default::default()
    };
    let mut take = Take::start("en", empty);
    take.speak(1);
    take.stop();
    assert_eq!(take.result().await, None, "empty");
}

/// The session would only decode the whole take once more.
#[tokio::test]
async fn a_take_without_a_settled_sentence_is_decoded_from_the_recording() {
    let alive = Arc::new(AtomicUsize::new(0));
    let script = Scripted {
        push: Box::new(|_| vec![partial("still", "open")]),
        alive: alive.clone(),
        ..Default::default()
    };
    let mut take = Take::start("en", script);
    take.speak(1);
    take.caught_up();
    take.sink.finalize(0);
    assert_eq!(take.result().await, None);
    wait_until(|| alive.load(Ordering::SeqCst) == 0);
}

#[tokio::test]
async fn a_session_too_slow_for_the_take_is_dropped_without_blocking_the_tap() {
    let alive = Arc::new(AtomicUsize::new(0));
    let slow = || Scripted {
        push: settling(Duration::from_millis(20)),
        alive: alive.clone(),
        ..Default::default()
    };
    // A full queue, and one merely too long at key-up.
    for seconds in [QUEUE / 10 * 2, MAX_BEHIND / 10 * 2] {
        let mut take = Take::start("en", slow());
        take.speak(1);
        wait_until(|| take.sink.shared.settled.load(Ordering::SeqCst));
        let began = Instant::now();
        take.speak(seconds);
        take.sink.finalize(0);
        assert!(began.elapsed() < Duration::from_secs(1));
        assert_eq!(take.result().await, None, "{seconds} s");
        wait_until(|| alive.load(Ordering::SeqCst) == 0);
    }
}

#[tokio::test]
async fn auto_replays_what_it_held_back_once_the_language_is_clear() {
    let heard = Arc::new(AtomicUsize::new(0));
    let mut take = Take::start(
        "auto",
        Scripted {
            language_at: 3 * RATE,
            heard: heard.clone(),
            ..Default::default()
        },
    );
    take.speak(2);
    take.caught_up();
    assert_eq!(heard.load(Ordering::SeqCst), 0, "no session yet");
    take.speak(2);
    take.stop();
    let result = take.result_for("auto", &CancellationToken::new()).await;
    assert_eq!(result.unwrap().language, "bn");
    assert_eq!(heard.load(Ordering::SeqCst), LEAD + 4 * RATE);
}

#[tokio::test]
async fn auto_without_a_clear_language_leaves_the_take_to_the_recording() {
    // Key-up before it settles, and a take that never does.
    for seconds in [2, AUTO_MAX / RATE + 1] {
        let heard = Arc::new(AtomicUsize::new(0));
        let script = Scripted {
            heard: heard.clone(),
            ..Default::default()
        };
        let mut take = Take::start("auto", script);
        take.speak(seconds);
        if seconds <= AUTO_MAX / RATE {
            take.caught_up();
        }
        take.sink.finalize(0);
        let result = take.result_for("auto", &CancellationToken::new()).await;
        assert_eq!(result, None, "{seconds} s");
        assert_eq!(heard.load(Ordering::SeqCst), 0, "no session");
        assert!(take.partials().is_empty());
    }
}

#[tokio::test]
async fn a_final_is_taken_once_and_only_for_the_same_request() {
    let finished = || {
        let mut take = Take::start("en", Scripted::default());
        take.speak(1);
        take.stop();
        take
    };
    let cancel = CancellationToken::new();

    let take = finished();
    assert!(take.result().await.is_some());
    assert_eq!(take.result().await, None, "already taken");

    let take = finished();
    assert_eq!(take.result_for("bn", &cancel).await, None, "language");

    let take = finished();
    let other = |_: &str| vec!["Another".to_string()];
    let result = take.finals.take(TAKE, "en", other, &cancel).await;
    assert_eq!(result, None, "dictionary");

    let take = finished();
    let phrases = |_: &str| vec!["Voicetypr".to_string()];
    let result = take.finals.take(TAKE + 1, "en", phrases, &cancel).await;
    assert_eq!(result, None, "another take");
    assert!(take.result().await.is_some(), "still its own take's");
}

#[tokio::test]
async fn cancelling_the_wait_stops_a_session_still_finishing() {
    let alive = Arc::new(AtomicUsize::new(0));
    let mut take = Take::start(
        "en",
        Scripted {
            push: settling(Duration::from_millis(30)),
            alive: alive.clone(),
            ..Default::default()
        },
    );
    take.speak(2);
    take.stop();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let began = Instant::now();
    assert_eq!(take.result_for("en", &cancel).await, None);
    wait_until(|| alive.load(Ordering::SeqCst) == 0);
    assert!(began.elapsed() < Duration::from_millis(400));
}

#[test]
fn a_new_take_forgets_only_abandoned_ones() {
    let finals = Finals::default();
    let stop = || Arc::new(AtomicBool::new(false));
    let (gone, queued) = (stop(), stop());
    let _one = finals.register(1, "en", gone.clone(), |_| false);
    let _two = finals.register(2, "en", queued.clone(), |_| false);
    let _three = finals.register(3, "en", stop(), |older| older == 1);
    assert!(!finals.contains(1) && finals.contains(2) && finals.contains(3));
    assert!(gone.load(Ordering::SeqCst), "its session ends");
    assert!(
        !queued.load(Ordering::SeqCst),
        "a queued take keeps its own"
    );
    finals.discard(2);
    assert!(!finals.contains(2));
    assert!(queued.load(Ordering::SeqCst), "discard ends its session");
}

#[tokio::test]
async fn unloading_during_or_after_finish_rejects_the_final() {
    // Revoked right inside finish() never publishes a final.
    let revoked_in_finish = Arc::new(AtomicBool::new(false));
    let trip = revoked_in_finish.clone();
    let mut take = Take::start(
        "en",
        Scripted {
            revoked: revoked_in_finish,
            finish: Box::new(move || {
                trip.store(true, Ordering::SeqCst);
                vec![Event::Commit(words("late text."))]
            }),
            ..Default::default()
        },
    );
    take.speak(1);
    take.stop();
    assert_eq!(take.result().await, None, "revoked during finish");

    // Revoked after finish() while waiting in FINALS is rejected on take().
    let revoked_after = Arc::new(AtomicBool::new(false));
    let mut take = Take::start(
        "en",
        Scripted {
            revoked: revoked_after.clone(),
            ..Default::default()
        },
    );
    take.speak(1);
    take.stop();
    revoked_after.store(true, Ordering::SeqCst);
    assert_eq!(take.result().await, None, "revoked after finish");
}

#[tokio::test]
async fn abandoning_an_active_preview_clears_frozen_words_once() {
    let revoked = Arc::new(AtomicBool::new(false));
    let mut take = Take::start(
        "en",
        Scripted {
            revoked: revoked.clone(),
            ..Default::default()
        },
    );
    take.speak(1);
    wait_until(|| !take.partials().is_empty());
    revoked.store(true, Ordering::SeqCst);
    take.speak(1);
    wait_until(|| {
        take.shown
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, TranscriptionStreamEvent::Cancelled { .. }))
    });
    // Subsequent cancel must not emit a duplicate terminal event (StreamSessionGate checks).
    take.sink.cancel();
    let cancels = take
        .shown
        .lock()
        .unwrap()
        .iter()
        .filter(|e| matches!(e, TranscriptionStreamEvent::Cancelled { .. }))
        .count();
    assert_eq!(cancels, 1);
    assert_eq!(take.result().await, None);
}
