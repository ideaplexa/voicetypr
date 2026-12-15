//! Hidden, default-off macOS arm64 pilot: Cohere Transcribe 2 Nano on our own
//! Metal runtime, run by the `cohere-worker` child, with the Core ML sidecar as
//! the fallback. Store-owned `labs_own_nano_metal`, no UI. While the pilot
//! serves a model, Core ML is not loaded for it: one model is resident. Any
//! failure before the first token stops the worker, loads Core ML and runs that
//! same take there, and the rest of the session stays on Core ML. A failure
//! after the first token, or a cancel, ends the take with a typed error; a lost
//! or hung worker also retires the pilot. Log lines carry numbers and fixed
//! words only.
#![cfg_attr(
    not(all(target_os = "macos", target_arch = "aarch64")),
    allow(dead_code)
)]

mod worker;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

use sha2::{Digest, Sha256};

use super::error::ParakeetError;
use super::messages::ParakeetResponse;
use worker::{Failure, Worker};

pub(crate) const FLAG: &str = "labs_own_nano_metal";
/// Side-loaded files live in this folder under the Parakeet models root.
pub(crate) const DIRECTORY: &str = "cohere-nano-metal";
const MODELS: [&str; 2] = [
    "cohere-transcribe-2-nano-8bit",
    "cohere-transcribe-2-nano-full",
];
const LANGUAGES: [&str; 14] = [
    "ar", "de", "el", "en", "es", "fr", "it", "ja", "ko", "nl", "pl", "pt", "vi", "zh",
];
const SAMPLE_RATE: u32 = 16_000;
/// The encoder holds 3,501 frames (35 s); longer takes go to Core ML until the
/// runtime can chunk.
pub(crate) const MAX_SAMPLES: usize = 35 * SAMPLE_RATE as usize;
const MIN_SAMPLES: usize = 320;
const WORKER: &str = "cohere-worker";
/// Exit teardown waits this long for a take or load in flight to let go.
const EXIT_WAIT: std::time::Duration = std::time::Duration::from_secs(1);
/// How often admission and load look at the take's cancel and app exit.
const STOP_POLL: std::time::Duration = std::time::Duration::from_millis(5);
/// Worker error codes the log line may carry; anything else logs `unknown`.
const WORKER_CODES: [&str; 6] = [
    "unsupported_language",
    "invalid_audio",
    "input_too_large",
    "memory",
    "decode_failed",
    "decode_limit",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pinned {
    name: &'static str,
    size: u64,
    sha256: &'static str,
}

const MODEL: Pinned = Pinned {
    name: "nano-decoder-q4.gguf",
    size: 798_780_288,
    sha256: "4b66294f4f5fee709151d5f15859972992a3f57a2afbb402f4a0e1ec08b3de6e",
};
const HEAD_WEIGHTS: Pinned = Pinned {
    name: "ctc_head_w_f16_16385x1024.bin",
    size: 33_556_480,
    sha256: "a7d605ca3ae2c9fadf50e92050bdb46a9510bbcf6b029196fb885475f4300f14",
};
const HEAD_BIAS: Pinned = Pinned {
    name: "ctc_head_b_f32_16385.bin",
    size: 65_540,
    sha256: "85196644ffc4724016f2e739504df34eef635beb2077daf200854080dadfe9ab",
};
const PINS: Pins = Pins {
    model: MODEL,
    weights: HEAD_WEIGHTS,
    bias: HEAD_BIAS,
};
/// Hosting waits on MOI-1455; until then the pilot runs only from side-loaded files.
#[allow(dead_code)]
const PUBLISHED: Option<&str> = None;

#[derive(Clone, Copy, Debug)]
struct Pins {
    model: Pinned,
    weights: Pinned,
    bias: Pinned,
}

/// Why a pilot take went to Core ML. Never logged: the log carries counts.
/// `Language`, `Audio` and `TooLong` are routing (a take the worker cannot
/// serve by design); the rest are fallbacks (the worker failed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fallback {
    Language,
    Audio,
    TooLong,
    Package,
    Load,
    Lost,
    Refused,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Route {
    /// Flag off or another model: the existing Core ML path, untouched.
    Off,
    Own(String),
    CoreMl(Fallback),
}

/// The flag applies only to the two Cohere Nano models and needs one supported
/// language; Core ML's automatic language has no counterpart here.
pub(crate) fn route(enabled: bool, model: &str, language: Option<&str>) -> Route {
    if !enabled || !MODELS.contains(&model) {
        return Route::Off;
    }
    let code = language
        .and_then(|l| l.split(['-', '_']).next())
        .map(str::to_ascii_lowercase);
    match code {
        Some(code) if LANGUAGES.contains(&code.as_str()) => Route::Own(code),
        _ => Route::CoreMl(Fallback::Language),
    }
}

/// What a pilot take produced for the caller.
#[derive(Debug)]
pub(crate) enum Attempt {
    /// Not a pilot take: run Core ML exactly as before.
    Off,
    /// The pilot could not start this take before its first token: run Core ML.
    Fallback(#[allow(dead_code, reason = "read by tests; logs carry only a count")] Fallback),
    /// The take ran on our runtime: this is its final outcome.
    Done(Result<ParakeetResponse, ParakeetError>),
}

/// Mono 16 kHz audio as f32, or why it cannot go to the worker.
fn read_audio(path: &Path) -> Result<Vec<f32>, Fallback> {
    let mut reader = hound::WavReader::open(path).map_err(|_| Fallback::Audio)?;
    let spec = reader.spec();
    if spec.channels != 1 || spec.sample_rate != SAMPLE_RATE {
        return Err(Fallback::Audio);
    }
    if reader.duration() as usize > MAX_SAMPLES {
        return Err(Fallback::TooLong);
    }
    let pcm: Vec<f32> = match (spec.sample_format, spec.bits_per_sample) {
        (hound::SampleFormat::Int, 16) => reader
            .samples::<i16>()
            .map(|s| s.map(|v| f32::from(v) / 32_768.0))
            .collect::<Result<_, _>>(),
        (hound::SampleFormat::Float, 32) => reader.samples::<f32>().collect::<Result<_, _>>(),
        _ => return Err(Fallback::Audio),
    }
    .map_err(|_| Fallback::Audio)?;
    if pcm.len() < MIN_SAMPLES || pcm.iter().any(|v| !v.is_finite()) {
        return Err(Fallback::Audio);
    }
    Ok(pcm)
}

fn admitted(path: &Path, pinned: Pinned) -> bool {
    use std::io::Read;
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() != pinned.size {
        return false;
    }
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    let mut length = 0u64;
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                length += n as u64;
                hash.update(&buffer[..n]);
            }
            Err(_) => return false,
        }
    }
    length == pinned.size && format!("{:x}", hash.finalize()) == pinned.sha256
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Package {
    model: PathBuf,
    /// Absent or rejected head: plain greedy N8, same output, no fallback.
    head: Option<(PathBuf, PathBuf)>,
}

/// Exact size and SHA-256 for every file, once per session.
fn admit(directory: &Path, pins: Pins) -> Option<Package> {
    let model = directory.join(pins.model.name);
    if !admitted(&model, pins.model) {
        return None;
    }
    let weights = directory.join(pins.weights.name);
    let bias = directory.join(pins.bias.name);
    let head =
        (admitted(&weights, pins.weights) && admitted(&bias, pins.bias)).then_some((weights, bias));
    Some(Package { model, head })
}

#[derive(Default)]
struct Session {
    package: Option<Option<Package>>,
    worker: Option<Worker>,
    spec: bool,
}

pub(crate) struct NanoMetal {
    directory: PathBuf,
    /// The bundled worker beside the app's executable; never a `$PATH` lookup.
    program: Option<PathBuf>,
    pins: Pins,
    session: tokio::sync::Mutex<Session>,
    exiting: AtomicBool,
    /// Set by the first fallback (or a lost worker): Core ML for the rest of
    /// the session, and the worker is never respawned.
    retired: AtomicBool,
    /// Set by `release()` / `release_before_coreml()` so an in-flight take
    /// stops the worker as soon as it finishes if the release timed out waiting
    /// for `session`.
    release_requested: AtomicBool,
    fallbacks: AtomicU64,
    routed_long: AtomicU64,
    routed_other: AtomicU64,
}

fn cancelled() -> ParakeetError {
    ParakeetError::Unavailable("Transcription cancelled".into())
}

/// Runs `work` until it finishes, or `None` as soon as `stop` holds.
async fn until_stopped<T>(
    work: impl std::future::Future<Output = T>,
    stop: &impl Fn() -> bool,
) -> Option<T> {
    tokio::pin!(work);
    loop {
        if let Ok(value) = tokio::time::timeout(STOP_POLL, &mut work).await {
            return Some(value);
        }
        if stop() {
            return None;
        }
    }
}

/// Opaque RAII guard holding `NanoMetal::session` across a Core ML `LoadModel`
/// so no pilot take can spawn a Nano Metal worker concurrently.
pub(crate) struct CoreMlLoadGuard<'a>(#[allow(dead_code)] tokio::sync::MutexGuard<'a, Session>);

impl NanoMetal {
    pub(crate) fn new(models_root: &Path) -> Self {
        let program = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.join(WORKER)));
        Self::with(models_root.join(DIRECTORY), program, PINS)
    }

    fn with(directory: PathBuf, program: Option<PathBuf>, pins: Pins) -> Self {
        Self {
            directory,
            program,
            pins,
            session: tokio::sync::Mutex::new(Session::default()),
            exiting: AtomicBool::new(false),
            retired: AtomicBool::new(false),
            release_requested: AtomicBool::new(false),
            fallbacks: AtomicU64::new(0),
            routed_long: AtomicU64::new(0),
            routed_other: AtomicU64::new(0),
        }
    }

    /// Whether the worker, not Core ML, serves `model` now. While it does,
    /// Core ML is neither preloaded nor loaded ahead of a take.
    /// `language` is the one the settings give a take. A setting the worker
    /// cannot serve, or a missing model file, leaves the pilot inactive and
    /// Core ML in place, as with the flag off.
    pub(crate) fn serves(&self, enabled: bool, model: &str, language: Option<&str>) -> bool {
        matches!(route(enabled, model, language), Route::Own(_))
            && !self.retired.load(Ordering::SeqCst)
            && std::fs::symlink_metadata(self.directory.join(self.pins.model.name))
                .is_ok_and(|meta| meta.is_file() && meta.len() == self.pins.model.size)
    }

    /// A pilot take, or this take on Core ML. On a fallback the worker has
    /// stopped before `load_coreml` runs, so one model is resident at a time.
    /// `unload_coreml` runs while holding `session` before the worker runs,
    /// returning `Ok(unloaded)` (whether Core ML was unloaded) or `Err(())`
    /// when Core ML could not be unloaded or the wait was cancelled.
    /// When `coreml_preloaded` is false (or `unload_coreml` unloaded Core ML),
    /// an `Attempt::Off` (routing flip or concurrent retirement) also releases
    /// any worker and loads Core ML before returning `None`.
    /// `None`: not a pilot take; Core ML is loaded and runs as before.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn take_or_load<Unload, Load>(
        &self,
        enabled: bool,
        mut coreml_preloaded: bool,
        model: &str,
        audio: &Path,
        language: Option<&str>,
        cancel: Option<&AtomicBool>,
        unload_coreml: impl FnOnce() -> Unload,
        load_coreml: impl FnOnce() -> Load,
    ) -> Option<Result<ParakeetResponse, ParakeetError>>
    where
        Unload: Future<Output = Result<bool, ()>>,
        Load: Future<Output = Result<(), ParakeetError>>,
    {
        let (attempt, unloaded_coreml) = self
            .take_with_unload(enabled, model, audio, language, cancel, unload_coreml)
            .await;
        if unloaded_coreml {
            coreml_preloaded = false;
        }
        match attempt {
            Attempt::Off => {
                if !self.release_before_coreml(cancel).await {
                    return Some(Err(cancelled()));
                }
                if coreml_preloaded {
                    None
                } else {
                    load_coreml().await.err().map(Err)
                }
            }
            Attempt::Done(result) => Some(result),
            Attempt::Fallback(_) => {
                if !self.release_before_coreml(cancel).await {
                    return Some(Err(cancelled()));
                }
                load_coreml().await.err().map(Err)
            }
        }
    }

    /// `serving`: the pilot is active for this model under the settings
    /// (see `serves`). A take it still cannot serve (a language arriving with
    /// the request, a take over the cap) is routed to Core ML like a fallback,
    /// but counted apart from worker failures.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) async fn take(
        &self,
        serving: bool,
        model: &str,
        audio: &Path,
        language: Option<&str>,
        cancel: Option<&AtomicBool>,
    ) -> Attempt {
        self.take_with_unload(serving, model, audio, language, cancel, || async {
            Ok(false)
        })
        .await
        .0
    }

    async fn take_with_unload<Unload>(
        &self,
        serving: bool,
        model: &str,
        audio: &Path,
        language: Option<&str>,
        cancel: Option<&AtomicBool>,
        unload_coreml: impl FnOnce() -> Unload,
    ) -> (Attempt, bool)
    where
        Unload: Future<Output = Result<bool, ()>>,
    {
        if !serving || !MODELS.contains(&model) {
            return (Attempt::Off, false);
        }
        if self.exiting.load(Ordering::SeqCst) {
            return (Attempt::Done(Err(cancelled())), false);
        }
        if self.retired.load(Ordering::SeqCst) {
            return (Attempt::Off, false);
        }
        let (attempt, unloaded_coreml) = self
            .attempt(serving, model, audio, language, cancel, unload_coreml)
            .await;
        if let Attempt::Fallback(reason) = attempt {
            match reason {
                Fallback::TooLong => &self.routed_long,
                Fallback::Language | Fallback::Audio => &self.routed_other,
                _ => &self.fallbacks,
            }
            .fetch_add(1, Ordering::SeqCst);
            log::info!(
                "NANO_METAL_TAKE engine=coreml fallbacks={} routed_long={} routed_other={}",
                self.fallbacks.load(Ordering::SeqCst),
                self.routed_long.load(Ordering::SeqCst),
                self.routed_other.load(Ordering::SeqCst)
            );
            self.retired.store(true, Ordering::SeqCst);
            self.release().await;
        }
        (attempt, unloaded_coreml)
    }

    async fn attempt<Unload>(
        &self,
        enabled: bool,
        model: &str,
        audio: &Path,
        language: Option<&str>,
        cancel: Option<&AtomicBool>,
        unload_coreml: impl FnOnce() -> Unload,
    ) -> (Attempt, bool)
    where
        Unload: Future<Output = Result<bool, ()>>,
    {
        let stop = || {
            self.exiting.load(Ordering::SeqCst) || cancel.is_some_and(|c| c.load(Ordering::SeqCst))
        };
        // A cancelled take never moves to the other engine.
        let give_up = |reason| {
            if stop() {
                Attempt::Done(Err(cancelled()))
            } else {
                Attempt::Fallback(reason)
            }
        };
        let language = match route(enabled, model, language) {
            Route::Off => return (Attempt::Off, false),
            Route::CoreMl(reason) => return (give_up(reason), false),
            Route::Own(language) => language,
        };
        let start = Instant::now();
        let path = audio.to_path_buf();
        let pcm = match tokio::task::spawn_blocking(move || read_audio(&path)).await {
            Ok(Ok(pcm)) => pcm,
            Ok(Err(reason)) => return (give_up(reason), false),
            Err(_) => return (give_up(Fallback::Audio), false),
        };
        let Some(mut session) = until_stopped(self.session.lock(), &stop).await else {
            return (Attempt::Done(Err(cancelled())), false);
        };
        if stop() {
            return (Attempt::Done(Err(cancelled())), false);
        }
        if self.retired.load(Ordering::SeqCst) {
            return (Attempt::Off, false);
        }
        // Hold `session` while clearing Core ML so no Core ML load can race in
        // before the Nano Metal worker starts or runs (lock order: session -> sidecar).
        let unloaded_coreml = match unload_coreml().await {
            Ok(unloaded) => unloaded,
            Err(()) => return (give_up(Fallback::Load), false),
        };
        match self.prepare(&mut session, &stop).await {
            Ok(()) => {}
            Err(Some(reason)) => return (give_up(reason), unloaded_coreml),
            Err(None) => return (Attempt::Done(Err(cancelled())), unloaded_coreml),
        }
        let Some(worker) = session.worker.as_mut() else {
            return (give_up(Fallback::Load), unloaded_coreml);
        };
        let outcome = worker.transcribe(&pcm, &language, stop).await;
        let duration = pcm.len() as f32 / SAMPLE_RATE as f32;
        let spec = session.spec;
        let attempt = match outcome {
            Ok(output) => {
                let s = output.stats;
                log::info!(
                    "NANO_METAL_TAKE engine=own spec={} frames={} tokens={} passes={} accepted={} encode_ms={} decode_ms={} total_ms={} fallback=none",
                    u8::from(s.spec), s.frames, s.tokens, s.passes, s.accepted,
                    s.encode_us / 1000, s.decode_us / 1000, start.elapsed().as_millis()
                );
                Attempt::Done(Ok(ParakeetResponse::Transcription {
                    text: output.text,
                    segments: Vec::new(),
                    language: Some(language),
                    duration: Some(duration),
                }))
            }
            Err(Failure::Cancelled) => {
                // A worker that had to be killed over a cancel hung: retired.
                if !session.worker.as_mut().is_some_and(Worker::alive) {
                    session.worker = None;
                    self.retired.store(true, Ordering::SeqCst);
                }
                log::info!(
                    "NANO_METAL_TAKE engine=own spec={} outcome=cancelled",
                    u8::from(spec)
                );
                Attempt::Done(Err(cancelled()))
            }
            Err(failure) => {
                let first_token = failure.first_token();
                let reason = match &failure {
                    Failure::Lost { .. } => {
                        if let Some(mut lost) = session.worker.take() {
                            lost.kill().await;
                        }
                        self.retired.store(true, Ordering::SeqCst);
                        Fallback::Lost
                    }
                    _ => Fallback::Refused,
                };
                if first_token {
                    let code = match &failure {
                        Failure::Error { code, .. } => WORKER_CODES
                            .into_iter()
                            .find(|known| known == code)
                            .unwrap_or("unknown"),
                        _ => "worker_lost",
                    };
                    log::info!(
                        "NANO_METAL_TAKE engine=own spec={} outcome=error_after_first_token code={code}",
                        u8::from(spec)
                    );
                    Attempt::Done(Err(ParakeetError::SidecarError {
                        code: format!("nano_metal_{code}"),
                        message: "Cohere Nano stopped partway through this take".into(),
                    }))
                } else {
                    give_up(reason)
                }
            }
        };
        // Exit teardown, a retirement, or a deferred release from a settings
        // transition may have given up waiting for this take: the worker does
        // not outlive it.
        if self.exiting.load(Ordering::SeqCst)
            || self.retired.load(Ordering::SeqCst)
            || self.release_requested.swap(false, Ordering::SeqCst)
        {
            if let Some(mut worker) = session.worker.take() {
                worker.kill().await;
            }
        }
        (attempt, unloaded_coreml)
    }

    /// Admits the files once and keeps one loaded worker. `Err(None)` means
    /// the take was cancelled (or the app is exiting) on the way: nothing is
    /// retired and a half-started worker is killed.
    async fn prepare(
        &self,
        session: &mut Session,
        stop: &impl Fn() -> bool,
    ) -> Result<(), Option<Fallback>> {
        if session.package.is_none() {
            let directory = self.directory.clone();
            let pins = self.pins;
            let hashing = tokio::task::spawn_blocking(move || admit(&directory, pins));
            let package = until_stopped(hashing, stop).await.ok_or(None)?;
            session.package = Some(package.ok().flatten());
        }
        let Some(Some(package)) = session.package.clone() else {
            return Err(Some(Fallback::Package));
        };
        if let Some(worker) = session.worker.as_mut() {
            if worker.alive() {
                return Ok(());
            }
            // Died between takes (jetsam, a GPU reset): lost, so the pilot retires.
            session.worker = None;
            return Err(Some(Fallback::Lost));
        }
        let program = self.program.as_deref().ok_or(Some(Fallback::Load))?;
        let mut worker = until_stopped(Worker::spawn(program), stop)
            .await
            .ok_or(None)?
            .ok_or(Some(Fallback::Load))?;
        let head = package
            .head
            .as_ref()
            .map(|(w, b)| (w.as_path(), b.as_path()));
        match until_stopped(worker.load(&package.model, head), stop).await {
            Some(Some(spec)) => {
                session.spec = spec;
                session.worker = Some(worker);
                Ok(())
            }
            loaded => {
                worker.kill().await;
                Err(loaded.map(|_| Fallback::Load))
            }
        }
    }

    /// Exit teardown, before analytics shut down: a take in flight is
    /// cancelled, then the worker is asked to exit and killed if it does not.
    /// A worker this cannot reach in time still exits on its own when the
    /// app's end of its stdin closes.
    pub(crate) async fn shutdown(&self) {
        self.exiting.store(true, Ordering::SeqCst);
        self.release().await;
    }

    /// Non-blocking session lock for idle Core ML unloads so settings
    /// transitions never unload Core ML while a Core ML load/transcribe holds
    /// `session` (same global lock order: `session -> sidecar`).
    pub(crate) fn try_lock_session(&self) -> Option<CoreMlLoadGuard<'_>> {
        self.session.try_lock().ok().map(CoreMlLoadGuard)
    }

    /// Acquires `session`, stops any resident worker, and returns the held
    /// guard so Core ML's `LoadModel` completes before any pilot take can spawn
    /// a Nano Metal worker. Returns `None` if cancelled/exiting while waiting.
    pub(crate) async fn lock_for_coreml_load(
        &self,
        cancel: Option<&AtomicBool>,
    ) -> Option<CoreMlLoadGuard<'_>> {
        self.release_requested.store(true, Ordering::SeqCst);
        let stop = || {
            self.exiting.load(Ordering::SeqCst) || cancel.is_some_and(|c| c.load(Ordering::SeqCst))
        };
        let mut session = until_stopped(self.session.lock(), &stop).await?;
        self.release_requested.store(false, Ordering::SeqCst);
        if let Some(worker) = session.worker.take() {
            worker.shutdown().await;
        }
        Some(CoreMlLoadGuard(session))
    }

    /// Waits for any in-flight pilot take to finish and release `session`, then
    /// stops any resident worker so Core ML never loads while Nano Metal is
    /// still resident. Returns `false` if cancelled/exiting while waiting.
    pub(crate) async fn release_before_coreml(&self, cancel: Option<&AtomicBool>) -> bool {
        self.lock_for_coreml_load(cancel).await.is_some()
    }

    /// Asks the worker for `bye`, kills it if it does not go, all bounded.
    /// If a take holds `session` past `EXIT_WAIT`, `release_requested` stays
    /// armed so the worker is stopped as soon as that take completes.
    /// Returns `true` when `session` was acquired and no worker remains
    /// resident (including when no worker had been spawned yet), and `false`
    /// only when the lock timed out behind an in-flight take.
    pub(crate) async fn release(&self) -> bool {
        self.release_requested.store(true, Ordering::SeqCst);
        let Ok(mut session) = tokio::time::timeout(EXIT_WAIT, self.session.lock()).await else {
            return false;
        };
        self.release_requested.store(false, Ordering::SeqCst);
        if let Some(worker) = session.worker.take() {
            worker.shutdown().await;
        }
        true
    }
}

#[cfg(all(test, unix))]
mod tests;
