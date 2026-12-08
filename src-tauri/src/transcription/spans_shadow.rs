//! Whisper "spans" in shadow mode (VOIC-31, MOI-1285). While the user speaks, the
//! accurate engine decodes each span that ends at a pause, and a span is committed
//! once the engine ends a sentence there (or the span reaches its maximum length):
//! the strategy `stop-bench --strategy spans` measures. After the take's batch pass
//! has delivered, the open tail is decoded and one log line compares the two, in
//! numbers only. Nothing here reaches the paste, the pill or history.
//!
//! The final pass goes first: a span decode never starts while a dictation holds
//! or waits for the engine, and one in flight is cancelled when that happens or
//! when the recording stops. Off unless the hidden `spans_shadow_enabled` store
//! flag is set.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, Weak};
use std::thread;
use std::time::{Duration, Instant};

use tauri::async_runtime::{Mutex as AsyncMutex, RwLock as AsyncRwLock};
use tauri::{AppHandle, Manager};

use crate::audio::resampler::StreamingResampler;
use crate::audio::stream_tap::{StreamTapSink, StreamTapSinkFactory};
use crate::transcription::engine_priority::ENGINE;
use crate::transcription::pause_spans::{PauseSpanConfig, PauseSpans, SpanEvent, SAMPLE_RATE};
use crate::whisper::cache::TranscriberCache;
use crate::whisper::manager::WhisperManager;
use crate::whisper::transcriber::Transcriber;

/// Hidden settings-store flag that turns the shadow on.
pub(crate) const STORE_FLAG: &str = "spans_shadow_enabled";
/// Shortest span committed when the engine ends a sentence at its end.
const MIN_COMMIT_MS: usize = 5_000;
/// Committed text handed to the next span as its prompt.
const PROMPT_CHARS: usize = 600;
/// How long a stopped take waits for its batch result.
const FINAL_WAIT: Duration = Duration::from_secs(120);
/// How long the tail waits for the engine to be free after the batch result.
const ENGINE_WAIT: Duration = Duration::from_secs(30);
const ENGINE_POLL: Duration = Duration::from_millis(50);

/// The newest take that started a shadow; older sessions stop decoding.
static LATEST: AtomicU64 = AtomicU64::new(0);
/// Takes waiting for their batch result.
static FINALS: Mutex<Vec<(u64, mpsc::Sender<Final>)>> = Mutex::new(Vec::new());

struct Final {
    raw_text: String,
    batch_ms: u64,
}

/// Hands the batch pass's engine text and duration to the take's shadow, if it has one.
pub(crate) fn observe_final(generation: u64, raw_text: &str, batch: Duration) {
    let sender = FINALS.lock().ok().and_then(|mut finals| {
        let index = finals.iter().position(|(take, _)| *take == generation)?;
        Some(finals.swap_remove(index).1)
    });
    if let Some(sender) = sender {
        let _ = sender.send(Final {
            raw_text: raw_text.to_string(),
            batch_ms: batch.as_millis() as u64,
        });
    }
}

/// Committed spans of one take, in order.
#[derive(Default)]
pub(crate) struct SpanBook {
    committed: Vec<String>,
    committed_start: usize,
}

impl SpanBook {
    /// First sample not covered by a committed span.
    pub(crate) fn committed_start(&self) -> usize {
        self.committed_start
    }

    /// The end of the committed text, for the next span's prompt.
    pub(crate) fn prompt(&self) -> String {
        let text = self.text_with("");
        let skip = text.chars().count().saturating_sub(PROMPT_CHARS);
        text.chars().skip(skip).collect()
    }

    /// Takes the decode of `[committed_start, end)`. It is committed when the span was
    /// forced, or when it is long enough and the engine ended a sentence there.
    pub(crate) fn offer(&mut self, end: usize, forced: bool, text: &str) -> bool {
        if end <= self.committed_start {
            return false;
        }
        let long_enough = end - self.committed_start >= MIN_COMMIT_MS * SAMPLE_RATE / 1000;
        let commit = forced || (long_enough && ends_sentence(text));
        if !commit {
            return false;
        }
        self.committed.push(text.trim().to_string());
        self.committed_start = end;
        true
    }

    /// The committed text followed by `tail`.
    pub(crate) fn text_with(&self, tail: &str) -> String {
        self.committed
            .iter()
            .map(String::as_str)
            .chain(std::iter::once(tail.trim()))
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// Whether the engine ended a sentence at the end of `text`.
pub(crate) fn ends_sentence(text: &str) -> bool {
    text.trim_end()
        .trim_end_matches(['"', '\'', ')', ']', '\u{201d}', '\u{2019}'])
        .ends_with([
            '.', '?', '!', '\u{2026}', '\u{3002}', '\u{ff1f}', '\u{ff01}',
        ])
}

fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

/// Word edits that turn `reference` into `hypothesis`, ignoring case and
/// punctuation, and the number of words in `reference`.
pub(crate) fn word_edits(reference: &str, hypothesis: &str) -> (usize, usize) {
    let (a, b) = (words(reference), words(hypothesis));
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for (i, word) in a.iter().enumerate() {
        let mut current = Vec::with_capacity(b.len() + 1);
        current.push(i + 1);
        for (j, other) in b.iter().enumerate() {
            let substitute = previous[j] + usize::from(word != other);
            current.push(substitute.min(previous[j + 1] + 1).min(current[j] + 1));
        }
        previous = current;
    }
    (previous[b.len()], a.len())
}

/// Factory for the take's shadow sink, or `None` when the shadow is off, the engine
/// is not Whisper, or the model is not already loaded (it is never loaded here).
pub(crate) fn sink_factory(
    app: &AppHandle,
    enabled: bool,
    engine: &str,
    model: &str,
    language: &str,
    generation: u64,
) -> Option<StreamTapSinkFactory> {
    if !enabled || engine != "whisper" || model.is_empty() {
        return None;
    }
    let app = app.clone();
    let model = model.to_string();
    let language = Some(language.trim())
        .filter(|language| !language.is_empty())
        .map(str::to_string);
    Some(Arc::new(move |sample_rate, channels| {
        let transcriber = loaded_transcriber(&app, &model)?;
        start(Session {
            generation,
            transcriber: Arc::downgrade(&transcriber),
            language: language.clone(),
            input_rate: sample_rate,
            channels,
            stopped: Arc::new(AtomicBool::new(false)),
        })
        .map(|sink| Box::new(sink) as Box<dyn StreamTapSink>)
    }))
}

fn loaded_transcriber(app: &AppHandle, model: &str) -> Option<Arc<Transcriber>> {
    tauri::async_runtime::block_on(async {
        let model_path = app
            .state::<AsyncRwLock<WhisperManager>>()
            .read()
            .await
            .get_model_path(model)?;
        let speed_mode = crate::commands::settings::read_whisper_speed_mode(app);
        let cache = app.state::<AsyncMutex<TranscriberCache>>();
        let mut cache = cache.lock().await;
        cache.get_loaded(&model_path, speed_mode)
    })
}

/// Both sinks get every frame; the first one's final text is the tap's result.
pub(crate) fn tee(
    first: Option<StreamTapSinkFactory>,
    second: Option<StreamTapSinkFactory>,
) -> Option<StreamTapSinkFactory> {
    match (first, second) {
        (Some(first), Some(second)) => Some(Arc::new(move |sample_rate, channels| {
            match (first(sample_rate, channels), second(sample_rate, channels)) {
                (Some(a), Some(b)) => Some(Box::new(TeeSink(a, b)) as Box<dyn StreamTapSink>),
                (a, b) => a.or(b),
            }
        })),
        (first, second) => first.or(second),
    }
}

struct TeeSink(Box<dyn StreamTapSink>, Box<dyn StreamTapSink>);

impl StreamTapSink for TeeSink {
    fn send_frame(&mut self, samples: &[i16]) {
        self.0.send_frame(samples);
        self.1.send_frame(samples);
    }

    fn finalize(&mut self, dropped_frames: u64) -> Option<String> {
        let _ = self.1.finalize(dropped_frames);
        self.0.finalize(dropped_frames)
    }

    fn cancel(&mut self) {
        self.0.cancel();
        self.1.cancel();
    }
}

enum Control {
    Chunk(Vec<i16>),
    Stop { dropped_frames: u64 },
    Cancel,
}

struct Session {
    generation: u64,
    /// Weak between decodes, so the shadow never keeps a model the cache let go.
    transcriber: Weak<Transcriber>,
    language: Option<String>,
    input_rate: u32,
    channels: u16,
    stopped: Arc<AtomicBool>,
}

impl Session {
    fn superseded(&self) -> bool {
        LATEST.load(Ordering::SeqCst) != self.generation
    }
}

struct ShadowSink {
    tx: mpsc::Sender<Control>,
    stopped: Arc<AtomicBool>,
}

impl StreamTapSink for ShadowSink {
    fn send_frame(&mut self, samples: &[i16]) {
        let _ = self.tx.send(Control::Chunk(samples.to_vec()));
    }

    fn finalize(&mut self, dropped_frames: u64) -> Option<String> {
        self.stopped.store(true, Ordering::SeqCst);
        let _ = self.tx.send(Control::Stop { dropped_frames });
        None
    }

    fn cancel(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
        let _ = self.tx.send(Control::Cancel);
    }
}

/// Drops the take's place in [`FINALS`] however its thread ends.
struct Registration(u64);

impl Drop for Registration {
    fn drop(&mut self) {
        if let Ok(mut finals) = FINALS.lock() {
            finals.retain(|(take, _)| *take != self.0);
        }
    }
}

fn start(session: Session) -> Option<ShadowSink> {
    let (tx, rx) = mpsc::channel();
    let (final_tx, final_rx) = mpsc::channel();
    let stopped = session.stopped.clone();
    LATEST.store(session.generation, Ordering::SeqCst);
    FINALS.lock().ok()?.push((session.generation, final_tx));
    let registration = Registration(session.generation);
    thread::Builder::new()
        .name("spans-shadow".into())
        .spawn(move || {
            let _registration = registration;
            run(session, rx, final_rx);
        })
        .ok()?;
    Some(ShadowSink { tx, stopped })
}

#[derive(Default)]
struct Stats {
    decodes: usize,
    skipped: usize,
    decode_ms: u64,
}

fn run(session: Session, rx: mpsc::Receiver<Control>, finals: mpsc::Receiver<Final>) {
    let mut resampler = (session.input_rate != SAMPLE_RATE as u32)
        .then(|| StreamingResampler::new(session.input_rate as usize).ok())
        .flatten();
    if session.input_rate != SAMPLE_RATE as u32 && resampler.is_none() {
        return;
    }
    // `audio[0]` is sample `base` of the take; audio before the committed text is dropped.
    let mut audio: Vec<f32> = Vec::new();
    let mut base = 0usize;
    let mut cutter = PauseSpans::new(PauseSpanConfig::default());
    let mut book = SpanBook::default();
    let mut events = Vec::new();
    let mut stats = Stats::default();

    let dropped_frames = loop {
        match rx.recv() {
            Ok(Control::Chunk(samples)) => {
                let target = crate::whisper::decode_stream::to_target_mono_f32(
                    &samples,
                    session.channels,
                    &mut resampler,
                );
                audio.extend_from_slice(&target);
                cutter.push(&target, &mut events);
                for event in std::mem::take(&mut events) {
                    let SpanEvent::Pause { cut, firm, .. } = event else {
                        continue;
                    };
                    let start = book.committed_start();
                    if cut <= start || cut > base + audio.len() {
                        continue;
                    }
                    if session.stopped.load(Ordering::SeqCst) || ENGINE.dictation_pending() {
                        stats.skipped += 1;
                        continue;
                    }
                    let stopped = session.stopped.clone();
                    let generation = session.generation;
                    let busy = move || {
                        stopped.load(Ordering::SeqCst)
                            || ENGINE.dictation_pending()
                            || LATEST.load(Ordering::SeqCst) != generation
                    };
                    let Some(text) = decode(
                        &session,
                        &audio[start - base..cut - base],
                        &book.prompt(),
                        busy,
                        &mut stats,
                    ) else {
                        continue;
                    };
                    if book.offer(cut, firm, &text) {
                        cutter.commit(cut);
                        audio.drain(..cut - base);
                        base = cut;
                    }
                }
            }
            Ok(Control::Stop { dropped_frames }) => break dropped_frames,
            Ok(Control::Cancel) | Err(_) => return,
        }
    };
    let audio_ms = (base + audio.len()) * 1000 / SAMPLE_RATE;
    if dropped_frames > 0 {
        log::info!("spans_shadow: skipped, the tap dropped {dropped_frames} frames");
        return;
    }
    let Ok(batch) = finals.recv_timeout(FINAL_WAIT) else {
        return;
    };
    let waiting = Instant::now();
    while ENGINE.dictation_pending() {
        if session.superseded() || waiting.elapsed() > ENGINE_WAIT {
            log::info!("spans_shadow: skipped, the engine stayed busy");
            return;
        }
        thread::sleep(ENGINE_POLL);
    }
    let generation = session.generation;
    let busy = move || ENGINE.dictation_pending() || LATEST.load(Ordering::SeqCst) != generation;
    let tail_started = Instant::now();
    let tail_audio_ms = audio.len() * 1000 / SAMPLE_RATE;
    let tail = if audio.is_empty() {
        Some(String::new())
    } else {
        decode(&session, &audio, &book.prompt(), busy, &mut stats)
    };
    let Some(tail) = tail else {
        log::info!("spans_shadow: skipped, the tail decode gave way");
        return;
    };
    let tail_ms = tail_started.elapsed().as_millis() as u64;
    let (edits, batch_words) = word_edits(&batch.raw_text, &book.text_with(&tail));
    log::info!(
        "spans_shadow: audio_ms={audio_ms} committed_spans={} decodes={} skipped={} decode_ms={} tail_audio_ms={tail_audio_ms} tail_ms={tail_ms} batch_ms={} batch_words={batch_words} word_edits={edits}",
        book.committed.len(),
        stats.decodes,
        stats.skipped,
        stats.decode_ms,
        batch.batch_ms,
    );
}

/// Decodes 16 kHz mono `samples` with the batch pass's settings and `prompt`.
/// `None` when the model is gone, `cancel` stopped it, or the decode failed.
fn decode(
    session: &Session,
    samples: &[f32],
    prompt: &str,
    cancel: impl Fn() -> bool + Clone + Send + 'static,
    stats: &mut Stats,
) -> Option<String> {
    let transcriber = session.transcriber.upgrade()?;
    let file = tempfile::Builder::new()
        .prefix("vt-span-")
        .suffix(".wav")
        .tempfile()
        .ok()?;
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: SAMPLE_RATE as u32,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(file.path(), spec).ok()?;
    for sample in samples {
        writer
            .write_sample((sample * 32767.0).clamp(-32768.0, 32767.0) as i16)
            .ok()?;
    }
    writer.finalize().ok()?;
    // Only this decode holds the model: the cache let it go (exit or eviction).
    let model = session.transcriber.clone();
    let cancel = move || cancel() || model.strong_count() <= 1;
    let started = Instant::now();
    let result = transcriber.transcribe_with_metadata_with_prompt(
        file.path(),
        session.language.as_deref(),
        false,
        (!prompt.is_empty()).then_some(prompt),
        None,
        cancel,
    );
    stats.decodes += 1;
    stats.decode_ms += started.elapsed().as_millis() as u64;
    result.ok().map(|output| output.raw_text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: usize = SAMPLE_RATE;

    #[test]
    fn a_long_span_that_ends_a_sentence_is_committed() {
        let mut book = SpanBook::default();
        assert!(book.offer(6 * SECOND, false, " It rained all day. "));
        assert_eq!(book.committed_start(), 6 * SECOND);
        assert_eq!(book.text_with("And then"), "It rained all day. And then");
    }

    #[test]
    fn a_short_or_unfinished_span_stays_open() {
        let mut book = SpanBook::default();
        assert!(
            !book.offer(3 * SECOND, false, "Short."),
            "under the minimum length"
        );
        assert!(
            !book.offer(8 * SECOND, false, "and then we went"),
            "no sentence end"
        );
        assert_eq!(book.committed_start(), 0);
        assert_eq!(book.text_with("everything"), "everything");
    }

    #[test]
    fn a_forced_span_is_committed_without_a_sentence_end() {
        let mut book = SpanBook::default();
        assert!(book.offer(28 * SECOND, true, "and the list went on"));
        assert!(
            !book.offer(20 * SECOND, true, "older"),
            "a cut before the start"
        );
        assert_eq!(book.text_with(""), "and the list went on");
    }

    #[test]
    fn the_prompt_is_the_end_of_the_committed_text() {
        let mut book = SpanBook::default();
        let long = format!("{}.", "word ".repeat(200).trim_end());
        assert!(book.offer(30 * SECOND, false, &long));
        let prompt = book.prompt();
        assert_eq!(prompt.chars().count(), PROMPT_CHARS);
        assert!(long.ends_with(&prompt));
    }

    #[test]
    fn sentence_ends_allow_closing_quotes() {
        assert!(ends_sentence("He said \"stop.\""));
        assert!(ends_sentence("Really?"));
        assert!(!ends_sentence("and so"));
    }

    #[test]
    fn word_edits_ignore_case_and_punctuation() {
        assert_eq!(word_edits("Hello, world.", "hello world"), (0, 2));
        assert_eq!(word_edits("the cat sat", "the cat sat down"), (1, 3));
        assert_eq!(word_edits("the cat sat", "a cat"), (2, 3));
        assert_eq!(word_edits("", "words"), (1, 0));
    }
}
