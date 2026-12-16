use crate::audio::{
    normalizer::{read_pre_gain_pcm, whisper_gain},
    resampler::StreamingResampler,
    stream_tap::{StreamTapFinal, StreamTapSink, StreamTapSinkFactory},
    vad_shadow,
};
use crate::recording::{queue::with_record, take};
use crate::transcription::{
    engine_priority::{EngineUse, ENGINE},
    engines::ActiveEngineSelection,
    request::{CancellationToken, QueueWait, TranscriptionRequest},
    TranscriptionJob, TranscriptionResult, TranscriptionSegment, TranscriptionSource,
    TranscriptionTask,
};
use crate::AppState;
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
        mpsc, Arc, OnceLock, Weak,
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager, Runtime};
use tauri_plugin_store::StoreExt;
use tokio::sync::{oneshot, Mutex as AsyncMutex, RwLock as AsyncRwLock};

use super::{cache::TranscriberCache, manager::WhisperManager, transcriber::Transcriber};

pub(super) mod native;
mod overlap;
#[cfg(test)]
mod tests;

pub(crate) const STORE_FLAG: &str = "eager_final";
pub(crate) const OVERLAP_FLAG: &str = "overlap_final";
const TURBO: &str = "large-v3-turbo";
/// Overlap on Whisper stays off. whisper.cpp checks the abort callback on Metal
/// only between its encoder and decoder graphs, so a discarded Turbo speculation
/// kept the engine 450–540 ms after abort-to-release (bound: 150 ms), while an
/// accepted take gains about 189 ms.
const WHISPER_OVERLAP_SUPPORTED: bool = false;
const PARAKEET: &str = "parakeet";
/// The Parakeet models the overlap speculates for, on the Mac's sidecar.
const PARAKEET_OVERLAP_MODELS: [&str; 2] = ["parakeet-tdt-0.6b-v3", "parakeet-ultra"];
const EAGER_WAIT: Duration = Duration::from_secs(3);
const TICK: Duration = Duration::from_millis(20);
const FEED_SECONDS: usize = 30;
const CHUNK_FRAMES: usize = 2048;
const MAX_CAPTURE_RATE: u32 = 48_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
enum Reason {
    None,
    NoModel,
    InputFormat,
    TapGap,
    Short,
    Cancelled,
    Timeout,
    Native,
    Mismatch,
    NoEarly,
    Stale,
    TailSpeech,
    TailUnknown,
    Long,
    Busy,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Eager,
    Overlap,
}

#[derive(PartialEq, Eq)]
struct Key {
    mode: Mode,
    model: PathBuf,
    speed: bool,
    language: &'static str,
    prompt: String,
    sidecar: Option<SidecarKey>,
}

/// What a Parakeet speculation sent the sidecar besides the audio.
#[derive(Clone, PartialEq, Eq)]
struct SidecarKey {
    model: String,
    language: Option<String>,
    vocabulary: Vec<crate::parakeet::messages::ParakeetVocabularyTerm>,
}

impl SidecarKey {
    fn new<R: Runtime>(
        app: &AppHandle<R>,
        model: &str,
        language: Option<String>,
        generation: Option<u64>,
    ) -> Self {
        let vocabulary = crate::writing::parakeet_vocabulary_for_request(
            app,
            model,
            language.as_deref(),
            None,
            generation,
        );
        Self {
            model: model.to_owned(),
            language,
            vocabulary,
        }
    }
}

struct Output {
    pieces: Vec<native::Segment>,
    samples: usize,
    tail: Duration,
    cut: Option<usize>,
    sidecar: Option<overlap::Transcript>,
}

const STAGES: [&str; 7] = [
    "decode", "wav_wait", "read", "hash", "gain", "turn", "repair",
];
const NOT_REACHED: u32 = u32::MAX;

struct Stages([AtomicU32; STAGES.len()]);

impl Default for Stages {
    fn default() -> Self {
        Self(std::array::from_fn(|_| AtomicU32::new(NOT_REACHED)))
    }
}

impl Stages {
    fn set(&self, stage: usize, took: Duration) {
        let ms = u32::try_from(took.as_millis()).unwrap_or(NOT_REACHED - 1);
        self.0[stage].store(ms, Ordering::Relaxed);
    }

    fn read(&self) -> [u32; STAGES.len()] {
        self.0.each_ref().map(|stage| stage.load(Ordering::Relaxed))
    }
}

struct Pending {
    stop: Arc<Signals>,
    result: Option<oneshot::Receiver<Result<Output, Reason>>>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.stop.abort.store(true, Ordering::Release);
    }
}

pub(crate) struct Take {
    key: Option<Key>,
    pending: Option<Pending>,
    released: Option<Instant>,
    tail: Duration,
    stages: [u32; STAGES.len()],
    windows: u32,
    reason: Reason,
    attempted: bool,
    mode: Mode,
    raw: PathBuf,
    post_roll_speech: Option<bool>,
}

impl Default for Take {
    fn default() -> Self {
        Self {
            key: None,
            pending: None,
            released: None,
            tail: Duration::ZERO,
            stages: [NOT_REACHED; STAGES.len()],
            windows: 0,
            reason: Reason::NoModel,
            attempted: false,
            mode: Mode::Eager,
            raw: PathBuf::new(),
            post_roll_speech: None,
        }
    }
}

#[derive(Default)]
struct Signals {
    abort: AtomicBool,
    eof: AtomicBool,
    wav_ready: AtomicBool,
    dropped: AtomicBool,
    queued: AtomicUsize,
    admitted: AtomicU32,
    windows: AtomicU32,
    rate: AtomicU32,
    delivered: AtomicUsize,
    release: OnceLock<usize>,
    prefix: OnceLock<overlap::Prefix>,
    stages: Stages,
}

fn eligible(flag: bool, model: &str) -> bool {
    flag && model == TURBO
}

fn mode(eager: bool, overlap: bool, engine: &str, model: &str) -> Option<Mode> {
    let overlap = overlap
        && match engine {
            PARAKEET => PARAKEET_OVERLAP_MODELS.contains(&model),
            "whisper" => WHISPER_OVERLAP_SUPPORTED,
            _ => false,
        };
    if overlap {
        Some(Mode::Overlap)
    } else {
        eligible(eager && engine != PARAKEET, model).then_some(Mode::Eager)
    }
}

fn use_window_local(samples: usize) -> bool {
    samples > native::WINDOW + native::LOOKAHEAD
}

fn language(lang: Option<&str>) -> &'static str {
    super::languages::validate_language(lang.filter(|lang| *lang != "auto"))
}

pub(crate) fn sink_factory<R: Runtime>(
    app: &AppHandle<R>,
    (eager, overlap): (bool, bool),
    (engine, model): (&str, &str),
    (speech_language, requested): (&str, &str),
    generation: u64,
    raw: &Path,
    compile_prompt: impl Fn(Option<&str>) -> Option<String> + Send + Sync + 'static,
) -> Option<StreamTapSinkFactory> {
    let mode = mode(eager, overlap, engine, model)?;
    let model_name = match mode {
        Mode::Eager => TURBO.to_owned(),
        Mode::Overlap => model.to_owned(),
    };
    if !crate::recording::queue::desktop_dictation(generation)
        || with_record(generation, |r| {
            r.eager_final = Some(Take {
                mode,
                raw: raw.to_owned(),
                ..Take::default()
            });
        })
        .is_none()
    {
        return None;
    }
    let app = app.clone();
    let raw = raw.to_owned();
    let spoken = Some(speech_language.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let language = language(spoken.as_deref());
    let speech_language = speech_language.to_owned();
    let requested = requested.to_owned();
    let overlap_sidecar = mode == Mode::Overlap && engine == PARAKEET;
    // Compile the scoped prompt inside the stream-tap worker closure rather than
    // synchronously on the hotkey start path so the start-app hint has settled.
    Some(Arc::new(move |rate, channels| {
        let sidecar = overlap_sidecar.then(|| {
            let sidecar_language = (!speech_language.is_empty()).then(|| {
                crate::commands::speech_language::resolve_for_source(
                    &app,
                    PARAKEET,
                    &model_name,
                    &requested,
                )
                .used()
                .unwrap_or(requested.as_str())
                .to_owned()
            });
            SidecarKey::new(&app, &model_name, sidecar_language, Some(generation))
        });
        let prompt = if sidecar.is_some() {
            String::new()
        } else {
            compile_prompt(spoken.as_deref()).unwrap_or_default()
        };
        if prompt.contains('\0') {
            return None;
        }
        let route = (mode, model_name.as_str(), sidecar.as_ref());
        attach(
            &app, generation, &raw, rate, channels, route, language, &prompt,
        )
        .map(|sink| Box::new(sink) as Box<dyn StreamTapSink>)
    }))
}

/// One plain sidecar transcribe, sent only when the sidecar is idle and holds
/// the model, so it never queues, spawns a child or loads a model.
fn sidecar_decode<R: Runtime>(app: &AppHandle<R>, key: &SidecarKey) -> overlap::SidecarDecode {
    let app = app.clone();
    let key = key.clone();

    Arc::new(move |path, proceed| {
        let manager = app.state::<crate::parakeet::manager::ParakeetManager>();
        match tauri::async_runtime::block_on(manager.transcribe_if_idle(
            &key.model,
            path,
            key.language.clone(),
            key.vocabulary.clone(),
            proceed,
        )) {
            Ok(Some(response)) => Ok(response),
            Ok(None) => Err(Reason::Busy),
            Err(_) => Err(Reason::Native),
        }
    })
}

fn supported_capture(rate: u32, channels: u16) -> bool {
    channels == 1 && matches!(rate, 16_000 | 44_100 | MAX_CAPTURE_RATE)
}

#[allow(clippy::too_many_arguments)]
fn attach<R: Runtime>(
    app: &AppHandle<R>,
    generation: u64,
    raw: &Path,
    rate: u32,
    channels: u16,
    (mode, model_name, sidecar): (Mode, &str, Option<&SidecarKey>),
    language: &'static str,
    prompt: &str,
) -> Option<Sink> {
    if !supported_capture(rate, channels) {
        with_record(generation, |r| {
            if let Some(t) = &mut r.eager_final {
                t.reason = Reason::InputFormat;
            }
        });
        return None;
    }
    let key = |model, speed| Key {
        mode,
        model,
        speed,
        language,
        prompt: prompt.to_owned(),
        sidecar: sidecar.cloned(),
    };
    let worker = |model, decode| Worker {
        mode,
        cancellation: app.state::<AppState>().cancellation_for(generation),
        generation,
        raw: raw.to_owned(),
        rate,
        language,
        prompt: prompt.to_owned(),
        model,
        sidecar: decode,
        gpu: true,
    };
    if let Some(sidecar) = sidecar {
        let decode = sidecar_decode(app, sidecar);
        return start(
            generation,
            worker(Weak::new(), Some(decode)),
            key(PathBuf::new(), false),
        );
    }
    let path = app
        .state::<AsyncRwLock<WhisperManager>>()
        .try_read()
        .ok()?
        .get_model_path(model_name)?;
    let speed = crate::commands::settings::read_whisper_speed_mode(app);
    let cache = app.state::<AsyncMutex<TranscriberCache>>();
    let model = cache.try_lock().ok()?.get_loaded(&path, speed)?;
    start_on_metal(
        generation,
        worker(Arc::downgrade(&model), None),
        &model,
        key(path, speed),
    )
}

fn start_on_metal(generation: u64, worker: Worker, model: &Transcriber, key: Key) -> Option<Sink> {
    if model.backend() != "metal" {
        return None;
    }
    start(generation, worker, key)
}

fn start(generation: u64, worker: Worker, key: Key) -> Option<Sink> {
    let (sink, pending) = worker.start()?;
    with_record(generation, |r| {
        let t = r.eager_final.as_mut()?;
        t.key = Some(key);
        t.pending = Some(pending);
        Some(())
    })
    .flatten()?;
    Some(sink)
}

struct Sink {
    send: mpsc::Sender<Vec<i16>>,
    signals: Arc<Signals>,
    budget: usize,
    finalised: bool,
}

impl StreamTapSink for Sink {
    fn send_frame(&mut self, samples: &[i16]) {
        self.signals
            .delivered
            .fetch_add(samples.len(), Ordering::Release);
        if self.signals.abort.load(Ordering::Acquire)
            || self.signals.dropped.load(Ordering::Acquire)
        {
            return;
        }
        for chunk in samples.chunks(CHUNK_FRAMES) {
            let queued = self.signals.queued.fetch_add(chunk.len(), Ordering::AcqRel);
            if queued + chunk.len() > self.budget {
                self.signals.dropped.store(true, Ordering::Release);
                break;
            }
            if self.send.send(chunk.to_vec()).is_err() {
                break;
            }
        }
    }

    fn finalize(&mut self, dropped: u64) -> Option<StreamTapFinal> {
        self.finalised = true;
        if dropped != 0 {
            self.signals.dropped.store(true, Ordering::Release);
        }
        self.signals.eof.store(true, Ordering::Release);
        None
    }

    fn cancel(&mut self) {
        self.signals.abort.store(true, Ordering::Release);
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        if !self.finalised {
            self.cancel();
        }
    }
}

struct Worker {
    mode: Mode,
    cancellation: CancellationToken,
    generation: u64,
    raw: PathBuf,
    rate: u32,
    language: &'static str,
    prompt: String,
    model: Weak<Transcriber>,
    sidecar: Option<overlap::SidecarDecode>,
    gpu: bool,
}

impl Worker {
    fn start(self) -> Option<(Sink, Pending)> {
        let (send, receive) = mpsc::channel();
        let budget = self.rate as usize * FEED_SECONDS;
        let (done, result) = oneshot::channel();
        let signals = Arc::new(Signals::default());
        signals.rate.store(self.rate, Ordering::Release);
        let control = signals.clone();
        std::thread::Builder::new()
            .name("whisper-eager-final".into())
            .spawn(move || {
                let _ = done.send(self.run(receive, &control));
            })
            .ok()?;
        Some((
            Sink {
                send,
                signals: signals.clone(),
                budget,
                finalised: false,
            },
            Pending {
                stop: signals,
                result: Some(result),
            },
        ))
    }

    fn run(self, rx: mpsc::Receiver<Vec<i16>>, signals: &Arc<Signals>) -> Result<Output, Reason> {
        let stopped = {
            let signals = signals.clone();
            let cancellation = self.cancellation.clone();
            let generation = self.generation;
            move || {
                signals.abort.load(Ordering::Acquire)
                    || cancellation.is_cancelled()
                    || take::abandoned(generation)
                    || vad_shadow::native_stopping()
            }
        };
        let result = match self.mode {
            Mode::Eager => self.decode(&rx, signals, &stopped),
            Mode::Overlap => self.overlap(rx, signals, stopped.clone()),
        };
        result.map_err(|reason| {
            if signals.dropped.load(Ordering::Acquire) {
                Reason::TapGap
            } else if reason == Reason::Native && stopped() {
                Reason::Cancelled
            } else {
                reason
            }
        })
    }

    fn decode(
        &self,
        rx: &mpsc::Receiver<Vec<i16>>,
        signals: &Signals,
        stopped: &impl Fn() -> bool,
    ) -> Result<Output, Reason> {
        let cancelled = || stopped() || signals.dropped.load(Ordering::Acquire);
        let mut pcm = Pcm::new(self.rate)?;
        pcm.fill(
            rx,
            signals,
            native::WINDOW + native::LOOKAHEAD + 1,
            &cancelled,
        )?;
        if !use_window_local(pcm.total) {
            return Err(Reason::Short);
        }
        let _exit = vad_shadow::admit_native().ok_or(Reason::Cancelled)?;
        let model = self.model.upgrade().ok_or(Reason::NoModel)?;
        let ctx = model.eager_context();
        let mut turn = Some(engine_turn(&cancelled)?);
        let mut model_lease = Some(model.eager_model.eager());
        if cancelled() {
            return Err(Reason::Cancelled);
        }
        let mut state = ctx.create_state().map_err(|_| Reason::Native)?;
        let parameters = native::params(self.language);
        let prompt = std::ffi::CString::new(self.prompt.as_str()).map_err(|_| Reason::Mismatch)?;
        let mut terminal = None;
        let mut failure = Reason::Native;
        let mut early = false;
        let mut source = |first, need, previous| {
            if early {
                signals.windows.fetch_add(1, Ordering::Relaxed);
            }
            early = false;
            drop(model_lease.take());
            drop(turn.take());
            let window = pcm
                .recycle(previous, first)
                .and_then(|()| pcm.fill(rx, signals, need, &cancelled))
                .and_then(|()| pcm.window(first, need));
            let win = match window {
                Ok(w) => w,
                Err(e) => {
                    failure = e;
                    return None;
                }
            };
            let engine = match engine_turn(&cancelled) {
                Ok(lease) => lease,
                Err(e) => {
                    failure = e;
                    return None;
                }
            };
            model_lease = Some(model.eager_model.eager());
            turn = Some(engine);
            if win.eof {
                terminal.get_or_insert_with(Instant::now);
            }
            early = !signals.eof.load(Ordering::Acquire) && !win.eof;
            if early {
                signals.admitted.fetch_add(1, Ordering::Relaxed);
            }
            (!cancelled()).then_some(win)
        };
        let decode = native::run(
            &mut state,
            parameters.clone(),
            &mut source,
            &cancelled,
            &prompt,
            self.gpu,
        );
        let mut pieces = native::segments(&state, false);
        if turn.is_none() {
            turn = Some(cleanup_turn());
            model_lease = Some(model.eager_model.eager());
        }
        drop(state);
        drop(model_lease.take());
        drop(turn.take());
        decode.map_err(|()| failure)?;
        if cancelled() {
            return Err(Reason::Cancelled);
        }
        let tail = terminal.ok_or(Reason::Native)?;
        signals.stages.set(0, tail.elapsed());
        let mut mark = Instant::now();
        let mut next = 1;
        let mut lap = || {
            signals
                .stages
                .set(next, std::mem::replace(&mut mark, Instant::now()).elapsed());
            next += 1;
        };
        while !signals.wav_ready.load(Ordering::Acquire) {
            if cancelled() {
                return Err(Reason::Cancelled);
            }
            std::thread::sleep(TICK);
        }
        lap();
        let mut wav = read_pre_gain_pcm(&self.raw).map_err(|_| Reason::Mismatch)?;
        lap();
        if !pcm.matches(&wav) {
            return Err(Reason::Mismatch);
        }
        lap();
        let gain = whisper_gain(&wav);
        for sample in &mut wav {
            *sample = (*sample * gain).clamp(-1.0, 1.0);
        }
        lap();
        let _turn = engine_turn(&cancelled)?;
        let _model = model.eager_model.eager();
        lap();
        native::repair(
            ctx,
            parameters,
            &wav,
            &mut pieces,
            &cancelled,
            &prompt,
            self.gpu,
        )
        .map_err(|_| Reason::Native)?;
        lap();
        if pieces.is_empty() || cancelled() {
            return Err(Reason::Native);
        }
        Ok(Output {
            pieces,
            samples: pcm.total,
            tail: tail.elapsed(),
            cut: None,
            sidecar: None,
        })
    }
}

fn engine_turn(
    cancelled: &impl Fn() -> bool,
) -> Result<crate::transcription::engine_priority::EngineTurn<'static>, Reason> {
    if cancelled() {
        return Err(Reason::Cancelled);
    }
    let turn = tauri::async_runtime::block_on(ENGINE.acquire(EngineUse::UploadWindow, cancelled))
        .ok_or(Reason::Cancelled)?;
    if cancelled() {
        return Err(Reason::Cancelled);
    }
    Ok(turn)
}

fn cleanup_turn() -> crate::transcription::engine_priority::EngineTurn<'static> {
    ENGINE.acquire_blocking(EngineUse::UploadWindow)
}

struct Pcm {
    resampler: Option<StreamingResampler>,
    buffer: Vec<f32>,
    base: usize,
    total: usize,
    retain_from: usize,
    eof: bool,
    hash: Sha256,
}

impl Pcm {
    fn new(rate: u32) -> Result<Self, Reason> {
        let resampler = (rate != 16_000)
            .then(|| StreamingResampler::new(rate as usize))
            .transpose()
            .map_err(|_| Reason::InputFormat)?;
        Ok(Self {
            resampler,
            buffer: Vec::with_capacity(
                native::WINDOW + native::LOOKAHEAD + native::HISTORY + CHUNK_FRAMES,
            ),
            base: 0,
            total: 0,
            retain_from: 0,
            eof: false,
            hash: Sha256::new(),
        })
    }

    fn extend(&mut self, data: &[f32]) {
        update_hash(&mut self.hash, data);
        let skip = self.retain_from.saturating_sub(self.total).min(data.len());
        self.total += data.len();
        self.base += skip;
        self.buffer.extend_from_slice(&data[skip..]);
    }

    fn push(&mut self, samples: &[i16]) -> Result<(), Reason> {
        let mono: Vec<_> = samples
            .iter()
            .map(|&s| f32::from(s) / f32::from(i16::MAX))
            .collect();
        if let Some(resampler) = self.resampler.as_mut() {
            let output = resampler.push(&mono).map_err(|_| Reason::InputFormat)?;
            self.extend(&output);
        } else {
            self.extend(&mono);
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), Reason> {
        if let Some(resampler) = self.resampler.take() {
            self.extend(&resampler.finish().map_err(|_| Reason::InputFormat)?);
        }
        self.eof = true;
        Ok(())
    }

    fn fill(
        &mut self,
        rx: &mpsc::Receiver<Vec<i16>>,
        signals: &Signals,
        need: usize,
        cancelled: &impl Fn() -> bool,
    ) -> Result<(), Reason> {
        if self.eof {
            return Ok(());
        }
        while self.total < need || signals.eof.load(Ordering::Acquire) {
            if signals.dropped.load(Ordering::Acquire) {
                return Err(Reason::TapGap);
            }
            if cancelled() {
                return Err(Reason::Cancelled);
            }
            let msg = if signals.eof.load(Ordering::Acquire) {
                match rx.try_recv() {
                    Ok(v) => Ok(v),
                    Err(_) => return self.flush(),
                }
            } else {
                rx.recv_timeout(TICK)
            };
            match msg {
                Ok(v) => {
                    signals.queued.fetch_sub(v.len(), Ordering::AcqRel);
                    self.push(&v)?
                }
                Err(mpsc::RecvTimeoutError::Disconnected)
                    if signals.eof.load(Ordering::Acquire) =>
                {
                    return self.flush()
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(Reason::TapGap),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
            }
        }
        Ok(())
    }

    fn recycle(&mut self, previous: Option<native::Window>, first: usize) -> Result<(), Reason> {
        if let Some(mut previous) = previous {
            previous.samples.append(&mut previous.lookahead);
            self.buffer = previous.samples;
        }
        let start = first
            .min(self.total)
            .checked_sub(self.base)
            .ok_or(Reason::Native)?;
        self.buffer.drain(..start);
        self.base += start;
        self.retain_from = first;
        Ok(())
    }

    fn window(&mut self, first: usize, need: usize) -> Result<native::Window, Reason> {
        let available = self.total.min(need);
        let end = available.checked_sub(self.base).ok_or(Reason::Native)?;
        debug_assert!(need - first <= native::WINDOW + native::LOOKAHEAD + native::HISTORY);
        if end > self.buffer.len() {
            return Err(Reason::Native);
        }
        let lookahead = self.buffer.split_off(end);
        Ok(native::Window {
            samples: std::mem::take(&mut self.buffer),
            available,
            eof: self.eof,
            lookahead,
        })
    }

    fn matches(&self, wav: &[f32]) -> bool {
        let mut digest = Sha256::new();
        update_hash(&mut digest, wav);
        self.eof && wav.len() == self.total && digest.finalize() == self.hash.clone().finalize()
    }
}

fn update_hash(hash: &mut Sha256, data: &[f32]) {
    for chunk in data.chunks(256) {
        let mut bytes = [0; 1024];
        for (src, dst) in chunk.iter().zip(bytes.chunks_exact_mut(4)) {
            dst.copy_from_slice(&src.to_le_bytes());
        }
        hash.update(&bytes[..chunk.len() * 4]);
    }
}

pub(crate) fn retains_capture(generation: u64) -> bool {
    with_record(generation, |r| {
        r.eager_final.as_ref().is_some_and(|t| t.pending.is_some())
    })
    .unwrap_or(false)
}

/// The release mark: the user let go and the stop is about to be called. Read-only
/// on the recorder side; it records how many frames the tap had delivered.
pub(crate) fn release_mark(generation: u64) {
    with_record(generation, |r| {
        if let Some(p) = r.eager_final.as_ref().and_then(|t| t.pending.as_ref()) {
            let _ = p.stop.release.set(p.stop.delivered.load(Ordering::Acquire));
        }
    });
}

/// The recorder's own post-roll speech verdict, after its stop returned.
pub(crate) fn post_roll(generation: u64, speech: Option<bool>) {
    with_record(generation, |r| {
        if let Some(t) = &mut r.eager_final {
            t.post_roll_speech = speech;
        }
    });
}

pub(crate) fn released(generation: u64, requested: Instant) {
    with_record(generation, |r| {
        if let Some(t) = &mut r.eager_final {
            t.released = Some(requested);
            if let Some(p) = &t.pending {
                p.stop.wav_ready.store(true, Ordering::Release);
            }
        }
    });
}

async fn wait_with_budget(pending: &mut Pending, budget: Duration) -> Result<Output, Reason> {
    let result = pending.result.take().ok_or(Reason::Native)?;
    tokio::time::timeout(budget, result)
        .await
        .map_err(|_| Reason::Timeout)?
        .map_err(|_| Reason::Native)?
}

async fn settle(
    pending: &mut Pending,
    matching: bool,
    cancelled: impl Fn() -> bool,
    budget: Duration,
) -> Result<Output, Reason> {
    if !matching {
        return Err(Reason::Mismatch);
    }
    if cancelled() {
        return Err(Reason::Cancelled);
    }
    if pending.stop.admitted.load(Ordering::Relaxed) == 0 {
        let reported = pending.result.as_mut().and_then(|r| r.try_recv().ok());
        return Err(match reported {
            Some(Err(reason)) => reason,
            _ => Reason::Short,
        });
    }
    let result = wait_with_budget(pending, budget).await;
    if cancelled() {
        Err(Reason::Cancelled)
    } else {
        result
    }
}

pub(crate) async fn finish<R: Runtime>(
    app: &AppHandle<R>,
    request: &TranscriptionRequest,
    active: &ActiveEngineSelection,
    job: &TranscriptionJob,
) -> Option<TranscriptionResult> {
    if request.source != TranscriptionSource::DesktopRecording {
        return None;
    }
    let QueueWait::Take(generation) = request.queue_wait else {
        return None;
    };
    let pending = with_record(generation, |r| {
        let t = r.eager_final.as_mut()?;
        if t.attempted {
            return None;
        }
        t.attempted = true;
        Some((
            t.key.take(),
            t.pending.take(),
            std::mem::take(&mut t.raw),
            t.post_roll_speech,
        ))
    })
    .flatten()?;
    let (Some(key), Some(mut pending), raw, post_roll_speech) = pending else {
        return None;
    };
    let lang = language(request.spoken_language.as_deref());
    let flag = match key.mode {
        Mode::Eager => STORE_FLAG,
        Mode::Overlap => OVERLAP_FLAG,
    };
    let enabled = app
        .store("settings")
        .ok()
        .and_then(|store| store.get(flag))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let matching = enabled
        && request.task == TranscriptionTask::Transcribe
        && match (&key.sidecar, active) {
            (Some(sidecar), ActiveEngineSelection::Parakeet { model_name }) => {
                sidecar.model == *model_name
                    && sidecar.language == request.spoken_language
                    && sidecar.vocabulary
                        == crate::transcription::executor::parakeet_options(
                            app, model_name, request, false, None,
                        )
                        .custom_vocabulary
            }
            (
                None,
                ActiveEngineSelection::Whisper {
                    model_name,
                    model_path,
                },
            ) => {
                (key.mode == Mode::Overlap || model_name == TURBO)
                    && key.model == *model_path
                    && request.audio_ctx.is_none()
                    && key.speed
                        == request.speed_mode_override.unwrap_or_else(|| {
                            crate::commands::settings::read_whisper_speed_mode(app)
                        })
                    && key.language == lang
                    && key.prompt == request.initial_prompt.as_deref().unwrap_or_default()
            }
            _ => false,
        };
    let output = match key.mode {
        Mode::Eager => {
            settle(
                &mut pending,
                matching,
                || request.cancellation.is_cancelled() || take::abandoned(generation),
                EAGER_WAIT,
            )
            .await
        }
        Mode::Overlap => {
            let stopped = || {
                if request.cancellation.is_cancelled() {
                    Some(Reason::Cancelled)
                } else {
                    take::abandoned(generation).then_some(Reason::Stale)
                }
            };
            let budget =
                crate::transcription::executor::watchdog_budget_for(&raw, &request.timeout);
            let checks = overlap::Checks {
                raw,
                post_roll_speech,
                silero: overlap::silero,
            };
            overlap::settle(&mut pending, matching, stopped, checks, budget).await
        }
    };
    let windows = pending.stop.windows.load(Ordering::Relaxed);
    let stages = pending.stop.stages.read();
    drop(pending);
    with_record(generation, |r| {
        if let Some(t) = r.eager_final.as_mut() {
            t.windows = windows;
            t.stages = stages;
            match &output {
                Ok(o) => {
                    t.reason = Reason::None;
                    t.tail = o.tail;
                }
                Err(e) => t.reason = *e,
            }
        }
    });
    let mut output = output.ok()?;
    if let Some(t) = output.sidecar.take() {
        return Some(crate::transcription::executor::parakeet_transcription(
            job, t.text, t.segments, t.language, t.audio_ms,
        ));
    }
    super::transcriber::record_attempt_backend("metal");
    let (text, segments) = delivered(&output, lang);
    let mut result = TranscriptionResult::new(job, text)
        .with_transcript_language(Some(lang.into()))
        .with_segments(segments)
        .with_audio_duration_ms(Some(output.samples as u64 / 16))
        .with_processing_duration_ms(Some(output.tail.as_millis() as u64));
    result.whisper_style_hint_sent = key.prompt.starts_with(crate::writing::WHISPER_STYLE_HINT);
    Some(result)
}

fn delivered(output: &Output, lang: &str) -> (String, Vec<TranscriptionSegment>) {
    let segments = output
        .pieces
        .iter()
        .map(|native::Segment(text, start, end)| TranscriptionSegment {
            text: text.clone(),
            start_ms: u64::try_from(*start).ok().map(|x| x * 10),
            end_ms: u64::try_from(*end).ok().map(|x| x * 10),
            speaker_id: None,
        })
        .collect();
    (join(&output.pieces, lang), segments)
}

fn join(pieces: &[native::Segment], language: &str) -> String {
    let joined = pieces
        .iter()
        .map(|native::Segment(text, ..)| text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    transcript_text::normalize_transcript_spacing_for_language(joined.trim(), Some(language))
        .into_owned()
}

pub(crate) fn pasted(generation: u64) {
    let metrics = with_record(generation, |r| {
        let t = r.eager_final.as_ref()?;
        let released = t.released?;
        let route = match (t.reason, t.mode) {
            (Reason::None, Mode::Eager) => "eager",
            (Reason::None, Mode::Overlap) => "overlap",
            _ => "stock",
        };
        Some((
            route,
            t.windows,
            t.tail.as_millis(),
            released.elapsed().as_millis(),
            t.reason as u8,
            t.stages,
        ))
    })
    .flatten();
    if let Some((route, windows, tail, paste, reason, stages)) = metrics {
        let stages = stage_fields(stages);
        log::info!("eager_final route={route} windows_committed={windows} tail_ms={tail} release_to_paste_ms={paste} fallback_reason={reason} {stages}");
    }
}

fn stage_fields(stages: [u32; STAGES.len()]) -> String {
    STAGES
        .iter()
        .zip(stages)
        .map(|(name, ms)| match ms {
            NOT_REACHED => format!("{name}_ms=na"),
            ms => format!("{name}_ms={ms}"),
        })
        .collect::<Vec<_>>()
        .join(" ")
}
