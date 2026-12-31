use std::io::Write;
#[cfg(test)]
use std::path::PathBuf;
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use whisper_rs::{WhisperVadContext, WhisperVadContextParams};

use super::runtime::{summarize, verify_model, MODEL, WINDOW};
use super::{expired, Summary, NATIVE_FAILED};

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn voicetypr_vad_cpu_only_v1() -> i32;
}

/// Loaded native Silero VAD context plus the single extracted temp model file.
/// `context` is declared before `_model_file` so native teardown completes
/// before the temporary file is unlinked.
struct LoadedVad {
    context: WhisperVadContext,
    _model_file: tempfile::NamedTempFile,
}

impl LoadedVad {
    fn load() -> Result<(Self, Option<std::path::PathBuf>), &'static str> {
        verify_model()?;
        let mut model_file = tempfile::NamedTempFile::new().map_err(|_| "unavailable")?;
        model_file.write_all(MODEL).map_err(|_| "unavailable")?;
        model_file.flush().map_err(|_| "unavailable")?;
        let path_buf = model_file.path().to_path_buf();
        let path = path_buf.to_str().ok_or("unavailable")?;
        #[cfg(target_os = "macos")]
        // SAFETY: pinned native build sentinel, no arguments or resources.
        if unsafe { voicetypr_vad_cpu_only_v1() } != 1 {
            return Err("unavailable");
        }
        let mut params = WhisperVadContextParams::new();
        params.set_use_gpu(false);
        params.set_n_threads(1);
        let context = WhisperVadContext::new(path, params).map_err(|_| "unavailable")?;
        Ok((
            Self {
                context,
                _model_file: model_file,
            },
            Some(path_buf),
        ))
    }
}

enum WorkerRequest {
    Analyze {
        samples: Vec<f32>,
        start: Instant,
        budget: Duration,
        stop_at: Option<f32>,
        reply: mpsc::SyncSender<Result<Summary, &'static str>>,
    },
    Probabilities {
        samples: Vec<f32>,
        reply: mpsc::SyncSender<Result<Vec<f32>, &'static str>>,
    },
}

struct ExitSignal {
    done: Mutex<bool>,
    condvar: Condvar,
}

impl ExitSignal {
    fn new() -> Self {
        Self {
            done: Mutex::new(false),
            condvar: Condvar::new(),
        }
    }

    fn mark_done(&self) {
        let mut done = self.done.lock().unwrap_or_else(|e| e.into_inner());
        *done = true;
        self.condvar.notify_all();
    }

    fn wait_timeout(&self, budget: Duration) -> bool {
        let deadline = Instant::now() + budget;
        let mut done = self.done.lock().unwrap_or_else(|e| e.into_inner());
        while !*done {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            if remaining.is_zero() {
                return false;
            }
            let (next, _) = self
                .condvar
                .wait_timeout(done, remaining)
                .unwrap_or_else(|e| e.into_inner());
            done = next;
        }
        true
    }
}

/// Persistent single-threaded Silero VAD worker that reuses one
/// `WhisperVadContext` and one extracted temp model file across takes.
pub(crate) struct VadWorker {
    tx: Mutex<Option<mpsc::SyncSender<WorkerRequest>>>,
    exit: Arc<ExitSignal>,
    handle: Mutex<Option<JoinHandle<()>>>,
    #[cfg(test)]
    init_count: Arc<AtomicUsize>,
    #[cfg(test)]
    model_path: Arc<Mutex<Option<PathBuf>>>,
}

impl VadWorker {
    pub(crate) fn new() -> Result<Self, &'static str> {
        let (tx, rx) = mpsc::sync_channel::<WorkerRequest>(2);
        let exit = Arc::new(ExitSignal::new());
        let exit_thread = Arc::clone(&exit);
        #[cfg(test)]
        let init_count = Arc::new(AtomicUsize::new(0));
        #[cfg(test)]
        let init_count_thread = Arc::clone(&init_count);
        #[cfg(test)]
        let model_path = Arc::new(Mutex::new(None));
        #[cfg(test)]
        let model_path_thread = Arc::clone(&model_path);

        let handle = std::thread::Builder::new()
            .name("silero-vad-worker".into())
            .spawn(move || {
                let mut loaded: Option<LoadedVad> = None;
                while let Ok(request) = rx.recv() {
                    match request {
                        WorkerRequest::Analyze {
                            samples,
                            start,
                            budget,
                            stop_at,
                            reply,
                        } => {
                            let result = run_analyze(
                                &mut loaded,
                                #[cfg(test)]
                                &init_count_thread,
                                #[cfg(test)]
                                &model_path_thread,
                                &samples,
                                start,
                                budget,
                                stop_at,
                            );
                            let _ = reply.try_send(result);
                        }
                        WorkerRequest::Probabilities { samples, reply } => {
                            let result = run_probabilities(
                                &mut loaded,
                                #[cfg(test)]
                                &init_count_thread,
                                #[cfg(test)]
                                &model_path_thread,
                                &samples,
                            );
                            let _ = reply.try_send(result);
                        }
                    }
                }
                // Explicitly drop native context and temp model file before signaling exit.
                drop(loaded);
                exit_thread.mark_done();
            })
            .map_err(|_| "unavailable")?;

        Ok(Self {
            tx: Mutex::new(Some(tx)),
            exit,
            handle: Mutex::new(Some(handle)),
            #[cfg(test)]
            init_count,
            #[cfg(test)]
            model_path,
        })
    }

    pub(crate) fn close(&self) {
        self.tx.lock().unwrap_or_else(|e| e.into_inner()).take();
    }

    pub(crate) fn analyze_samples(
        &self,
        samples: Vec<f32>,
        start: Instant,
        budget: Duration,
        stop_at: Option<f32>,
    ) -> Result<Summary, &'static str> {
        expired(start, budget)?;
        let tx = self
            .tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or("unavailable")?;
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let send_result = tx.try_send(WorkerRequest::Analyze {
            samples,
            start,
            budget,
            stop_at,
            reply: reply_tx,
        });
        drop(tx);
        match send_result {
            Ok(()) => {}
            Err(mpsc::TrySendError::Full(_)) => return Err("busy"),
            Err(mpsc::TrySendError::Disconnected(_)) => return Err("unavailable"),
        }
        let Some(remaining) = budget.checked_sub(start.elapsed()) else {
            return Err("budget");
        };
        if remaining.is_zero() {
            return Err("budget");
        }
        match reply_rx.recv_timeout(remaining) {
            Ok(result) => {
                expired(start, budget)?;
                result
            }
            Err(mpsc::RecvTimeoutError::Timeout) => Err("budget"),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err("unavailable"),
        }
    }

    pub(crate) fn speech_probabilities(&self, samples: Vec<f32>) -> Result<Vec<f32>, &'static str> {
        let tx = self
            .tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or("unavailable")?;
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let send_result = tx.send(WorkerRequest::Probabilities {
            samples,
            reply: reply_tx,
        });
        drop(tx);
        send_result.map_err(|_| "unavailable")?;
        reply_rx.recv().map_err(|_| "unavailable")?
    }

    /// Close the worker channel and wait up to `budget` for the thread to drop
    /// its `WhisperVadContext` + temp model file and exit. Never blocks beyond
    /// `budget` so the 250 ms drain & 8 s exit watchdog invariant stays intact.
    pub(crate) fn shutdown(&self, budget: Duration) -> bool {
        self.close();
        if self.exit.wait_timeout(budget) {
            if let Some(handle) = self.handle.lock().unwrap_or_else(|e| e.into_inner()).take() {
                let _ = handle.join();
            }
            true
        } else {
            false
        }
    }

    #[cfg(test)]
    pub(crate) fn init_count(&self) -> usize {
        self.init_count.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(crate) fn model_file_path(&self) -> Option<PathBuf> {
        self.model_path
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

#[cfg_attr(not(test), allow(clippy::needless_lifetimes))]
fn ensure_loaded<'a>(
    loaded: &'a mut Option<LoadedVad>,
    #[cfg(test)] init_count: &AtomicUsize,
    #[cfg(test)] model_path: &Mutex<Option<PathBuf>>,
) -> Result<&'a mut LoadedVad, &'static str> {
    if loaded.is_none() {
        let (vad, path) = LoadedVad::load()?;
        #[cfg(test)]
        {
            init_count.fetch_add(1, Ordering::Release);
            *model_path.lock().unwrap_or_else(|e| e.into_inner()) = path;
        }
        #[cfg(not(test))]
        let _ = path;
        *loaded = Some(vad);
    }
    loaded.as_mut().ok_or("unavailable")
}

fn run_analyze(
    loaded: &mut Option<LoadedVad>,
    #[cfg(test)] init_count: &AtomicUsize,
    #[cfg(test)] model_path: &Mutex<Option<PathBuf>>,
    samples: &[f32],
    start: Instant,
    budget: Duration,
    stop_at: Option<f32>,
) -> Result<Summary, &'static str> {
    if samples.is_empty() {
        return Err("empty");
    }
    expired(start, budget)?;
    NATIVE_FAILED.set(false);
    let vad = ensure_loaded(
        loaded,
        #[cfg(test)]
        init_count,
        #[cfg(test)]
        model_path,
    )?;
    expired(start, budget)?;
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    if let Some(threshold) = stop_at {
        unsafe extern "C" {
            fn voicetypr_vad_stop_at_v1(threshold: f32);
        }
        // SAFETY: the pinned patch consumes this thread-local value on entry
        // to the very next detect_speech, including on native error paths.
        unsafe { voicetypr_vad_stop_at_v1(threshold) };
    }
    if vad.context.detect_speech(samples).is_err() {
        // Discard potentially corrupted native state so the next take reloads cleanly.
        *loaded = None;
        return Err("unavailable");
    }
    if NATIVE_FAILED.get() {
        *loaded = None;
        return Err("unavailable");
    }
    expired(start, budget)?;
    let probabilities = vad.context.probabilities();
    // Only a positive probe may finish early. A truncated negative result
    // remains invalid, and shadow measurements always require every frame.
    let measured = if stop_at.is_some_and(|t| probabilities.last().is_some_and(|&p| p >= t)) {
        &samples[..samples.len().min(probabilities.len() * WINDOW)]
    } else {
        samples
    };
    let result = summarize(measured, probabilities);
    if result.is_err() {
        *loaded = None;
    }
    result
}

fn run_probabilities(
    loaded: &mut Option<LoadedVad>,
    #[cfg(test)] init_count: &AtomicUsize,
    #[cfg(test)] model_path: &Mutex<Option<PathBuf>>,
    samples: &[f32],
) -> Result<Vec<f32>, &'static str> {
    NATIVE_FAILED.set(false);
    let vad = ensure_loaded(
        loaded,
        #[cfg(test)]
        init_count,
        #[cfg(test)]
        model_path,
    )?;
    if vad.context.detect_speech(samples).is_err() {
        *loaded = None;
        return Err("unavailable");
    }
    let probs = vad.context.probabilities();
    if NATIVE_FAILED.get() || probs.len() != samples.len().div_ceil(WINDOW) {
        *loaded = None;
        return Err("unavailable");
    }
    Ok(probs.to_vec())
}

enum GlobalState {
    Idle,
    Running(Arc<VadWorker>),
    ShuttingDown,
}

static GLOBAL_WORKER: Mutex<GlobalState> = Mutex::new(GlobalState::Idle);

fn global_worker() -> Result<Arc<VadWorker>, &'static str> {
    let mut state = GLOBAL_WORKER.lock().unwrap_or_else(|e| e.into_inner());
    match &*state {
        GlobalState::Running(worker) => Ok(Arc::clone(worker)),
        GlobalState::ShuttingDown => Err("unavailable"),
        GlobalState::Idle => {
            let worker = Arc::new(VadWorker::new()?);
            *state = GlobalState::Running(Arc::clone(&worker));
            Ok(worker)
        }
    }
}

pub(crate) fn analyze_on_global_worker(
    samples: Vec<f32>,
    start: Instant,
    budget: Duration,
    stop_at: Option<f32>,
) -> Result<Summary, &'static str> {
    let worker = global_worker()?;
    worker.analyze_samples(samples, start, budget, stop_at)
}

pub(crate) fn probabilities_on_global_worker(samples: Vec<f32>) -> Result<Vec<f32>, &'static str> {
    let worker = global_worker()?;
    worker.speech_probabilities(samples)
}

pub(crate) fn has_active_worker() -> bool {
    matches!(
        *GLOBAL_WORKER.lock().unwrap_or_else(|e| e.into_inner()),
        GlobalState::Running(_)
    )
}

/// Shut down the global persistent Silero VAD worker within `budget`.
/// Returns `true` if no worker was running or if it exited cleanly within `budget`.
pub(crate) fn shutdown_global_worker(budget: Duration) -> bool {
    let worker = {
        let mut state = GLOBAL_WORKER.lock().unwrap_or_else(|e| e.into_inner());
        let previous = std::mem::replace(&mut *state, GlobalState::ShuttingDown);
        match previous {
            GlobalState::Running(worker) => Some(worker),
            GlobalState::Idle | GlobalState::ShuttingDown => None,
        }
    };
    let Some(worker) = worker else {
        return true;
    };
    shutdown_shared_worker(worker, budget)
}

pub(super) fn shutdown_shared_worker(worker: Arc<VadWorker>, budget: Duration) -> bool {
    match Arc::try_unwrap(worker) {
        Ok(owned) => owned.shutdown(budget),
        Err(shared) => {
            // An in-flight caller still holds an Arc<VadWorker>; close `tx`
            // first so the worker exits as soon as any active call completes
            // instead of parking until the 8 s forced-exit watchdog fires.
            shared.close();
            if shared.exit.wait_timeout(budget) {
                if let Some(handle) = shared
                    .handle
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take()
                {
                    let _ = handle.join();
                }
                true
            } else {
                false
            }
        }
    }
}
