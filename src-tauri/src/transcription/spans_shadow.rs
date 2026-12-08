//! "Spans" in shadow mode for Whisper and, on macOS, Parakeet (VOIC-31, MOI-1285).
//! While the user speaks, the batch engine decodes each span that ends at a pause,
//! and a span is committed once the engine ends a sentence there (or the span
//! reaches its maximum length): the strategy `stop-bench --strategy spans`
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
//! Parakeet uses the one macOS sidecar, only when it already holds the take's model
//! (asked once; the shadow never loads one). Its live preview stream owns that
//! sidecar for the whole take, so the Parakeet shadow runs on takes without
//! preview, on a tap of its own. A span already sent runs to its end, so a final
//! waits for at most that one span.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, Weak};
use std::thread;
use std::time::{Duration, Instant};

use tauri::async_runtime::{Mutex as AsyncMutex, RwLock as AsyncRwLock};
use tauri::{AppHandle, Manager};

use crate::audio::resampler::StreamingResampler;
use crate::audio::stream_tap::{StreamTapSink, StreamTapSinkFactory};
use crate::audio::vad_shadow;
use crate::parakeet::manager::{ParakeetManager, ParakeetTranscriptionOptions};
use crate::parakeet::messages::{ParakeetResponse, ParakeetVocabularyTerm};
use crate::transcription::engine_priority::{EngineTurn, EngineUse, ENGINE};
use crate::transcription::pause_spans::{PauseSpanConfig, PauseSpans, SpanEvent, SAMPLE_RATE};
use crate::whisper::cache::TranscriberCache;
use crate::whisper::manager::WhisperManager;
use crate::whisper::transcriber::Transcriber;
use crate::{AppState, RecordingState};

/// Hidden settings-store flag that turns the shadow on.
pub(crate) const STORE_FLAG: &str = "spans_shadow_enabled";
/// Shortest span committed when the engine ends a sentence at its end.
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
/// The transcriber rejects shorter audio; shorter spans are padded with silence.
const MIN_DECODE_SAMPLES: usize = SAMPLE_RATE / 2;
const SCRATCH_DIR: &str = "spans-shadow";

/// The newest take that started recording; older shadows stop decoding.
static LATEST: AtomicU64 = AtomicU64::new(0);
/// Takes waiting for their batch result.
static FINALS: Mutex<Vec<(u64, mpsc::Sender<Final>)>> = Mutex::new(Vec::new());

/// Called when any take begins, whatever its engine, so an older take's shadow
/// stops decoding. Generations only grow, so a late caller cannot go back.
pub(crate) fn begin_take(generation: u64) {
    LATEST.fetch_max(generation, Ordering::SeqCst);
}

fn superseded(generation: u64) -> bool {
    LATEST.load(Ordering::SeqCst) != generation || vad_shadow::quitting()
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
            }
        } else {
            // Weak at once: quit drains leased decodes only, so nothing else may hold it.
            let Some(transcriber) =
                loaded_transcriber(&app, &model).map(|model| Arc::downgrade(&model))
            else {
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

fn loaded_transcriber(app: &AppHandle, model: &str) -> Option<Arc<Transcriber>> {
    let model_path = app
        .state::<AsyncRwLock<WhisperManager>>()
        .try_read()
        .ok()?
        .get_model_path(model)?;
    let speed_mode = crate::commands::settings::read_whisper_speed_mode(app);
    let cache = app.state::<AsyncMutex<TranscriberCache>>();
    let mut cache = cache.try_lock().ok()?;
    cache.get_loaded(&model_path, speed_mode)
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
    /// The take's model, already in the sidecar, and the batch's vocabulary for it.
    Parakeet {
        model: String,
        vocabulary: Vec<ParakeetVocabularyTerm>,
    },
}

impl Backend {
    fn label(&self) -> &'static str {
        match self {
            Self::Whisper(_) => "whisper",
            Self::Parakeet { .. } => "parakeet",
        }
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
}

/// The engine as a background window: admitted only while no dictation holds or
/// waits for it, waiting until `give_up` reports true.
fn engine_turn(give_up: impl Fn() -> bool) -> Option<EngineTurn<'static>> {
    tauri::async_runtime::block_on(ENGINE.acquire(EngineUse::UploadWindow, give_up))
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
    let base_prompt = match &mut session.backend {
        Backend::Whisper(_) => crate::commands::audio::compile_whisper_initial_prompt(
            &session.app,
            session.language.as_deref(),
        ),
        Backend::Parakeet { model, vocabulary } => {
            let stopped = session.stopped.clone();
            let app = session.app.clone();
            let give_up = move || {
                stopped.load(Ordering::SeqCst) || superseded(generation) || stop_begun(&app)
            };
            if !parakeet_ready(&session.app, model, give_up) {
                return skip("model_not_loaded");
            }
            *vocabulary = parakeet_vocabulary(&session.app, model, session.language.as_deref());
            None
        }
    };
    // `audio[0]` is sample `base` of the take; audio before the committed text is dropped.
    let mut audio: Vec<f32> = Vec::new();
    let mut base = 0usize;
    let mut cutter = PauseSpans::new(PauseSpanConfig::default());
    let mut book = SpanBook::default();
    let mut events = Vec::new();
    let mut stats = Stats::default();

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
                    // After the stop the rest of the take is the tail, unless that
                    // would swallow a forced cut the strategy decodes on its own.
                    if session.stopped.load(Ordering::SeqCst) {
                        if firm {
                            return skip("forced_span_after_stop");
                        }
                        continue;
                    }
                    let stopped = session.stopped.clone();
                    let overflowed = session.overflowed.clone();
                    let app = session.app.clone();
                    let busy = move || {
                        stopped.load(Ordering::SeqCst)
                            || overflowed.load(Ordering::SeqCst)
                            || ENGINE.dictation_pending()
                            || superseded(generation)
                            || stop_begun(&app)
                    };
                    let text = if busy() {
                        None
                    } else {
                        engine_turn(|| true).and_then(|_turn| {
                            decode(
                                &session,
                                &scratch,
                                &audio[start - base..cut - base],
                                prompt(base_prompt.as_deref(), &book).as_deref(),
                                busy,
                                &mut stats,
                            )
                        })
                    };
                    let Some(text) = text else {
                        // The cutter has already moved past a forced cut, so a span
                        // after it would outgrow the limit being measured.
                        if firm {
                            return skip("forced_span_not_decoded");
                        }
                        stats.skipped += 1;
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
    if dropped_frames > 0 {
        return skip("tap_dropped_frames");
    }
    match resampler.take().map(StreamingResampler::finish) {
        Some(Ok(rest)) => audio.extend_from_slice(&rest),
        Some(Err(_)) => return skip("resampler"),
        None => {}
    }
    let audio_ms = (base + audio.len()) * 1000 / SAMPLE_RATE;
    let Some(batch) = wait_for_final(&finals, generation) else {
        return;
    };
    // The tail waits until the take's result has been delivered.
    let delivering = Instant::now();
    while matches!(
        session.app.state::<AppState>().get_current_state(),
        RecordingState::Stopping | RecordingState::Transcribing
    ) {
        if superseded(generation) || delivering.elapsed() > ENGINE_WAIT {
            return skip("not_delivered");
        }
        thread::sleep(POLL);
    }
    let app = session.app.clone();
    let cancelled = move || app.state::<AppState>().is_take_cancelled(generation);
    if cancelled() {
        return skip("cancelled");
    }
    let waiting = Instant::now();
    let Some(turn) = engine_turn(|| superseded(generation) || waiting.elapsed() > ENGINE_WAIT)
    else {
        return skip("engine_busy");
    };
    let busy = move || ENGINE.dictation_pending() || superseded(generation) || cancelled();
    let tail_started = Instant::now();
    let tail_audio_ms = audio.len() * 1000 / SAMPLE_RATE;
    let tail = if audio.is_empty() {
        Some(String::new())
    } else {
        decode(
            &session,
            &scratch,
            &audio,
            prompt(base_prompt.as_deref(), &book).as_deref(),
            busy,
            &mut stats,
        )
    };
    drop(turn);
    let Some(tail) = tail else {
        return skip("tail_gave_way");
    };
    let tail_ms = tail_started.elapsed().as_millis() as u64;
    let (edits, batch_words) = word_edits(&batch.raw_text, &book.text_with(&tail));
    log::info!(
        "spans_shadow: engine={} audio_ms={audio_ms} committed_spans={} decodes={} skipped={} decode_ms={} decode_max_ms={} tail_audio_ms={tail_audio_ms} tail_ms={tail_ms} batch_ms={} batch_words={batch_words} word_edits={edits}",
        session.backend.label(),
        book.committed.len(),
        stats.decodes,
        stats.skipped,
        stats.decode_ms,
        stats.decode_max_ms,
        batch.batch_ms,
    );
}

/// Whether the take's stop has begun: from then on no span is sent.
fn stop_begun(app: &AppHandle) -> bool {
    matches!(
        app.state::<AppState>().get_current_state(),
        RecordingState::Stopping | RecordingState::Transcribing
    )
}

/// Whether the sidecar already holds `model`. Asked once per take, as a background
/// window; the shadow never loads a model.
fn parakeet_ready(app: &AppHandle, model: &str, give_up: impl Fn() -> bool) -> bool {
    let manager = app.state::<ParakeetManager>();
    let Some(definition) = manager.get_model_definition(model) else {
        return false;
    };
    let Some(_turn) = engine_turn(give_up) else {
        return false;
    };
    matches!(
        tauri::async_runtime::block_on(manager.status(app)),
        Ok(ParakeetResponse::Status { loaded_model: Some(loaded), .. })
            if loaded.starts_with(definition.id)
    )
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

fn wait_for_final(finals: &mpsc::Receiver<Final>, generation: u64) -> Option<Final> {
    let waiting = Instant::now();
    while waiting.elapsed() < FINAL_WAIT {
        match finals.recv_timeout(Duration::from_secs(1)) {
            Ok(batch) => return Some(batch),
            Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            Err(mpsc::RecvTimeoutError::Timeout) if superseded(generation) => return None,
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

/// Decodes 16 kHz mono `samples` the way the batch pass decodes a take: the same
/// normalization, transcriber call and prompt. `None` when the model is gone, the
/// app is quitting, `cancel` stopped it, or the decode failed.
fn decode(
    session: &Session,
    scratch: &Path,
    samples: &[f32],
    prompt: Option<&str>,
    cancel: impl Fn() -> bool + Clone + Send + 'static,
    stats: &mut Stats,
) -> Option<String> {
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
    let padding = MIN_DECODE_SAMPLES.saturating_sub(samples.len());
    for sample in samples
        .iter()
        .copied()
        .chain(std::iter::repeat_n(0.0, padding))
    {
        writer
            .write_sample((sample * 32767.0).clamp(-32768.0, 32767.0) as i16)
            .ok()?;
    }
    writer.finalize().ok()?;
    let normalized =
        crate::audio::normalizer::normalize_to_whisper_wav(file.path(), scratch).ok()?;
    let started = Instant::now();
    let text = match &session.backend {
        Backend::Whisper(model) => decode_whisper(
            model,
            &normalized,
            session.language.as_deref(),
            prompt,
            cancel,
        ),
        Backend::Parakeet { model, vocabulary } => decode_parakeet(
            &session.app,
            model,
            &normalized,
            session.language.clone(),
            vocabulary,
        ),
    };
    let _ = std::fs::remove_file(&normalized);
    let elapsed = started.elapsed().as_millis() as u64;
    stats.decodes += 1;
    stats.decode_ms += elapsed;
    stats.decode_max_ms = stats.decode_max_ms.max(elapsed);
    text
}

fn decode_whisper(
    model: &Weak<Transcriber>,
    path: &Path,
    language: Option<&str>,
    prompt: Option<&str>,
    cancel: impl Fn() -> bool + Clone + Send + 'static,
) -> Option<String> {
    // Declared first so it is released last, after the model reference below.
    let _lease = vad_shadow::native_lease()?;
    let transcriber = model.upgrade()?;
    transcriber
        .transcribe_with_metadata_with_prompt(path, language, false, prompt, None, cancel)
        .ok()
        .map(|output| output.raw_text)
}

/// Runs to its end once sent: the sidecar's cancel stops the whole process, so
/// callers send a span only while no dictation holds or waits for the engine.
fn decode_parakeet(
    app: &AppHandle,
    model: &str,
    path: &Path,
    language: Option<String>,
    vocabulary: &[ParakeetVocabularyTerm],
) -> Option<String> {
    let manager = app.state::<ParakeetManager>();
    let response = tauri::async_runtime::block_on(manager.transcribe_with_custom_vocabulary(
        app,
        model,
        path.to_path_buf(),
        ParakeetTranscriptionOptions {
            language,
            translate: false,
            custom_vocabulary: vocabulary.to_vec(),
            cancel_flag: None,
        },
    ));
    match response {
        Ok(ParakeetResponse::Transcription { text, .. }) => Some(text),
        _ => None,
    }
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

    #[test]
    fn word_edits_ignore_case_and_punctuation() {
        assert_eq!(word_edits("Hello, world.", "hello world"), (0, 2));
        assert_eq!(word_edits("the cat sat", "the cat sat down"), (1, 3));
        assert_eq!(word_edits("the cat sat", "a cat"), (2, 3));
        assert_eq!(word_edits("", "words"), (1, 0));
    }
}
