use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tinyasr::{Event, Word};

use super::packs::{Decoder, LanguageId, Recognizer, Stream};
use super::*;
use crate::audio::stream_tap::StreamTapSink;
use crate::recognition::audio_routing::plan_for_take;
use crate::tinyasr::engine::LanguageLock;
use crate::tinyasr::splitter::Speech;
use crate::transcription::request::CancellationToken;
use crate::transcription::stream::{Admit, StreamSessionGate};

const HZ: u32 = 16_000;
const TAKE: u64 = 11;

fn word(text: &str) -> Word {
    Word {
        text: text.into(),
        start: 0.0,
        end: 0.0,
        join: false,
    }
}

fn scripted_language(heard: &[f32]) -> Option<String> {
    let loud: Vec<f32> = heard.iter().copied().filter(|x| x.abs() > 0.01).collect();
    if loud.len() < RATE {
        return None;
    }
    let flips = loud
        .windows(2)
        .filter(|pair| (pair[0] > 0.0) != (pair[1] > 0.0))
        .count();
    let ratio = flips as f32 / loud.len() as f32;
    if ratio > 0.9 {
        Some("en".into())
    } else if ratio < 0.1 {
        Some("bn".into())
    } else {
        None
    }
}

struct ScriptedLock;

impl LanguageLock for ScriptedLock {
    fn lock_spoken(&self, heard: &[f32]) -> Result<Option<String>, &'static str> {
        Ok(scripted_language(heard))
    }
}

struct AmplitudeSpeech;

impl Speech for AmplitudeSpeech {
    fn chunk(&mut self, samples: &[f32]) -> f32 {
        if samples.iter().any(|x| x.abs() > 0.01) {
            0.9
        } else {
            0.0
        }
    }
}

struct TinySession<'a> {
    language: &'a str,
    heard: usize,
    emitted: usize,
    revoked: Arc<AtomicBool>,
}

impl Decoder for TinySession<'_> {
    fn push(&mut self, audio: &[f32]) -> Vec<Event> {
        self.heard += audio.len();
        let want = self.heard.saturating_sub(LEAD) / (RATE / 2);
        if want > self.emitted {
            self.emitted = want;
            vec![Event::Commit(vec![word(&format!(
                "{}-{want}",
                self.language
            ))])]
        } else {
            Vec::new()
        }
    }
    fn finish(&mut self) -> Vec<Event> {
        vec![Event::Commit(vec![word(&format!("{}-end", self.language))])]
    }
    fn revoked(&self) -> bool {
        self.revoked.load(Ordering::SeqCst)
    }
    fn revocation(&self) -> Arc<AtomicBool> {
        self.revoked.clone()
    }
}

struct TinyLid;

impl LanguageId for TinyLid {
    fn lock_spoken(&self, heard: &[f32]) -> Result<Option<String>, &'static str> {
        Ok(scripted_language(heard))
    }
}

struct ScriptedTiny {
    opened: Arc<Mutex<Vec<String>>>,
    revoked: Arc<AtomicBool>,
    fail_open: Arc<AtomicBool>,
}

impl Recognizer for ScriptedTiny {
    fn language(&mut self, heard: &[f32], _last: bool) -> Result<Option<String>, &'static str> {
        Ok(scripted_language(heard))
    }

    fn open(&mut self, language: &str, stream: Stream<'_>) -> Result<(), &'static str> {
        if self.fail_open.load(Ordering::SeqCst) {
            return Err("Cannot load TinyASR pack");
        }
        self.opened.lock().unwrap().push(language.to_owned());
        let mut session = TinySession {
            language,
            heard: 0,
            emitted: 0,
            revoked: self.revoked.clone(),
        };
        let mut lid = TinyLid;
        stream(&mut session, &mut lid, vec!["Voicetypr".into()]);
        Ok(())
    }

    fn speech(&mut self) -> Option<Box<dyn Speech>> {
        Some(Box::new(AmplitudeSpeech))
    }

    fn language_lock(&mut self) -> Result<Option<Arc<dyn LanguageLock>>, &'static str> {
        Ok(Some(Arc::new(ScriptedLock)))
    }

    fn phrases(&mut self, _language: &str) -> Vec<String> {
        vec!["Voicetypr".into()]
    }

    fn revocation(&mut self) -> Arc<AtomicBool> {
        self.revoked.clone()
    }
}

struct ParakeetSession {
    language: String,
    heard: usize,
    emitted: usize,
    words: Vec<String>,
    partial: Option<mpsc::Sender<ParakeetChunk>>,
    cancelled: Arc<AtomicBool>,
    fail_push: Arc<AtomicBool>,
}

impl ParakeetStream for ParakeetSession {
    fn push(&mut self, samples: &[f32]) -> Result<(), &'static str> {
        if self.fail_push.load(Ordering::SeqCst) {
            return Err("Parakeet stream failed");
        }
        self.heard += samples.len();
        let want = self.heard / (RATE / 2);
        if want > self.emitted {
            self.emitted = want;
            self.words.push(format!("{}-{want}", self.language));
            let text = self.words.join(" ");
            if let Some(tx) = &self.partial {
                let _ = tx.send(ParakeetChunk::Committed(text));
            }
        }
        Ok(())
    }
    fn finish(&mut self) -> Result<String, &'static str> {
        if self.fail_push.load(Ordering::SeqCst) {
            return Err("Parakeet stream failed");
        }
        self.words.push(format!("{}-end", self.language));
        Ok(self.words.join(" "))
    }
    fn cancel(&mut self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }
}

struct ScriptedParakeet {
    opened: Arc<Mutex<Vec<String>>>,
    fail_open: Arc<AtomicBool>,
    fail_push: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
}

impl ParakeetStreams for ScriptedParakeet {
    fn open(
        &mut self,
        language: &str,
    ) -> Result<(Box<dyn ParakeetStream>, mpsc::Receiver<ParakeetChunk>), &'static str> {
        if self.fail_open.load(Ordering::SeqCst) {
            return Err("Cannot load Parakeet model");
        }
        self.opened.lock().unwrap().push(language.to_owned());
        let (tx, rx) = mpsc::channel();
        Ok((
            Box::new(ParakeetSession {
                language: language.to_owned(),
                heard: 0,
                emitted: 0,
                words: Vec::new(),
                partial: Some(tx),
                cancelled: self.cancelled.clone(),
                fail_push: self.fail_push.clone(),
            }),
            rx,
        ))
    }
}

struct Harness {
    finals: Finals,
    sink: LiveSink,
    shown: Arc<Mutex<Vec<TranscriptionStreamEvent>>>,
    parakeet_opened: Arc<Mutex<Vec<String>>>,
    tiny_opened: Arc<Mutex<Vec<String>>>,
    languages: Arc<Mutex<Vec<String>>>,
    parakeet_fail: Arc<AtomicBool>,
    parakeet_push_fail: Arc<AtomicBool>,
    tiny_fail: Arc<AtomicBool>,
}

impl Harness {
    fn start() -> Self {
        Self::start_with(Arc::new(AtomicBool::new(false)))
    }

    fn start_with(revoked: Arc<AtomicBool>) -> Self {
        let plan = plan_for_take(
            "parakeet",
            "parakeet-ultra",
            "auto",
            &["en".to_owned(), "bn".to_owned()],
            &[crate::tinyasr::catalog::pack("bn").unwrap()],
        );
        assert!(plan.live_cross_engine());
        let finals = Finals::default();
        let shown = Arc::new(Mutex::new(Vec::new()));
        let (gate, out) = (Mutex::new(StreamSessionGate::new(TAKE)), shown.clone());
        let emit = Arc::new(move |event: TranscriptionStreamEvent| {
            assert_eq!(gate.lock().unwrap().admit(&event), Admit::Accept);
            out.lock().unwrap().push(event);
        });
        let parakeet_opened = Arc::new(Mutex::new(Vec::new()));
        let tiny_opened = Arc::new(Mutex::new(Vec::new()));
        let languages = Arc::new(Mutex::new(Vec::new()));
        let languages_out = languages.clone();
        let language = Arc::new(move |code: &str| {
            languages_out.lock().unwrap().push(code.to_owned());
        });
        let parakeet_fail = Arc::new(AtomicBool::new(false));
        let parakeet_push_fail = Arc::new(AtomicBool::new(false));
        let tiny_fail = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::new(AtomicBool::new(false));
        let tiny = ScriptedTiny {
            opened: tiny_opened.clone(),
            revoked: revoked.clone(),
            fail_open: tiny_fail.clone(),
        };
        let parakeet = ScriptedParakeet {
            opened: parakeet_opened.clone(),
            fail_open: parakeet_fail.clone(),
            fail_push: parakeet_push_fail.clone(),
            cancelled: cancelled.clone(),
        };
        let sink = super::cross::open_cross(
            &finals,
            TAKE,
            "auto",
            plan,
            tiny,
            parakeet,
            (HZ, 1),
            emit,
            language,
            |_| false,
        )
        .unwrap();
        Self {
            finals,
            sink,
            shown,
            parakeet_opened,
            tiny_opened,
            languages,
            parakeet_fail,
            parakeet_push_fail,
            tiny_fail,
        }
    }

    fn speak_signed(&mut self, ms: usize, english: bool) {
        let samples: Vec<i16> = (0..ms * 16)
            .map(|i| if english && i % 2 == 1 { -1000 } else { 1000 })
            .collect();
        for frame in samples.chunks(HZ as usize / 10) {
            self.sink.send_frame(frame);
        }
    }

    fn silence(&mut self, ms: usize) {
        for _ in 0..ms / 100 {
            self.sink.send_frame(&[0; HZ as usize / 10]);
        }
    }

    fn caught_up(&self) {
        wait_until(|| self.sink.shared.queued.load(Ordering::SeqCst) == 0);
    }

    fn stop(&mut self) {
        wait_until(|| self.sink.shared.settled.load(Ordering::SeqCst));
        assert!(self.sink.finalize(0).is_none());
    }

    async fn result(&self) -> Option<Final> {
        let phrases = |_: &str| vec!["Voicetypr".to_string()];
        self.finals
            .take(TAKE, "auto", phrases, &CancellationToken::new())
            .await
    }

    fn closed(&self) -> bool {
        *self.sink.shared.closed.lock().unwrap()
    }

    fn partials(&self) -> Vec<(String, String)> {
        self.shown
            .lock()
            .unwrap()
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
async fn english_stretch_opens_parakeet_and_bangla_stretch_opens_tinyasr() {
    let mut take = Harness::start();
    take.speak_signed(1_200, true);
    take.caught_up();
    wait_until(|| take.parakeet_opened.lock().unwrap().as_slice() == ["en"]);
    take.silence(600);
    take.speak_signed(2_000, false);
    take.caught_up();
    wait_until(|| take.tiny_opened.lock().unwrap().as_slice() == ["bn"]);
    take.stop();
    let result = take.result().await.expect("cross live final");
    assert_eq!(take.parakeet_opened.lock().unwrap().as_slice(), ["en"]);
    assert_eq!(take.tiny_opened.lock().unwrap().as_slice(), ["bn"]);
    assert_eq!(take.languages.lock().unwrap().as_slice(), ["en", "bn"]);
    assert_eq!(result.language, "bn");
    assert!(result.text.starts_with("en-"), "{}", result.text);
    assert!(result.text.contains("en-end"), "{}", result.text);
    assert!(result.text.contains("bn-"), "{}", result.text);
    assert!(result.text.contains("bn-end"), "{}", result.text);
    let partials = take.partials();
    assert!(
        partials
            .iter()
            .any(|(committed, _)| committed.contains("en-end bn-")),
        "{partials:?}"
    );
    assert!(partials
        .iter()
        .all(|(committed, _)| !committed.contains("en-endbn")));
    for pair in partials.windows(2) {
        assert!(StreamSessionGate::assert_committed_monotonic(
            &pair[0].0, &pair[1].0
        ));
    }
}

#[tokio::test]
async fn a_second_engine_load_failure_leaves_the_take_to_the_full_primary_decode() {
    let mut take = Harness::start();
    take.tiny_fail.store(true, Ordering::SeqCst);
    take.speak_signed(1_200, true);
    take.caught_up();
    wait_until(|| take.parakeet_opened.lock().unwrap().as_slice() == ["en"]);
    take.silence(600);
    take.speak_signed(2_000, false);
    wait_until(|| take.closed());
    take.sink.finalize(0);
    assert_eq!(take.result().await, None, "batch decode owns the recording");
    assert_eq!(take.tiny_opened.lock().unwrap().len(), 0);
}

#[tokio::test]
async fn a_primary_load_failure_leaves_the_take_to_the_full_primary_decode() {
    let mut take = Harness::start();
    take.parakeet_fail.store(true, Ordering::SeqCst);
    take.speak_signed(1_200, true);
    wait_until(|| take.closed());
    take.sink.finalize(0);
    assert_eq!(take.result().await, None);
}

#[tokio::test]
async fn a_parakeet_push_failure_never_poisons_the_shared_tinyasr_unload_token() {
    let revoked = Arc::new(AtomicBool::new(false));
    let mut failed = Harness::start_with(revoked.clone());
    failed.parakeet_push_fail.store(true, Ordering::SeqCst);
    failed.speak_signed(1_200, true);
    wait_until(|| failed.closed());
    failed.sink.finalize(0);
    assert_eq!(failed.result().await, None);
    assert!(
        !revoked.load(Ordering::SeqCst),
        "a Parakeet failure must not poison the global TinyASR unload token"
    );

    let mut next = Harness::start_with(revoked.clone());
    next.speak_signed(1_200, true);
    next.caught_up();
    wait_until(|| next.parakeet_opened.lock().unwrap().as_slice() == ["en"]);
    next.stop();
    let result = next.result().await.expect("second take still succeeds");
    assert!(result.text.starts_with("en-"), "{}", result.text);
    assert!(!revoked.load(Ordering::SeqCst));
}

#[test]
fn macos_tail_only_partials_survive_confirmed_text_and_cumulative_partials_work() {
    let mut committed = String::new();
    let mut transcript = super::transcript::Transcript::default();

    let confirmed =
        super::cross::apply_chunk(&mut committed, ParakeetChunk::Committed("Hello".into()))
            .expect("confirmed text");
    transcript.apply(vec![confirmed]);
    assert_eq!(transcript.committed, "Hello");

    let tail = super::cross::apply_chunk(
        &mut committed,
        ParakeetChunk::TentativeTail(" world".into()),
    )
    .expect("tentative tail");
    transcript.apply(vec![tail]);
    assert_eq!(transcript.committed, "Hello");
    assert_eq!(transcript.tentative, " world");

    let cumulative = super::cross::apply_chunk(
        &mut committed,
        ParakeetChunk::TentativeCumulative("Hello there".into()),
    )
    .expect("cumulative tentative");
    transcript.apply(vec![cumulative]);
    assert_eq!(transcript.committed, "Hello");
    assert_eq!(transcript.tentative, " there");

    let clear =
        super::cross::apply_chunk(&mut committed, ParakeetChunk::TentativeTail(String::new()))
            .expect("empty tail");
    transcript.apply(vec![clear]);
    assert_eq!(transcript.tentative, "");
}

#[tokio::test]
async fn cancelling_after_a_cross_switch_keeps_committed_monotonic() {
    let mut take = Harness::start();
    take.speak_signed(1_200, true);
    take.caught_up();
    take.silence(600);
    take.speak_signed(1_200, false);
    wait_until(|| take.tiny_opened.lock().unwrap().as_slice() == ["bn"]);
    take.caught_up();
    take.sink.cancel();
    let shown = take.shown.lock().unwrap().len();
    take.speak_signed(400, false);
    take.sink.finalize(0);
    assert_eq!(take.result().await, None);
    let partials = take.partials();
    for pair in partials.windows(2) {
        assert!(StreamSessionGate::assert_committed_monotonic(
            &pair[0].0, &pair[1].0
        ));
    }
    let events = take.shown.lock().unwrap();
    assert_eq!(events.len(), shown);
    assert!(matches!(
        events.last(),
        Some(TranscriptionStreamEvent::Cancelled { .. })
    ));
}
