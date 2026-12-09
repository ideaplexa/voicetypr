//! "Spans" in shadow mode for Whisper and, on macOS, Parakeet (VOIC-31, MOI-1285).
//! While the user speaks, the batch engine decodes each span that ends at a pause,
//! and commits through the last timed internal sentence boundary (or commits
//! the whole span at a forced cut): the strategy `stop-bench --strategy spans`
//! measures. After the take's result has been delivered, the open tail is decoded
//! and one log line compares the two, in numbers only. Nothing here reaches the
//! paste, the pill or history. Off unless the hidden `spans_shadow_enabled` store
//! flag is set.
//!
//! The final pass goes first: every decode takes the engine priority lock as a
//! background window, so a waiting dictation is admitted ahead of it, and no span
//! is started once the take's stop begins.
//!
//! Whisper rides on the live preview's tap. A decode in flight is cancelled when a
//! dictation waits, the take stops, a newer take begins or the app quits, and each
//! one holds a quit lease, so exit drains it before native teardown (invariant 5).
//!
//! Parakeet uses the one macOS sidecar, and a span is sent only when the sidecar
//! is idle that instant and already holds the take's model: the shadow never
//! waits in its queue, spawns it or loads a model. A span already sent runs to its
//! end, so a final waits for at most that one span. With live preview off the
//! spans decode during the take (`mode=live`, on a tap of its own). With preview
//! on, the preview stream owns the sidecar for the whole take, so the take's audio
//! is kept and, once its result is delivered, the same cutter replays it and the
//! spans decode one at a time (`mode=replay`); `after_end_ms` then places those
//! decode times on the take's audio clock instead of measuring them live.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock, Weak};
use std::thread;
use std::time::{Duration, Instant};

use tauri::async_runtime::{Mutex as AsyncMutex, RwLock as AsyncRwLock};
use tauri::{AppHandle, Manager};

use crate::audio::resampler::StreamingResampler;
use crate::audio::stream_tap::{StreamTapSink, StreamTapSinkFactory};
use crate::audio::vad_shadow;
use crate::parakeet::manager::ParakeetManager;
use crate::parakeet::messages::ParakeetVocabularyTerm;
use crate::transcription::engine_priority::{EngineTurn, EngineUse, ENGINE};
use crate::transcription::pause_spans::{
    decode_input, PauseSpanConfig, PauseSpans, SpanEvent, SAMPLE_RATE,
};
use crate::transcription::span_result::SpanDecode;
use crate::whisper::cache::TranscriberCache;
use crate::whisper::manager::WhisperManager;
use crate::whisper::transcriber::Transcriber;
use crate::AppState;

/// Hidden settings-store flag that turns the shadow on.
pub(crate) const STORE_FLAG: &str = "spans_shadow_enabled";
/// Shortest prefix committed at an internal sentence boundary.
const MIN_COMMIT_MS: usize = 5_000;
/// Committed text handed to the next span as its prompt.
const PROMPT_CHARS: usize = 600;
/// Audio the shadow may fall behind the tap before it gives up the take.
const MAX_BEHIND_SECS: usize = 20;
/// How long a stopped take waits for its batch result.
const FINAL_WAIT: Duration = Duration::from_secs(120);
/// How long the tail waits for delivery, then for the engine.
const ENGINE_WAIT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(50);
const SCRATCH_DIR: &str = "spans-shadow";
/// A replayed take is fed to the cutter in pieces of this many samples (20 ms).
const REPLAY_CHUNK: usize = SAMPLE_RATE / 50;
/// Longest take kept for replay (about 38 MB of audio); longer takes are given up.
const MAX_REPLAY_SAMPLES: usize = 10 * 60 * SAMPLE_RATE;

/// The newest take that started recording; older shadows stop decoding.
static LATEST: AtomicU64 = AtomicU64::new(0);
/// Takes waiting for their batch result.
static FINALS: Mutex<Vec<(u64, mpsc::Sender<Final>)>> = Mutex::new(Vec::new());

/// Called when any take begins, whatever its engine, so an older take's shadow
/// stops decoding. Generations only grow, so a late caller cannot go back.
pub(crate) fn begin_take(generation: u64) {
    if LATEST.fetch_max(generation, Ordering::SeqCst) < generation {
        LATEST_AT_MS.store(clock_ms(), Ordering::SeqCst);
    }
}

/// When the newest take began, on [`clock_ms`].
static LATEST_AT_MS: AtomicU64 = AtomicU64::new(0);
static EPOCH: OnceLock<Instant> = OnceLock::new();

fn clock_ms() -> u64 {
    EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn superseded(generation: u64) -> bool {
    LATEST.load(Ordering::SeqCst) != generation || vad_shadow::native_stopping()
}

fn skip(reason: &str) {
    log::info!("spans_shadow: skipped reason={reason}");
}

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

    fn offer(
        &mut self,
        end: usize,
        forced: bool,
        mut decoded: SpanDecode,
        language: Option<&str>,
    ) -> Option<usize> {
        let (cut, prefix) = decoded.commit_prefix(
            self.committed_start,
            end,
            forced,
            MIN_COMMIT_MS * SAMPLE_RATE / 1000,
            language,
        )?;
        self.committed.push(prefix.text.trim().to_string());
        self.committed_start = cut;
        Some(cut)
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

/// Factory for the take's shadow sink, or `None` when the shadow is off or the
/// engine has none. Making the sink never waits: a Whisper model that is not loaded
/// in this process (being loaded, or only in the Windows Vulkan sidecar), or a
/// Parakeet model still loading, means no shadow for the take.
pub(crate) fn sink_factory(
    app: &AppHandle,
    enabled: bool,
    engine: &str,
    model: &str,
    language: &str,
    preview_stream: bool,
    generation: u64,
) -> Option<StreamTapSinkFactory> {
    if !enabled || model.is_empty() {
        return None;
    }
    let parakeet = match engine {
        "whisper" => false,
        // The macOS sidecar only: one process, and the model it already holds.
        "parakeet" if cfg!(target_os = "macos") => true,
        _ => return None,
    };
    let app = app.clone();
    let model = model.to_string();
    let language = Some(language.trim())
        .filter(|language| !language.is_empty())
        .map(str::to_string);
    Some(Arc::new(move |sample_rate, channels| {
        if superseded(generation) {
            return None;
        }
        let backend = if parakeet {
            if app.state::<ParakeetManager>().is_loading_model() {
                skip("model_loading");
                return None;
            }
            Backend::Parakeet {
                model: model.clone(),
                vocabulary: Vec::new(),
                replay: preview_stream,
            }
        } else {
            let Some(transcriber) = loaded_transcriber(&app, &model) else {
                skip("model_not_loaded");
                return None;
            };
            Backend::Whisper(transcriber)
        };
        start(Session {
            app: app.clone(),
            generation,
            backend,
            language: language.clone(),
            input_rate: sample_rate,
            channels,
            stopped: Arc::new(AtomicBool::new(false)),
            overflowed: Arc::new(AtomicBool::new(false)),
        })
        .map(|sink| Box::new(sink) as Box<dyn StreamTapSink>)
    }))
}

/// Invariant 5: quit drains leased decodes only, so the shadow never holds a
/// strong model reference outside one. Downgrading under the cache lock means
/// the exit teardown's cache clear always drops the last strong reference.
fn loaded_transcriber(app: &AppHandle, model: &str) -> Option<Weak<Transcriber>> {
    let model_path = app
        .state::<AsyncRwLock<WhisperManager>>()
        .try_read()
        .ok()?
        .get_model_path(model)?;
    let speed_mode = crate::commands::settings::read_whisper_speed_mode(app);
    let cache = app.state::<AsyncMutex<TranscriberCache>>();
    let mut cache = cache.try_lock().ok()?;
    let transcriber = cache
        .get_loaded(&model_path, speed_mode)
        .as_ref()
        .map(Arc::downgrade);
    drop(cache);
    transcriber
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

/// The batch pass's own engine.
enum Backend {
    /// Weak between decodes, so the shadow never keeps a model the cache let go.
    Whisper(Weak<Transcriber>),
    /// The take's model, decoded only when the sidecar already holds it, and the
    /// batch's vocabulary for it. `replay` when the take's live preview stream
    /// owns the sidecar: the spans are then decoded after delivery.
    Parakeet {
        model: String,
        vocabulary: Vec<ParakeetVocabularyTerm>,
        replay: bool,
    },
}

impl Backend {
    fn label(&self) -> &'static str {
        match self {
            Self::Whisper(_) => "whisper",
            Self::Parakeet { .. } => "parakeet",
        }
    }

    fn replays(&self) -> bool {
        matches!(self, Self::Parakeet { replay: true, .. })
    }
}

struct Session {
    app: AppHandle,
    generation: u64,
    backend: Backend,
    language: Option<String>,
    input_rate: u32,
    channels: u16,
    stopped: Arc<AtomicBool>,
    overflowed: Arc<AtomicBool>,
}

/// Forwards tap frames to the shadow's thread, at most [`MAX_BEHIND_SECS`] of audio
/// ahead of it; past that the take is given up rather than queued.
struct ShadowSink {
    tx: mpsc::Sender<Control>,
    stopped: Arc<AtomicBool>,
    overflowed: Arc<AtomicBool>,
    queued: Arc<AtomicUsize>,
    max_queued: usize,
}

impl StreamTapSink for ShadowSink {
    fn send_frame(&mut self, samples: &[i16]) {
        if self.overflowed.load(Ordering::SeqCst) {
            return;
        }
        if self.queued.fetch_add(samples.len(), Ordering::SeqCst) + samples.len() > self.max_queued
        {
            self.overflowed.store(true, Ordering::SeqCst);
            return;
        }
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
    let queued = Arc::new(AtomicUsize::new(0));
    let sink = ShadowSink {
        tx,
        stopped: session.stopped.clone(),
        overflowed: session.overflowed.clone(),
        queued: queued.clone(),
        max_queued: session.input_rate as usize
            * usize::from(session.channels.max(1))
            * MAX_BEHIND_SECS,
    };
    FINALS.lock().ok()?.push((session.generation, final_tx));
    let registration = Registration(session.generation);
    thread::Builder::new()
        .name("spans-shadow".into())
        .spawn(move || {
            let _registration = registration;
            run(session, rx, queued, final_rx);
        })
        .ok()?;
    Some(sink)
}

#[derive(Default)]
struct Stats {
    decodes: usize,
    skipped: usize,
    decode_ms: u64,
    decode_max_ms: u64,
    /// Each span decode, in order.
    span_ms: Vec<u64>,
}

impl Stats {
    fn record(&mut self, ms: u64) {
        self.decodes += 1;
        self.decode_ms += ms;
        self.decode_max_ms = self.decode_max_ms.max(ms);
    }
}

/// The engine as a background window: admitted only while no dictation holds or
/// waits for it, waiting until `give_up` reports true.
fn engine_turn(give_up: impl Fn() -> bool) -> Option<EngineTurn<'static>> {
    tauri::async_runtime::block_on(ENGINE.acquire(EngineUse::UploadWindow, give_up))
}

fn ms_at(sample: usize) -> u64 {
    (sample * 1000 / SAMPLE_RATE) as u64
}

/// One take's span strategy: the cutter, the committed spans and the audio after
/// them, with each span decode placed on the take's audio clock.
struct Spans {
    cutter: PauseSpans,
    book: SpanBook,
    events: Vec<SpanEvent>,
    /// `audio[0]` is sample `base` of the take; audio before the committed text is dropped.
    audio: Vec<f32>,
    base: usize,
    stats: Stats,
    /// When the engine is free again on the take's audio clock, in ms: a span
    /// decode starts at its pause, or when the one before it ends.
    free_at_ms: u64,
    /// For a replay, where the take stopped: a span that could only start after
    /// it is left to the tail, as the stop leaves it in a live take.
    stop_ms: Option<u64>,
}

impl Spans {
    fn new() -> Self {
        Self {
            cutter: PauseSpans::new(PauseSpanConfig::default()),
            book: SpanBook::default(),
            events: Vec::new(),
            audio: Vec::new(),
            base: 0,
            stats: Stats::default(),
            free_at_ms: 0,
            stop_ms: None,
        }
    }

    fn end(&self) -> usize {
        self.base + self.audio.len()
    }

    /// Takes the next 16 kHz samples. Each span a pause ends goes to `decode`,
    /// which returns its text and decode time, or `None` when it cannot run now.
    fn feed(
        &mut self,
        samples: &[f32],
        language: Option<&str>,
        mut decode: impl FnMut(&[f32], &SpanBook) -> Option<(SpanDecode, u64)>,
    ) -> Result<(), &'static str> {
        self.audio.extend_from_slice(samples);
        self.cutter.push(samples, &mut self.events);
        for event in std::mem::take(&mut self.events) {
            let SpanEvent::Pause { cut, firm, .. } = event else {
                continue;
            };
            let start = self.book.committed_start();
            if cut <= start || cut > self.end() {
                continue;
            }
            let after_stop = self
                .stop_ms
                .is_some_and(|stop| self.free_at_ms.max(ms_at(self.end())) >= stop);
            let decoded = if after_stop {
                None
            } else {
                decode(&self.audio[start - self.base..cut - self.base], &self.book)
            };
            let Some((decoded, ms)) = decoded else {
                // The cutter has already moved past a forced cut, so a span after
                // it would outgrow the limit being measured.
                if firm {
                    return Err("forced_span_not_decoded");
                }
                self.stats.skipped += 1;
                continue;
            };
            self.stats.record(ms);
            self.stats.span_ms.push(ms);
            self.free_at_ms = self.free_at_ms.max(ms_at(self.end())) + ms;
            if let Some(cut) = self.book.offer(cut, firm, decoded, language) {
                self.cutter.commit(cut);
                self.audio.drain(..cut - self.base);
                self.base = cut;
            }
        }
        Ok(())
    }
}

/// Whether a span may not start during the take: it stopped or fell behind, a
/// dictation holds or waits for the engine, a newer take began or the app quits.
fn live_busy(session: &Session) -> impl Fn() -> bool + Clone + Send + 'static {
    let stopped = session.stopped.clone();
    let overflowed = session.overflowed.clone();
    let app = session.app.clone();
    let generation = session.generation;
    move || {
        stopped.load(Ordering::SeqCst)
            || overflowed.load(Ordering::SeqCst)
            || ENGINE.dictation_pending()
            || superseded(generation)
            || stop_begun(&app, generation)
    }
}

fn run(
    mut session: Session,
    rx: mpsc::Receiver<Control>,
    queued: Arc<AtomicUsize>,
    finals: mpsc::Receiver<Final>,
) {
    let mut resampler = (session.input_rate != SAMPLE_RATE as u32)
        .then(|| StreamingResampler::new(session.input_rate as usize).ok())
        .flatten();
    if session.input_rate != SAMPLE_RATE as u32 && resampler.is_none() {
        return skip("resampler");
    }
    let Some(scratch) = scratch_dir(&session.app) else {
        return skip("scratch_dir");
    };
    let generation = session.generation;
    let replay = session.backend.replays();
    let base_prompt = match &mut session.backend {
        Backend::Whisper(_) => crate::commands::audio::compile_whisper_initial_prompt(
            &session.app,
            session.language.as_deref(),
        ),
        Backend::Parakeet {
            model, vocabulary, ..
        } => {
            *vocabulary = parakeet_vocabulary(&session.app, model, session.language.as_deref());
            None
        }
    };
    let mut spans = Spans::new();
    // A replayed take keeps all of its audio until its result has been delivered.
    let mut take: Vec<f32> = Vec::new();

    let dropped_frames = loop {
        if session.overflowed.load(Ordering::SeqCst) {
            return skip("fell_behind");
        }
        match rx.recv() {
            Ok(Control::Chunk(samples)) => {
                queued.fetch_sub(samples.len(), Ordering::SeqCst);
                let target = crate::whisper::decode_stream::to_target_mono_f32(
                    &samples,
                    session.channels,
                    &mut resampler,
                );
                if replay {
                    if take.len() + target.len() > MAX_REPLAY_SAMPLES {
                        return skip("take_too_long");
                    }
                    take.extend_from_slice(&target);
                    continue;
                }
                let fed = spans.feed(&target, session.language.as_deref(), |samples, book| {
                    let busy = live_busy(&session);
                    if busy() {
                        return None;
                    }
                    let _turn = engine_turn(|| true)?;
                    let prompt = prompt(base_prompt.as_deref(), book);
                    decode(&session, &scratch, samples, prompt.as_deref(), busy).ok()
                });
                if let Err(reason) = fed {
                    return skip(reason);
                }
            }
            Ok(Control::Stop { dropped_frames }) => break dropped_frames,
            Ok(Control::Cancel) | Err(_) => return,
        }
    };
    if dropped_frames > 0 {
        return skip("tap_dropped_frames");
    }
    match resampler.take().map(StreamingResampler::finish) {
        Some(Ok(rest)) if replay => take.extend_from_slice(&rest),
        Some(Ok(rest)) => spans.audio.extend_from_slice(&rest),
        Some(Err(_)) => return skip("resampler"),
        None => {}
    }
    let app = session.app.clone();
    let cancelled = move || app.state::<AppState>().is_take_cancelled(generation);
    let dropped = move || superseded(generation) || cancelled();
    let Some(batch) = wait_for_final(&finals, &dropped) else {
        return;
    };
    // Everything below waits until the take has left the dictation queue
    // (delivered, held, kept or cancelled); by then a live preview stream has
    // closed and given the sidecar back.
    let delivering = Instant::now();
    while crate::recording::queue::is_alive(generation) {
        if superseded(generation) || delivering.elapsed() > ENGINE_WAIT {
            return skip("not_delivered");
        }
        thread::sleep(POLL);
    }
    let mut next_take_overlap_ms = 0;
    let mut after_delivery = |samples: &[f32], prompt: Option<&str>| {
        let started = clock_ms();
        let decoded = decode_after_delivery(&session, &scratch, samples, prompt, dropped.clone());
        let ended = clock_ms();
        let began = LATEST_AT_MS.load(Ordering::SeqCst);
        if LATEST.load(Ordering::SeqCst) > generation && began < ended {
            // How long a newer take had been running while this decode still had
            // the sidecar: the most its preview stream could have waited.
            next_take_overlap_ms = ended - began.max(started);
        }
        decoded
    };

    if replay {
        spans.stop_ms = Some(ms_at(take.len()));
        for chunk in take.chunks(REPLAY_CHUNK) {
            let fed = spans.feed(chunk, session.language.as_deref(), |samples, book| {
                after_delivery(samples, prompt(base_prompt.as_deref(), book).as_deref())
            });
            if dropped() {
                break;
            }
            if let Err(reason) = fed {
                return skip(reason);
            }
        }
    }
    let tail = if dropped() {
        None
    } else if spans.audio.is_empty() {
        Some((SpanDecode::default(), 0))
    } else {
        let prompt = prompt(base_prompt.as_deref(), &spans.book);
        after_delivery(&spans.audio, prompt.as_deref())
    };
    let Some((tail, tail_ms)) = tail else {
        let reason = if vad_shadow::native_stopping() {
            "quit"
        } else if dropped() {
            if LATEST.load(Ordering::SeqCst) > generation {
                "newer_take"
            } else {
                "cancelled"
            }
        } else {
            "tail_gave_way"
        };
        log::info!(
            "spans_shadow: skipped reason={reason} mode={} next_take_overlap_ms={next_take_overlap_ms}",
            if replay { "replay" } else { "live" },
        );
        return;
    };
    spans.stats.record(tail_ms);
    let audio_ms = ms_at(spans.end());
    let after_end_ms = spans.free_at_ms.max(audio_ms) + tail_ms - audio_ms;
    let (edits, batch_words) = word_edits(&batch.raw_text, &spans.book.text_with(&tail.text));
    let span_decode_ms = spans
        .stats
        .span_ms
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(",");
    log::info!(
        "spans_shadow: engine={} mode={} audio_ms={audio_ms} committed_spans={} decodes={} skipped={} decode_ms={} decode_max_ms={} span_decode_ms={span_decode_ms} tail_audio_ms={} tail_ms={tail_ms} after_end_ms={after_end_ms} batch_ms={} batch_words={batch_words} word_edits={edits} next_take_overlap_ms={next_take_overlap_ms}",
        session.backend.label(),
        if replay { "replay" } else { "live" },
        spans.book.committed.len(),
        spans.stats.decodes,
        spans.stats.skipped,
        spans.stats.decode_ms,
        spans.stats.decode_max_ms,
        ms_at(spans.audio.len()),
        batch.batch_ms,
    );
}

/// Decodes one span or the tail once the take's result has been delivered: waits
/// for the engine as a background window and, for Parakeet, for an idle sidecar,
/// one decode at a time. `None` when `dropped` reports true, the wait passes
/// [`ENGINE_WAIT`], or the decode fails.
fn decode_after_delivery(
    session: &Session,
    scratch: &Path,
    samples: &[f32],
    prompt: Option<&str>,
    dropped: impl Fn() -> bool + Clone + Send + 'static,
) -> Option<(SpanDecode, u64)> {
    let waiting = Instant::now();
    let give_up = || dropped() || waiting.elapsed() > ENGINE_WAIT;
    loop {
        let turn = engine_turn(give_up)?;
        let busy = {
            let dropped = dropped.clone();
            move || dropped() || ENGINE.dictation_pending()
        };
        match decode(session, scratch, samples, prompt, busy) {
            Ok(decoded) => return Some(decoded),
            Err(Miss::Failed) => return None,
            Err(Miss::Busy) => {
                drop(turn);
                if give_up() {
                    return None;
                }
                thread::sleep(POLL);
            }
        }
    }
}

/// Whether the take's stop has begun: from then on no span starts. The take's own
/// queue record, not the app-wide state, which an older take may still hold.
fn stop_begun(app: &AppHandle, generation: u64) -> bool {
    app.state::<AppState>()
        .stop_in_flight
        .load(Ordering::SeqCst)
        == generation
        || crate::recording::queue::is_alive(generation)
}

/// The custom vocabulary the batch pass hands Parakeet for this model.
fn parakeet_vocabulary(
    app: &AppHandle,
    model: &str,
    language: Option<&str>,
) -> Vec<ParakeetVocabularyTerm> {
    if !model.starts_with("parakeet-tdt-") {
        return Vec::new();
    }
    crate::writing::load_writing_settings(app)
        .map(|settings| crate::writing::compile_parakeet_custom_vocabulary(&settings, language))
        .unwrap_or_default()
}

fn wait_for_final(finals: &mpsc::Receiver<Final>, dropped: &impl Fn() -> bool) -> Option<Final> {
    let waiting = Instant::now();
    while waiting.elapsed() < FINAL_WAIT {
        match finals.recv_timeout(Duration::from_secs(1)) {
            Ok(batch) => return Some(batch),
            Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            Err(mpsc::RecvTimeoutError::Timeout) if dropped() => return None,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    None
}

/// The batch pass's vocabulary and style prompt with the committed text before it,
/// composed like an upload window's.
fn prompt(base: Option<&str>, book: &SpanBook) -> Option<String> {
    crate::transcription::upload_windows::window_prompt(base, &book.prompt())
}

/// Span audio files live in one folder of the app's own, never a shared temp
/// folder; a crash's leftovers are removed when the next shadow starts.
fn scratch_dir(app: &AppHandle) -> Option<PathBuf> {
    let dir = app.path().app_cache_dir().ok()?.join(SCRATCH_DIR);
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// Why a span was not decoded.
enum Miss {
    /// The Parakeet sidecar was in use or held another model; nothing was sent.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Busy,
    Failed,
}

/// Decodes 16 kHz mono `samples` the way the batch pass decodes a take: the same
/// normalization, engine call and prompt or vocabulary. Returns the text and the
/// decode time. `cancel` is checked last before the engine is called, and stops a
/// Whisper decode in flight.
fn decode(
    session: &Session,
    scratch: &Path,
    samples: &[f32],
    prompt: Option<&str>,
    cancel: impl Fn() -> bool + Clone + Send + 'static,
) -> Result<(SpanDecode, u64), Miss> {
    let normalized = span_wav(scratch, samples).ok_or(Miss::Failed)?;
    let started = Instant::now();
    let text = if cancel() {
        Err(Miss::Failed)
    } else {
        match &session.backend {
            Backend::Whisper(model) => decode_whisper(
                model,
                &normalized,
                session.language.as_deref(),
                prompt,
                cancel,
            )
            .ok_or(Miss::Failed),
            Backend::Parakeet {
                model, vocabulary, ..
            } => decode_parakeet(
                &session.app,
                model,
                &normalized,
                session.language.clone(),
                vocabulary,
                move || !cancel(),
            ),
        }
    };
    let _ = std::fs::remove_file(&normalized);
    text.map(|text| (text, started.elapsed().as_millis() as u64))
}

/// The span as the batch's normalized engine input, padded to the engine's minimum.
fn span_wav(scratch: &Path, samples: &[f32]) -> Option<PathBuf> {
    let file = tempfile::Builder::new()
        .prefix("span-")
        .suffix(".wav")
        .tempfile_in(scratch)
        .ok()?;
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: SAMPLE_RATE as u32,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(file.path(), spec).ok()?;
    for sample in decode_input(samples) {
        writer
            .write_sample((sample * 32767.0).clamp(-32768.0, 32767.0) as i16)
            .ok()?;
    }
    writer.finalize().ok()?;
    crate::audio::normalizer::normalize_to_whisper_wav(file.path(), scratch).ok()
}

fn decode_whisper(
    model: &Weak<Transcriber>,
    path: &Path,
    language: Option<&str>,
    prompt: Option<&str>,
    cancel: impl Fn() -> bool + Clone + Send + 'static,
) -> Option<SpanDecode> {
    // Declared first so it is released last, after the model reference below.
    let _lease = vad_shadow::admit_native()?;
    let transcriber = model.upgrade()?;
    transcriber
        .transcribe_with_metadata_with_prompt(path, language, false, prompt, None, cancel)
        .ok()
        .map(|output| SpanDecode {
            text: output.raw_text,
            segments: output.segments,
        })
}

/// Sent only to an idle sidecar already holding `model`, and never cancelled once
/// sent (the sidecar's cancel retires the whole process), so a final waits for at
/// most this one span.
fn decode_parakeet(
    app: &AppHandle,
    model: &str,
    path: &Path,
    language: Option<String>,
    vocabulary: &[ParakeetVocabularyTerm],
    proceed: impl Fn() -> bool,
) -> Result<SpanDecode, Miss> {
    #[cfg(target_os = "macos")]
    {
        let manager = app.state::<ParakeetManager>();
        match tauri::async_runtime::block_on(manager.transcribe_if_idle(
            model,
            path,
            language,
            vocabulary.to_vec(),
            proceed,
        )) {
            Ok(Some(crate::parakeet::messages::ParakeetResponse::Transcription {
                text,
                segments,
                ..
            })) => Ok(SpanDecode {
                text,
                segments:
                    crate::transcription::engines::parakeet_segments_to_transcription_segments(
                        segments,
                    ),
            }),
            Ok(None) => Err(Miss::Busy),
            _ => Err(Miss::Failed),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (app, model, path, language, vocabulary, proceed);
        Err(Miss::Failed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: usize = SAMPLE_RATE;

    fn sentence_with_open_tail(sentence: &str, sentence_end_ms: u64) -> SpanDecode {
        SpanDecode {
            text: format!("{sentence} open"),
            segments: vec![
                crate::transcription::TranscriptionSegment {
                    text: sentence.into(),
                    start_ms: Some(0),
                    end_ms: Some(sentence_end_ms),
                    speaker_id: None,
                },
                crate::transcription::TranscriptionSegment {
                    text: "open".into(),
                    start_ms: Some(sentence_end_ms + 100),
                    end_ms: Some(sentence_end_ms + 120),
                    speaker_id: None,
                },
            ],
        }
    }

    #[test]
    fn a_long_span_that_ends_a_sentence_is_committed() {
        let mut book = SpanBook::default();
        assert_eq!(
            book.offer(
                6 * SECOND,
                false,
                sentence_with_open_tail("It rained all day.", 4_950),
                None
            ),
            Some(5 * SECOND)
        );
        assert_eq!(book.committed_start(), 5 * SECOND);
        assert_eq!(book.text_with("And then"), "It rained all day. And then");
    }

    #[test]
    fn a_short_or_unfinished_span_stays_open() {
        let mut book = SpanBook::default();
        assert!(
            book.offer(
                3 * SECOND,
                false,
                sentence_with_open_tail("Short.", 2_000),
                None
            )
            .is_none(),
            "under the minimum length"
        );
        assert!(
            book.offer(
                8 * SECOND,
                false,
                sentence_with_open_tail("and then we went", 6_000),
                None
            )
            .is_none(),
            "no sentence end"
        );
        assert_eq!(book.committed_start(), 0);
        assert_eq!(book.text_with("everything"), "everything");
    }

    #[test]
    fn a_forced_span_is_committed_without_a_sentence_end() {
        let mut book = SpanBook::default();
        assert_eq!(
            book.offer(
                28 * SECOND,
                true,
                SpanDecode {
                    text: "and the list went on".into(),
                    segments: Vec::new()
                },
                None
            ),
            Some(28 * SECOND)
        );
        assert!(
            book.offer(20 * SECOND, true, SpanDecode::default(), None)
                .is_none(),
            "a cut before the start"
        );
        assert_eq!(book.text_with(""), "and the list went on");
    }

    #[test]
    fn the_prompt_is_the_end_of_the_committed_text() {
        let mut book = SpanBook::default();
        let long = format!("{}.", "word ".repeat(200).trim_end());
        assert!(book
            .offer(
                30 * SECOND,
                false,
                sentence_with_open_tail(&long, 27_000),
                None
            )
            .is_some());
        let prompt = book.prompt();
        assert_eq!(prompt.chars().count(), PROMPT_CHARS);
        assert!(long.ends_with(&prompt));
    }

    #[test]
    fn sentence_ends_allow_closing_quotes() {
        let mut book = SpanBook::default();
        assert!(book
            .offer(
                7 * SECOND,
                false,
                sentence_with_open_tail("He said \"stop.\"", 6_000),
                None
            )
            .is_some());
        assert!(book
            .offer(
                13 * SECOND,
                false,
                sentence_with_open_tail("Really?", 6_000),
                None
            )
            .is_some());
        assert!(book
            .offer(
                19 * SECOND,
                false,
                sentence_with_open_tail("and so", 6_000),
                None
            )
            .is_none());
    }

    #[test]
    fn a_shadow_that_falls_behind_gives_up_instead_of_queuing() {
        let (tx, rx) = mpsc::channel();
        let overflowed = Arc::new(AtomicBool::new(false));
        let mut sink = ShadowSink {
            tx,
            stopped: Arc::new(AtomicBool::new(false)),
            overflowed: overflowed.clone(),
            queued: Arc::new(AtomicUsize::new(0)),
            max_queued: 4,
        };
        sink.send_frame(&[1, 2, 3]);
        sink.send_frame(&[4, 5]);
        sink.send_frame(&[6]);
        assert!(overflowed.load(Ordering::SeqCst));
        assert_eq!(rx.try_iter().count(), 1, "nothing is queued past the bound");
    }

    fn speech(ms: usize) -> Vec<f32> {
        (0..ms * SAMPLE_RATE / 1000)
            .map(|i| if i % 2 == 0 { 0.3 } else { -0.3 })
            .collect()
    }

    fn feed_all(spans: &mut Spans, audio: &[f32], text: &str, ms: u64) -> Result<(), &'static str> {
        for chunk in audio.chunks(REPLAY_CHUNK) {
            spans.feed(chunk, None, |samples, _| {
                let sentence_end_ms = ms_at(samples.len()).saturating_sub(150);
                Some((sentence_with_open_tail(text, sentence_end_ms), ms))
            })?;
        }
        Ok(())
    }

    #[test]
    fn a_span_decode_waits_for_the_one_before_it_on_the_audio_clock() {
        let mut spans = Spans::new();
        let silence = vec![0.0; SAMPLE_RATE];
        let take = [speech(6_000), silence.clone(), speech(6_000), silence].concat();
        feed_all(&mut spans, &take, "It rained.", 9_000).unwrap();
        assert_eq!(spans.stats.span_ms, vec![9_000, 9_000]);
        assert_eq!(spans.book.committed.len(), 2);
        // The first pause is found about 6.4 s in; the second span, found at about
        // 13.4 s, starts only when the first decode ends at about 15.4 s.
        let expected = 6_400 + 2 * 9_000;
        assert!(
            (expected - 60..=expected + 60).contains(&spans.free_at_ms),
            "{}",
            spans.free_at_ms
        );
    }

    #[test]
    fn the_next_decode_keeps_audio_after_the_internal_sentence() {
        let mut spans = Spans::new();
        let first = speech(6_000);
        let silence = vec![0.0; SAMPLE_RATE];
        let take = [first.clone(), silence.clone(), speech(2_000), silence].concat();
        let mut starts = Vec::new();
        for chunk in take.chunks(REPLAY_CHUNK) {
            spans
                .feed(chunk, Some("en"), |audio, book| {
                    let start = book.committed_start();
                    starts.push(start);
                    assert_eq!(audio, &take[start..start + audio.len()]);
                    let decoded = if start == 0 {
                        sentence_with_open_tail("It rained.", 5_000)
                    } else {
                        SpanDecode::default()
                    };
                    Some((decoded, 0))
                })
                .unwrap();
        }
        assert_eq!(starts, [0, 5 * SECOND + SECOND / 20]);
    }

    #[test]
    fn a_forced_span_that_cannot_be_decoded_gives_up_the_take() {
        let mut spans = Spans::new();
        let result = speech(30_000)
            .chunks(REPLAY_CHUNK)
            .try_for_each(|chunk| spans.feed(chunk, None, |_, _| None));
        assert_eq!(result, Err("forced_span_not_decoded"));
    }

    #[test]
    fn word_edits_ignore_case_and_punctuation() {
        assert_eq!(word_edits("Hello, world.", "hello world"), (0, 2));
        assert_eq!(word_edits("the cat sat", "the cat sat down"), (1, 3));
        assert_eq!(word_edits("the cat sat", "a cat"), (2, 3));
        assert_eq!(word_edits("", "words"), (1, 0));
    }
}
