#![cfg_attr(not(target_os = "windows"), allow(dead_code, unused_imports))]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::async_runtime::{Mutex as AsyncMutex, RwLock as AsyncRwLock};
use tauri::{AppHandle, Manager};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

use super::transcriber::{WhisperTranscriptionOutput, WhisperTranscriptionTimings};
use crate::transcription::TranscriptionSegment;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x08000000;

const CONTROL_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
pub(crate) const SIDECAR_ABORT_ERROR: &str = "Vulkan sidecar request aborted";
/// How long an aborted transcription may take to stop inside the sidecar before
/// the process is killed instead. Stopping keeps the model loaded; a kill costs
/// a reload of seconds on the next request.
const CANCEL_GRACE: Duration = Duration::from_secs(1);
/// How long a cancel waits for the sidecar lock before giving up on reaping.
const REAP_LOCK_WAIT: Duration = Duration::from_millis(250);
const DEFAULT_TRANSCRIPTION_TIMEOUT: Duration = Duration::from_secs(180);
const MIN_TRANSCRIPTION_TIMEOUT_SECS: u64 = 180;
const MAX_TRANSCRIPTION_TIMEOUT_SECS: u64 = 30 * 60;

#[cfg(target_os = "windows")]
const SIDECAR_CANDIDATES: &[&str] = &[
    "whisper-vulkan-sidecar.exe",
    "whisper-vulkan-sidecar-x86_64-pc-windows-msvc.exe",
];

#[cfg(not(target_os = "windows"))]
const SIDECAR_CANDIDATES: &[&str] = &["whisper-vulkan-sidecar"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct GpuDiagnostic {
    code: &'static str,
    action: &'static str,
    message: &'static str,
}

#[derive(Clone, Debug, Serialize)]
pub struct AccelerationRuntimeStatus {
    pub mode: String,
    pub effective_backend: String,
    pub gpu_available: Option<bool>,
    pub message: String,
    pub last_error: Option<String>,
    pub diagnostic_code: String,
    pub recommended_action: String,
}

impl Default for AccelerationRuntimeStatus {
    fn default() -> Self {
        Self {
            mode: "auto".to_string(),
            effective_backend: "unknown".to_string(),
            gpu_available: None,
            message: "GPU acceleration has not been tested yet.".to_string(),
            last_error: None,
            diagnostic_code: "not_tested".to_string(),
            recommended_action: "none".to_string(),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum SidecarRequest<'a> {
    Probe {
        id: u64,
        model_path: &'a str,
    },
    Transcribe {
        id: u64,
        model_path: &'a str,
        audio_path: &'a str,
        language: Option<&'a str>,
        translate: bool,
        initial_prompt: Option<&'a str>,
    },
}

impl<'a> SidecarRequest<'a> {
    fn model_path(&self) -> &'a str {
        match self {
            Self::Probe { model_path, .. } | Self::Transcribe { model_path, .. } => model_path,
        }
    }

    fn id(&self) -> u64 {
        match self {
            Self::Probe { id, .. } | Self::Transcribe { id, .. } => *id,
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            Self::Probe { .. } => "probe",
            Self::Transcribe { .. } => "transcription",
        }
    }

    fn response_timeout(&self) -> Duration {
        match self {
            Self::Probe { .. } => CONTROL_REQUEST_TIMEOUT,
            Self::Transcribe { audio_path, .. } => transcription_timeout(Path::new(audio_path)),
        }
    }
}

#[derive(Debug, Deserialize)]
struct SidecarSegment {
    start: f64,
    end: f64,
    text: String,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum SidecarResponse {
    Health {
        id: u64,
        ok: bool,
        #[allow(dead_code)]
        backend: String,
    },
    Probe {
        id: u64,
        ok: bool,
        backend: String,
        load_time_ms: u64,
    },
    Transcription {
        id: u64,
        ok: bool,
        backend: String,
        text: String,
        transcript_language: Option<String>,
        segments: Vec<SidecarSegment>,
        audio_duration_ms: u64,
        processing_duration_ms: u64,
    },
    Shutdown {
        id: u64,
        ok: bool,
        #[allow(dead_code)]
        backend: String,
    },
    Error {
        id: u64,
        ok: bool,
        code: String,
        message: String,
    },
}

impl SidecarResponse {
    fn id(&self) -> u64 {
        match self {
            Self::Health { id, .. }
            | Self::Probe { id, .. }
            | Self::Transcription { id, .. }
            | Self::Shutdown { id, .. }
            | Self::Error { id, .. } => *id,
        }
    }

    /// The variant alone: its fields can hold a transcript.
    fn kind(&self) -> &'static str {
        match self {
            Self::Health { .. } => "health",
            Self::Probe { .. } => "probe",
            Self::Transcription { .. } => "transcription",
            Self::Shutdown { .. } => "shutdown",
            Self::Error { .. } => "error",
        }
    }

    fn ok(&self) -> bool {
        match self {
            Self::Health { ok, .. }
            | Self::Probe { ok, .. }
            | Self::Transcription { ok, .. }
            | Self::Shutdown { ok, .. }
            | Self::Error { ok, .. } => *ok,
        }
    }
}

struct GpuSidecarProcess {
    child: Child,
    stdin: ChildStdin,
    stdout: Lines<BufReader<ChildStdout>>,
    /// The model the sidecar's context holds, known after a request on it succeeded.
    #[cfg_attr(
        not(any(test, all(target_os = "windows", target_arch = "x86_64"))),
        allow(dead_code)
    )]
    model: Option<String>,
}

impl GpuSidecarProcess {
    async fn spawn(app: &AppHandle, request_kind: &'static str) -> Result<Self, String> {
        let path = resolve_sidecar_binary(app)?;
        ensure_vulkan_loader_available()?;
        log::info!("Spawning Whisper Vulkan sidecar for a {request_kind} request");

        let mut command = Command::new(&path);
        command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);

        #[cfg(target_os = "windows")]
        {
            command.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = command
            .spawn()
            .map_err(|err| format!("failed to spawn Vulkan sidecar: {err}"))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "Vulkan sidecar stdin was not captured".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Vulkan sidecar stdout was not captured".to_string())?;

        if let Some(stderr) = child.stderr.take() {
            tauri::async_runtime::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                // whisper.cpp narrates every model load on stderr and its lines
                // carry model paths: log only that a line reported a problem.
                while let Ok(Some(line)) = lines.next_line().await {
                    let lower = line.to_ascii_lowercase();
                    if lower.contains("error") || lower.contains("fail") {
                        log::warn!("Whisper Vulkan sidecar reported an error on stderr");
                    }
                }
            });
        }

        Ok(Self {
            child,
            stdin,
            stdout: BufReader::new(stdout).lines(),
            model: None,
        })
    }

    async fn write_request(&mut self, request: &SidecarRequest<'_>) -> Result<(), String> {
        let mut payload = serde_json::to_vec(request)
            .map_err(|err| format!("failed to encode Vulkan sidecar request: {err}"))?;
        payload.push(b'\n');

        self.stdin
            .write_all(&payload)
            .await
            .map_err(|err| format!("failed to write Vulkan sidecar request: {err}"))?;
        self.stdin
            .flush()
            .await
            .map_err(|err| format!("failed to flush Vulkan sidecar request: {err}"))
    }

    async fn read_response(
        &mut self,
        request: &SidecarRequest<'_>,
    ) -> Result<SidecarResponse, String> {
        let line = tokio::time::timeout(request.response_timeout(), self.stdout.next_line())
            .await
            .map_err(|_| "Vulkan sidecar request timed out".to_string())?
            .map_err(|err| format!("failed to read Vulkan sidecar response: {err}"))?
            .ok_or_else(|| "Vulkan sidecar exited before responding".to_string())?;
        parse_response(&line)
    }

    /// The context holds the request's model after a successful reply; after
    /// a failed one, what it holds is unknown.
    fn note_reply(&mut self, request: &SidecarRequest<'_>, response: &SidecarResponse) {
        self.model = response.ok().then(|| request.model_path().to_string());
    }

    #[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
    fn holds(&mut self, model_path: &Path) -> bool {
        matches!(self.child.try_wait(), Ok(None))
            && self
                .model
                .as_deref()
                .is_some_and(|model| Path::new(model) == model_path)
    }

    async fn kill_and_wait(&mut self) {
        if let Err(err) = self.child.start_kill() {
            log::debug!("Failed to kill Whisper Vulkan sidecar: {err}");
            return;
        }

        match tokio::time::timeout(Duration::from_secs(5), self.child.wait()).await {
            Ok(Ok(status)) => log::debug!("Whisper Vulkan sidecar exited after kill: {status}"),
            Ok(Err(err)) => log::debug!("Failed waiting for Whisper Vulkan sidecar exit: {err}"),
            Err(_) => log::warn!("Timed out waiting for Whisper Vulkan sidecar to exit after kill"),
        }
    }
}

impl Drop for GpuSidecarProcess {
    fn drop(&mut self) {
        if let Err(err) = self.child.start_kill() {
            log::debug!("Failed to kill Whisper Vulkan sidecar on drop: {err}");
        }
    }
}

pub struct GpuTranscribeRequest<'a> {
    pub model_path: &'a Path,
    pub audio_path: &'a Path,
    pub language: Option<&'a str>,
    pub translate: bool,
    pub initial_prompt: Option<&'a str>,
    pub mode: &'a str,
    /// The cancellation flag of the take or upload this request serves. Only an
    /// abort for this same flag can stop the request.
    pub owner: Arc<AtomicBool>,
}

pub struct GpuSidecarClient {
    next_id: AtomicU64,
    process: Arc<AsyncMutex<Option<GpuSidecarProcess>>>,
    status: AsyncRwLock<AccelerationRuntimeStatus>,
    abort_requested: AtomicBool,
    abort_notify: tokio::sync::Notify,
    active_owner: std::sync::Mutex<Option<Arc<AtomicBool>>>,
}

/// A sidecar that can be asked to stop a running transcription and keep its
/// loaded model.
trait StopInPlace: Send + 'static {
    /// Stop request `id` (sending the cancel unless it was already sent) and
    /// wait for its reply. False when it did not stop in time.
    fn stop_in_place(
        &mut self,
        id: u64,
        cancel_sent: bool,
    ) -> impl std::future::Future<Output = bool> + Send;
}

impl StopInPlace for GpuSidecarProcess {
    async fn stop_in_place(&mut self, id: u64, cancel_sent: bool) -> bool {
        if !cancel_sent && !send_cancel(&mut self.stdin, id).await {
            return false;
        }
        drain_reply(&mut self.stdout, id, CANCEL_GRACE).await
    }
}

/// Where the request holding the sidecar stands.
#[derive(Clone, Copy, PartialEq, Debug)]
enum InFlight {
    Idle,
    /// A request line is being written or answered and cannot be stopped in
    /// place: an abandoned one discards the process.
    Unstoppable,
    /// Transcription `id` is running in the sidecar.
    Transcribing(u64),
    /// The cancel for transcription `id` has been written.
    Cancelling(u64),
}

/// Holds the sidecar for one request. A request dropped while the sidecar
/// still works on it (its task was aborted) never hands that child to the next
/// request: a running transcription is stopped in place by a short task that
/// keeps holding the lock, and the process is kept only if it stops within
/// CANCEL_GRACE; anything else discards the process.
struct ProcessLease<T: StopInPlace> {
    process: Option<tokio::sync::OwnedMutexGuard<Option<T>>>,
    in_flight: InFlight,
}

impl<T: StopInPlace> ProcessLease<T> {
    fn new(process: tokio::sync::OwnedMutexGuard<Option<T>>) -> Self {
        Self {
            process: Some(process),
            in_flight: InFlight::Idle,
        }
    }

    fn slot(&mut self) -> &mut Option<T> {
        self.process
            .as_mut()
            .expect("the lease holds its process until dropped")
    }
}

impl<T: StopInPlace> Drop for ProcessLease<T> {
    fn drop(&mut self) {
        let Some(mut process) = self.process.take() else {
            return;
        };
        let (id, cancel_sent) = match self.in_flight {
            InFlight::Idle => return,
            InFlight::Unstoppable => {
                if process.take().is_some() {
                    log::info!("Discarding Whisper Vulkan sidecar after an abandoned request");
                }
                return;
            }
            InFlight::Transcribing(id) => (id, false),
            InFlight::Cancelling(id) => (id, true),
        };
        tauri::async_runtime::spawn(async move {
            let stopped = match process.as_mut() {
                Some(child) => child.stop_in_place(id, cancel_sent).await,
                None => return,
            };
            if stopped {
                log::info!("Whisper Vulkan sidecar stopped an abandoned request and stays loaded");
            } else if process.take().is_some() {
                log::info!("Discarding Whisper Vulkan sidecar after an abandoned request");
            }
        });
    }
}

/// Marks whose request holds the sidecar; clears it however the request ends.
struct ActiveRequest<'a>(&'a GpuSidecarClient);

impl Drop for ActiveRequest<'_> {
    fn drop(&mut self) {
        *self.0.active_owner() = None;
    }
}

impl Default for GpuSidecarClient {
    fn default() -> Self {
        Self::new()
    }
}

impl GpuSidecarClient {
    pub fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            process: Arc::new(AsyncMutex::new(None)),
            status: AsyncRwLock::new(AccelerationRuntimeStatus::default()),
            abort_requested: AtomicBool::new(false),
            abort_notify: tokio::sync::Notify::new(),
            active_owner: std::sync::Mutex::new(None),
        }
    }

    fn active_owner(&self) -> std::sync::MutexGuard<'_, Option<Arc<AtomicBool>>> {
        self.active_owner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn begin_request(&self, owner: Option<Arc<AtomicBool>>) -> ActiveRequest<'_> {
        *self.active_owner() = owner;
        ActiveRequest(self)
    }

    /// Start a request: clear any older abort, publish the owner, then look at
    /// its flag. A cancel landing before publication is seen here; one landing
    /// after it finds the owner and signals the abort.
    fn admit(&self, owner: Option<Arc<AtomicBool>>) -> ActiveRequest<'_> {
        self.abort_requested.store(false, Ordering::SeqCst);
        let cancelled = owner.as_ref().map(Arc::clone);
        let active = self.begin_request(owner);
        if cancelled.is_some_and(|owner| owner.load(Ordering::SeqCst)) {
            self.abort_requested.store(true, Ordering::SeqCst);
        }
        active
    }

    /// Abort the in-flight request only if `owner` armed it. A late abort from
    /// an older take or another job finds a different owner and does nothing.
    pub(crate) fn abort_request(&self, owner: &Arc<AtomicBool>) -> bool {
        let active = self.active_owner();
        if !active.as_ref().is_some_and(|a| Arc::ptr_eq(a, owner)) {
            return false;
        }
        self.request_abort();
        true
    }

    pub(crate) fn is_serving(&self, owner: &Arc<AtomicBool>) -> bool {
        self.active_owner()
            .as_ref()
            .is_some_and(|a| Arc::ptr_eq(a, owner))
    }

    pub async fn status(&self) -> AccelerationRuntimeStatus {
        self.status.read().await.clone()
    }

    pub async fn abort_active_process(&self) {
        self.request_abort();
        // An abandoned transcription's stop task may hold the process for up to
        // CANCEL_GRACE; wait it out so the process is unloaded either way.
        self.reap_process_within(CANCEL_GRACE + REAP_LOCK_WAIT, || true)
            .await;
    }

    pub(crate) fn request_abort(&self) {
        self.abort_requested.store(true, Ordering::SeqCst);
        self.abort_notify.notify_waiters();
    }

    pub(crate) async fn reap_aborted_process_if(&self, is_current: impl FnOnce() -> bool) {
        self.reap_process_within(REAP_LOCK_WAIT, is_current).await;
    }

    async fn reap_process_within(&self, wait: Duration, is_current: impl FnOnce() -> bool) {
        if let Ok(mut guard) = tokio::time::timeout(wait, self.process.lock()).await {
            // Check after waiting AND inside the process lock. A delayed cancel
            // must not kill a replacement's process or clear its abort flag.
            if !is_current() {
                return;
            }
            if let Some(process) = guard.as_mut() {
                log::info!("Aborting active Whisper Vulkan sidecar process");
                process.kill_and_wait().await;
            }
            guard.take();
            self.abort_requested.store(false, Ordering::SeqCst);
        } else {
            log::warn!(
                "abort_active_process: timed out acquiring process lock; \
                 GPU sidecar may remain resident (CPU fallback could double-load the model)"
            );
        }
    }

    pub async fn set_cpu_status(&self, mode: &str, message: impl Into<String>) {
        *self.status.write().await = AccelerationRuntimeStatus {
            mode: mode.to_string(),
            effective_backend: "cpu".to_string(),
            gpu_available: None,
            message: message.into(),
            last_error: None,
            diagnostic_code: "cpu_selected".to_string(),
            recommended_action: "none".to_string(),
        };
    }

    /// Best-effort warm of the Vulkan sidecar and model during Whisper preload.
    /// Returns true only when the sidecar accepted the model and kept it warm.
    pub async fn warm_on_preload(
        &self,
        app: &AppHandle,
        model_path: &Path,
        mode: &str,
        gpu_available: Option<bool>,
    ) -> bool {
        if !should_attempt_vulkan_warm_on_preload(mode, gpu_available) {
            log::debug!(
                "Skipping Vulkan sidecar warm on preload (mode={mode}, gpu_available={gpu_available:?})"
            );
            return false;
        }

        log::info!("Warming Whisper Vulkan sidecar for preloaded model");
        match self.probe(app, model_path, mode).await {
            Ok(()) => {
                log::info!("Whisper Vulkan sidecar warmed successfully on preload");
                true
            }
            Err(error) => {
                log::warn!(
                    "Whisper Vulkan sidecar warm on preload failed; unloading sidecar before CPU preload: {error}"
                );
                self.abort_active_process().await;
                false
            }
        }
    }

    pub async fn probe(
        &self,
        app: &AppHandle,
        model_path: &Path,
        mode: &str,
    ) -> Result<(), String> {
        let model_path = model_path
            .to_str()
            .ok_or_else(|| "Model path contains invalid UTF-8".to_string())?;
        let id = self.next_request_id();
        match self
            .send(app, &SidecarRequest::Probe { id, model_path }, None)
            .await
        {
            Ok(SidecarResponse::Probe {
                ok: true,
                backend,
                load_time_ms,
                ..
            }) => {
                *self.status.write().await = AccelerationRuntimeStatus {
                    mode: mode.to_string(),
                    effective_backend: backend,
                    gpu_available: Some(true),
                    message: format!(
                        "GPU acceleration is available (model loaded in {load_time_ms}ms)."
                    ),
                    last_error: None,
                    diagnostic_code: "ready".to_string(),
                    recommended_action: "none".to_string(),
                };
                Ok(())
            }
            Ok(SidecarResponse::Error { code, message, .. }) => {
                let error = sidecar_error(&code, &message);
                self.record_gpu_error(mode, &error).await;
                Err(error)
            }
            Ok(other) => {
                let error = format!("unexpected Vulkan probe response: {}", other.kind());
                self.record_gpu_error(mode, &error).await;
                Err(error)
            }
            Err(error) => {
                self.record_gpu_error(mode, &error).await;
                Err(error)
            }
        }
    }

    pub async fn transcribe(
        &self,
        app: &AppHandle,
        request: GpuTranscribeRequest<'_>,
    ) -> Result<WhisperTranscriptionOutput, String> {
        let model_path = request
            .model_path
            .to_str()
            .ok_or_else(|| "Model path contains invalid UTF-8".to_string())?;
        let audio_path = request
            .audio_path
            .to_str()
            .ok_or_else(|| "Audio path contains invalid UTF-8".to_string())?;
        let id = self.next_request_id();
        let mode = request.mode;

        match self
            .send(
                app,
                &SidecarRequest::Transcribe {
                    id,
                    model_path,
                    audio_path,
                    language: request.language,
                    translate: request.translate,
                    initial_prompt: request.initial_prompt,
                },
                Some(request.owner.clone()),
            )
            .await
        {
            Ok(SidecarResponse::Transcription {
                ok: true,
                backend,
                text,
                transcript_language,
                segments,
                audio_duration_ms,
                processing_duration_ms,
                ..
            }) => {
                *self.status.write().await = AccelerationRuntimeStatus {
                    mode: mode.to_string(),
                    effective_backend: backend,
                    gpu_available: Some(true),
                    message: format!(
                        "Last transcription used GPU acceleration ({processing_duration_ms}ms)."
                    ),
                    last_error: None,
                    diagnostic_code: "ready".to_string(),
                    recommended_action: "none".to_string(),
                };
                Ok(WhisperTranscriptionOutput {
                    raw_text: text,
                    transcript_language,
                    segments: sidecar_segments_to_transcription_segments(segments),
                    audio_duration_ms,
                    processing_duration_ms,
                    timings: WhisperTranscriptionTimings {
                        preprocessing_ms: 0,
                        inference_ms: processing_duration_ms,
                        extraction_ms: 0,
                        total_ms: processing_duration_ms,
                    },
                })
            }
            Ok(SidecarResponse::Error { code, message, .. }) => {
                let error = sidecar_error(&code, &message);
                if code == "context_failed" {
                    self.record_gpu_error(mode, &error).await;
                }
                Err(error)
            }
            Ok(other) => {
                let error = format!("unexpected Vulkan transcription response: {}", other.kind());
                self.record_gpu_error(mode, &error).await;
                Err(error)
            }
            Err(error) => {
                // An intentional abort (user cancel / watchdog) is not a GPU fault —
                // recording it would wrongly mark GPU unavailable for later recordings.
                if error != SIDECAR_ABORT_ERROR {
                    self.record_gpu_error(mode, &error).await;
                }
                Err(error)
            }
        }
    }

    async fn send(
        &self,
        app: &AppHandle,
        request: &SidecarRequest<'_>,
        owner: Option<Arc<AtomicBool>>,
    ) -> Result<SidecarResponse, String> {
        let mut lease = ProcessLease::new(
            crate::transcription::engine_clock::queue(self.process.clone().lock_owned()).await,
        );
        let _active = self.admit(owner);
        let abort_notified = self.abort_notify.notified();
        tokio::pin!(abort_notified);
        abort_notified.as_mut().enable();
        if self.abort_requested.swap(false, Ordering::SeqCst) {
            // Nothing was sent, so an idle process stays warm.
            return Err(SIDECAR_ABORT_ERROR.to_string());
        }
        if lease.slot().is_none() {
            lease
                .slot()
                .replace(GpuSidecarProcess::spawn(app, request.kind()).await?);
        }

        let stoppable = matches!(request, SidecarRequest::Transcribe { .. });
        lease.in_flight = InFlight::Unstoppable;
        let Some(process) = lease.slot().as_mut() else {
            return Err("Vulkan sidecar was not started".to_string());
        };
        process.model = None;
        let result = match process.write_request(request).await {
            Err(error) => Err(error),
            Ok(()) => {
                if stoppable {
                    lease.in_flight = InFlight::Transcribing(request.id());
                }
                let Some(process) = lease.slot().as_mut() else {
                    return Err("Vulkan sidecar was not started".to_string());
                };
                let answered = tokio::select! {
                    biased;
                    _ = &mut abort_notified => None,
                    res = process.read_response(request) => Some(res),
                };
                match answered {
                    Some(res) => res,
                    None if stoppable => {
                        let id = request.id();
                        lease.in_flight = InFlight::Unstoppable;
                        let Some(process) = lease.slot().as_mut() else {
                            return Err(SIDECAR_ABORT_ERROR.to_string());
                        };
                        if send_cancel(&mut process.stdin, id).await {
                            lease.in_flight = InFlight::Cancelling(id);
                            let Some(process) = lease.slot().as_mut() else {
                                return Err(SIDECAR_ABORT_ERROR.to_string());
                            };
                            if process.stop_in_place(id, true).await {
                                lease.in_flight = InFlight::Idle;
                                self.abort_requested.store(false, Ordering::SeqCst);
                                log::info!(
                                    "Whisper Vulkan sidecar stopped an aborted request and stays loaded"
                                );
                                return Err(SIDECAR_ABORT_ERROR.to_string());
                            }
                        }
                        Err(SIDECAR_ABORT_ERROR.to_string())
                    }
                    None => Err(SIDECAR_ABORT_ERROR.to_string()),
                }
            }
        };
        // From here every path that gives the child up takes it out of the slot
        // before awaiting its exit, so an abort mid-kill never leaves it behind.
        lease.in_flight = InFlight::Idle;
        let guard = lease.slot();

        let response = match result {
            Ok(response) => {
                if self.abort_requested.swap(false, Ordering::SeqCst) {
                    if let Some(mut process) = guard.take() {
                        log::info!("Stopping Whisper Vulkan sidecar after an aborted request");
                        process.kill_and_wait().await;
                    }
                    return Err(SIDECAR_ABORT_ERROR.to_string());
                }
                response
            }
            Err(error) => {
                if error == SIDECAR_ABORT_ERROR {
                    self.abort_requested.store(false, Ordering::SeqCst);
                }
                if let Some(mut process) = guard.take() {
                    if error == SIDECAR_ABORT_ERROR {
                        log::info!("Stopping Whisper Vulkan sidecar after an aborted request");
                    }
                    process.kill_and_wait().await;
                }
                return Err(error);
            }
        };

        if response.id() != request.id() {
            if let Some(mut process) = guard.take() {
                process.kill_and_wait().await;
            }
            return Err(format!(
                "Vulkan sidecar response id mismatch: expected {}, got {}",
                request.id(),
                response.id()
            ));
        }

        if let Some(process) = guard.as_mut() {
            process.note_reply(request, &response);
        }
        if matches!(&response, SidecarResponse::Error { code, .. } if code == "cancelled") {
            // Only a cancel this client sent produces this; it is never a GPU fault.
            return Err(SIDECAR_ABORT_ERROR.to_string());
        }
        Ok(response)
    }

    /// Whether the running sidecar holds `model_path`; `false` while a request
    /// is in flight, once the sidecar has exited, or when unknown.
    #[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
    pub(crate) fn holds_model(&self, model_path: &Path) -> bool {
        self.process
            .try_lock()
            .is_ok_and(|mut process| process.as_mut().is_some_and(|p| p.holds(model_path)))
    }

    async fn record_gpu_error(&self, mode: &str, error: &str) {
        let diagnostic = classify_gpu_error(error);
        *self.status.write().await = AccelerationRuntimeStatus {
            mode: mode.to_string(),
            effective_backend: "cpu".to_string(),
            gpu_available: Some(false),
            message: diagnostic.message.to_string(),
            last_error: Some(error.to_string()),
            diagnostic_code: diagnostic.code.to_string(),
            recommended_action: diagnostic.action.to_string(),
        };
    }

    fn next_request_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    #[cfg(test)]
    fn abort_pending(&self) -> bool {
        self.abort_requested.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    fn abort_notified_for_test(&self) -> impl std::future::Future<Output = ()> + '_ {
        self.abort_notify.notified()
    }
}

fn sidecar_segments_to_transcription_segments(
    segments: Vec<SidecarSegment>,
) -> Vec<TranscriptionSegment> {
    segments
        .into_iter()
        .map(|segment| TranscriptionSegment {
            text: segment.text,
            start_ms: seconds_to_duration_ms(segment.start),
            end_ms: seconds_to_duration_ms(segment.end),
            speaker_id: None,
        })
        .collect()
}

fn seconds_to_duration_ms(seconds: f64) -> Option<u64> {
    if !seconds.is_finite() || seconds < 0.0 {
        None
    } else {
        Some((seconds * 1000.0) as u64)
    }
}

/// Whether preload should spawn/probe the Vulkan sidecar for the given acceleration mode.
pub(crate) fn should_attempt_vulkan_warm_on_preload(
    mode: &str,
    gpu_available: Option<bool>,
) -> bool {
    if mode == "cpu" {
        return false;
    }
    if mode == "auto" && gpu_available == Some(false) {
        return false;
    }
    true
}

/// Ask the sidecar to stop request `id`. False when the line could not be
/// written within CANCEL_GRACE.
async fn send_cancel<W: tokio::io::AsyncWrite + Unpin>(stdin: &mut W, id: u64) -> bool {
    let mut line = serde_json::json!({ "type": "cancel", "id": id }).to_string();
    line.push('\n');
    tokio::time::timeout(CANCEL_GRACE, async {
        stdin.write_all(line.as_bytes()).await.is_ok() && stdin.flush().await.is_ok()
    })
    .await
    .unwrap_or(false)
}

/// Read until request `id`'s reply. Lines for other ids are skipped. False on
/// EOF or no reply within `grace`.
async fn drain_reply<R: tokio::io::AsyncBufRead + Unpin>(
    stdout: &mut Lines<R>,
    id: u64,
    grace: Duration,
) -> bool {
    tokio::time::timeout(grace, async {
        while let Ok(Some(line)) = stdout.next_line().await {
            if parse_response(&line).is_ok_and(|response| response.id() == id) {
                return true;
            }
        }
        false
    })
    .await
    .unwrap_or(false)
}

/// Serde quotes what it could not parse, so report only where it failed.
fn parse_response(line: &str) -> Result<SidecarResponse, String> {
    serde_json::from_str::<SidecarResponse>(line).map_err(|err| {
        format!(
            "failed to parse Vulkan sidecar response: {:?} error at column {}; response_bytes={}",
            err.classify(),
            err.column(),
            line.len()
        )
    })
}

/// The codes the Vulkan sidecar sends with an error.
const SIDECAR_ERROR_CODES: [&str; 6] = [
    "cancelled",
    "stdin_read_failed",
    "invalid_request",
    "probe_failed",
    "context_failed",
    "transcription_failed",
];

/// The sidecar's error as its known code and a fixed line for the diagnostic
/// its text maps to. The text itself never travels: whisper and OS errors can
/// name the model or audio file, in any quoting.
fn sidecar_error(code: &str, message: &str) -> String {
    let known = SIDECAR_ERROR_CODES
        .iter()
        .find(|known| **known == code)
        .copied()
        .unwrap_or("unknown_code");
    let diagnostic_line = match classify_gpu_error(&[code, message].join(": ")).code {
        "model_missing" => "select or download a local Whisper model",
        "vulkan_loader_missing" => "Vulkan loader missing",
        "sidecar_missing" => "the sidecar was not started",
        "sidecar_protocol_error" => "failed to parse its request",
        "sidecar_timeout" => "timed out",
        "vulkan_device_missing" => "no Vulkan device",
        "driver_or_runtime_failed" => "Vulkan backend init failed",
        _ => "GPU error",
    };
    format!("Vulkan sidecar {known}: {diagnostic_line}")
}

fn classify_gpu_error(error: &str) -> GpuDiagnostic {
    let normalized = error.to_ascii_lowercase();
    let mentions_vulkan = normalized.contains("vulkan")
        || normalized.contains("vkcreateinstance")
        || normalized.contains("context_failed")
        || normalized.contains("probe_failed");

    if normalized.contains("select or download")
        || normalized.contains("download a local whisper model")
        || normalized.contains("model path contains invalid")
    {
        return GpuDiagnostic {
            code: "model_missing",
            action: "download_model",
            message: "Select or download a local Whisper model before testing GPU acceleration.",
        };
    }

    if normalized.contains("vulkan loader missing")
        || (normalized.contains("vulkan-1.dll") && normalized.contains("missing"))
    {
        return GpuDiagnostic {
            code: "vulkan_loader_missing",
            action: "update_graphics_driver",
            message: "Vulkan is not installed. Install or update your NVIDIA, AMD, or Intel graphics driver, then try GPU acceleration again.",
        };
    }

    if normalized.contains("whisper vulkan sidecar not found")
        || normalized.contains("sidecar was not started")
        || normalized.contains("stdin was not captured")
        || normalized.contains("stdout was not captured")
    {
        return GpuDiagnostic {
            code: "sidecar_missing",
            action: "report_bug",
            message: "The bundled Vulkan helper is missing or broken. Reinstall Voicetypr, then report a bug if this continues.",
        };
    }

    if normalized.contains("failed to parse")
        || normalized.contains("response id mismatch")
        || normalized.contains("unexpected vulkan")
        || normalized.contains("failed to encode")
    {
        return GpuDiagnostic {
            code: "sidecar_protocol_error",
            action: "report_bug",
            message: "The Vulkan helper returned an unexpected response. Voicetypr is using CPU mode; please report this bug.",
        };
    }

    if normalized.contains("timed out") {
        return GpuDiagnostic {
            code: "sidecar_timeout",
            action: "use_cpu",
            message: "The Vulkan helper did not respond in time. Voicetypr is using CPU mode.",
        };
    }

    if normalized.contains("no vulkan device")
        || normalized.contains("no suitable vulkan device")
        || (mentions_vulkan && normalized.contains("device init"))
    {
        return GpuDiagnostic {
            code: "vulkan_device_missing",
            action: "update_graphics_driver",
            message: "No compatible Vulkan GPU was found. Install or update your NVIDIA, AMD, or Intel graphics driver, then try GPU acceleration again.",
        };
    }

    if normalized.contains("vkcreateinstance")
        || normalized.contains("context_failed")
        || normalized.contains("probe_failed")
        || (mentions_vulkan
            && (normalized.contains("loader")
                || normalized.contains("vulkan-1")
                || normalized.contains("backend init")
                || normalized.contains("failed to spawn")
                || normalized.contains("failed to read")
                || normalized.contains("failed to write")
                || normalized.contains("failed to flush")
                || normalized.contains("exited before responding")))
    {
        return GpuDiagnostic {
            code: "driver_or_runtime_failed",
            action: "update_graphics_driver",
            message: "Vulkan GPU acceleration failed to start. Install or update your NVIDIA, AMD, or Intel graphics driver. Voicetypr is using CPU mode.",
        };
    }

    GpuDiagnostic {
        code: "gpu_failed",
        action: "use_cpu",
        message: "GPU acceleration failed. Voicetypr is using CPU mode. Retry GPU after updating your graphics driver, or report this with logs if it continues.",
    }
}

#[cfg(target_os = "windows")]
fn ensure_vulkan_loader_available() -> Result<(), String> {
    use windows::core::w;
    use windows::Win32::Foundation::FreeLibrary;
    use windows::Win32::System::LibraryLoader::LoadLibraryW;

    let module = unsafe { LoadLibraryW(w!("vulkan-1.dll")) };
    let Ok(module) = module else {
        return Err("Vulkan loader missing: install or update your NVIDIA, AMD, or Intel graphics driver so vulkan-1.dll is available.".to_string());
    };

    unsafe {
        let _ = FreeLibrary(module);
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
fn ensure_vulkan_loader_available() -> Result<(), String> {
    Ok(())
}

fn transcription_timeout(audio_path: &Path) -> Duration {
    wav_duration_seconds(audio_path)
        .map(transcription_timeout_for_duration)
        .unwrap_or(DEFAULT_TRANSCRIPTION_TIMEOUT)
}

fn transcription_timeout_for_duration(duration_secs: f64) -> Duration {
    if !duration_secs.is_finite() || duration_secs <= 0.0 {
        return DEFAULT_TRANSCRIPTION_TIMEOUT;
    }

    let timeout_secs = (duration_secs.ceil() as u64)
        .saturating_mul(4)
        .saturating_add(60)
        .clamp(
            MIN_TRANSCRIPTION_TIMEOUT_SECS,
            MAX_TRANSCRIPTION_TIMEOUT_SECS,
        );
    Duration::from_secs(timeout_secs)
}

fn wav_duration_seconds(audio_path: &Path) -> Option<f64> {
    let reader = hound::WavReader::open(audio_path).ok()?;
    let spec = reader.spec();
    if spec.sample_rate == 0 || spec.channels == 0 {
        return None;
    }

    let frames = reader.duration() as f64;
    Some(frames / f64::from(spec.sample_rate))
}

fn resolve_sidecar_binary(app: &AppHandle) -> Result<PathBuf, String> {
    let search_dirs = sidecar_search_dirs(
        app.path().resource_dir().ok(),
        std::env::current_exe().ok(),
        dev_sidecar_cwd(),
    );
    for dir in &search_dirs {
        for name in SIDECAR_CANDIDATES {
            let candidate = dir.join(name);
            if candidate.exists() {
                return Ok(candidate);
            }
        }
    }

    Err(format!(
        "Whisper Vulkan sidecar not found in {} locations",
        search_dirs.len() * SIDECAR_CANDIDATES.len()
    ))
}

fn sidecar_search_dirs(
    resource_dir: Option<PathBuf>,
    exe_path: Option<PathBuf>,
    dev_cwd: Option<PathBuf>,
) -> Vec<PathBuf> {
    let mut dirs = Vec::new();

    if let Some(resource_dir) = resource_dir {
        push_sidecar_dir(&mut dirs, resource_dir);
    }

    if let Some(exe_dir) = exe_path.and_then(|path| path.parent().map(Path::to_path_buf)) {
        push_unique_dir(&mut dirs, exe_dir);
    }

    if let Some(cwd) = dev_cwd {
        push_sidecar_dir(&mut dirs, cwd.clone());
        push_sidecar_dir(&mut dirs, cwd.join(".."));
    }

    dirs
}

fn push_sidecar_dir(dirs: &mut Vec<PathBuf>, base: PathBuf) {
    push_unique_dir(dirs, base.clone());
    push_unique_dir(
        dirs,
        base.join("sidecar").join("whisper-vulkan").join("dist"),
    );
}

fn push_unique_dir(dirs: &mut Vec<PathBuf>, dir: PathBuf) {
    if !dirs.iter().any(|existing| existing == &dir) {
        dirs.push(dir);
    }
}

#[cfg(debug_assertions)]
fn dev_sidecar_cwd() -> Option<PathBuf> {
    std::env::current_dir().ok()
}

#[cfg(not(debug_assertions))]
fn dev_sidecar_cwd() -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    /// A live stand-in process that waits on its stdin, for the bookkeeping only.
    fn idle_process() -> super::GpuSidecarProcess {
        let mut command = if cfg!(windows) {
            let mut command = tokio::process::Command::new("cmd");
            command.args(["/C", "pause"]);
            command
        } else {
            tokio::process::Command::new("cat")
        };
        let mut child = command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        super::GpuSidecarProcess {
            child,
            stdin,
            stdout: tokio::io::AsyncBufReadExt::lines(tokio::io::BufReader::new(stdout)),
            model: None,
        }
    }

    #[tokio::test]
    async fn the_sidecar_holds_a_model_only_after_a_successful_reply_while_alive_and_idle() {
        use super::{SidecarRequest, SidecarResponse};
        let model = std::path::Path::new("models/large-v3-turbo.bin");
        let transcribe = SidecarRequest::Transcribe {
            id: 1,
            model_path: "models/large-v3-turbo.bin",
            audio_path: "take.wav",
            language: None,
            translate: false,
            initial_prompt: None,
        };
        let reply = |ok| SidecarResponse::Transcription {
            id: 1,
            ok,
            backend: "vulkan".into(),
            text: String::new(),
            transcript_language: None,
            segments: Vec::new(),
            audio_duration_ms: 0,
            processing_duration_ms: 0,
        };
        let client = super::GpuSidecarClient::new();
        *client.process.lock().await = Some(idle_process());
        assert!(!client.holds_model(model), "nothing decoded yet");

        let mut process = client.process.lock().await;
        let sidecar = process.as_mut().unwrap();
        sidecar.note_reply(&transcribe, &reply(true));
        assert!(!client.holds_model(model), "busy with a request");
        drop(process);
        assert!(client.holds_model(model));
        assert!(!client.holds_model(std::path::Path::new("models/base.en.bin")));

        let mut process = client.process.lock().await;
        let sidecar = process.as_mut().unwrap();
        sidecar.note_reply(&transcribe, &reply(false));
        drop(process);
        assert!(
            !client.holds_model(model),
            "a failed reply leaves it unknown"
        );

        let mut process = client.process.lock().await;
        let sidecar = process.as_mut().unwrap();
        sidecar.note_reply(&transcribe, &reply(true));
        sidecar.child.start_kill().unwrap();
        sidecar.child.wait().await.unwrap();
        drop(process);
        assert!(!client.holds_model(model), "the sidecar has exited");
    }

    #[test]
    fn sidecar_replies_never_carry_a_path_or_transcript_into_an_error() {
        let parse = super::parse_response(r#"{"type":"private/model.bin"}"#).unwrap_err();
        assert!(parse.starts_with("failed to parse Vulkan sidecar response"));
        assert!(!parse.contains("private"));

        let error = super::sidecar_error(
            "context_failed",
            r"failed to load C:\Users\me\model.bin or ./models/x.bin: no vulkan device",
        );
        assert_eq!(error, "Vulkan sidecar context_failed: no Vulkan device");

        let reply = super::SidecarResponse::Transcription {
            id: 1,
            ok: true,
            backend: "vulkan".into(),
            text: "secret words".into(),
            transcript_language: None,
            segments: Vec::new(),
            audio_duration_ms: 0,
            processing_duration_ms: 0,
        };
        assert_eq!(reply.kind(), "transcription");
    }

    #[test]
    fn quoted_paths_with_spaces_leave_no_component_in_a_sidecar_error() {
        let windows =
            r#"failed to load "C:\Users\Jane Doe\My Models\ggml base.en.bin": no vulkan device"#;
        let posix =
            "cannot open '/Users/jane doe/Library/Application Support/voice notes/take 12.wav'";
        let uri = "file:///home/sam%20lee/Private%20Clips/clip%201.wav not found";
        for (code, message) in [
            ("context_failed", windows),
            ("transcription_failed", posix),
            ("probe_failed", uri),
            ("C:\\Users\\Jane Doe\\code", posix),
        ] {
            let error = super::sidecar_error(code, message).to_ascii_lowercase();
            for piece in [
                "users",
                "jane",
                "doe",
                "my models",
                "ggml",
                "base.en",
                "library",
                "application",
                "support",
                "voice notes",
                "take 12",
                ".wav",
                "home",
                "sam",
                "private",
                "clip",
            ] {
                assert!(!error.contains(piece), "{piece} leaked");
            }
        }
    }

    #[test]
    fn a_sidecar_error_keeps_the_diagnostic_its_text_maps_to() {
        let path = r"C:\Users\Jane Doe\model.bin";
        for (code, message) in [
            ("context_failed", format!("{path}: no vulkan device")),
            (
                "context_failed",
                format!("vulkan loader missing near {path}"),
            ),
            ("probe_failed", "vkCreateInstance failed".to_string()),
            (
                "transcription_failed",
                format!("decode of {path} timed out"),
            ),
            ("transcription_failed", format!("could not read {path}")),
            (
                "invalid_request",
                "model path contains invalid bytes".to_string(),
            ),
            ("invalid_request", "failed to parse request".to_string()),
            ("stdin_read_failed", "broken pipe".to_string()),
            ("something_new", "vulkan backend init failed".to_string()),
        ] {
            let raw = classify_gpu_error(&format!("{code}: {message}")).code;
            let kept = classify_gpu_error(&super::sidecar_error(code, &message)).code;
            assert_eq!(kept, raw, "{code}");
        }
    }

    use super::{
        classify_gpu_error, seconds_to_duration_ms, should_attempt_vulkan_warm_on_preload,
        sidecar_search_dirs, sidecar_segments_to_transcription_segments,
        transcription_timeout_for_duration, GpuSidecarClient, SidecarRequest, SidecarResponse,
        SidecarSegment, CONTROL_REQUEST_TIMEOUT, DEFAULT_TRANSCRIPTION_TIMEOUT,
        MAX_TRANSCRIPTION_TIMEOUT_SECS, MIN_TRANSCRIPTION_TIMEOUT_SECS,
    };
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use super::{drain_reply, send_cancel, InFlight, ProcessLease, StopInPlace, CANCEL_GRACE};
    use tokio::io::Lines;

    /// A fake sidecar on the far end of a pipe: it answers a cancel for the
    /// running request after `stop_after`, or never when `None`.
    fn fake_sidecar(
        stop_after: Option<Duration>,
    ) -> (
        tokio::io::DuplexStream,
        Lines<tokio::io::BufReader<tokio::io::DuplexStream>>,
        tokio::task::JoinHandle<Option<String>>,
    ) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let (host_in, sidecar_in) = tokio::io::duplex(4096);
        let (mut sidecar_out, host_out) = tokio::io::duplex(4096);
        let task = tokio::spawn(async move {
            let mut lines = tokio::io::BufReader::new(sidecar_in).lines();
            let cancel = lines.next_line().await.ok().flatten()?;
            let Some(stop_after) = stop_after else {
                // A hung sidecar keeps its pipes open and never answers.
                std::future::pending::<()>().await;
                return None;
            };
            tokio::time::sleep(stop_after).await;
            // An unrelated line first: the host skips it.
            sidecar_out
                .write_all(b"{\"type\":\"health\",\"id\":3,\"ok\":true,\"backend\":\"vulkan\"}\n")
                .await
                .ok()?;
            sidecar_out
                .write_all(b"{\"type\":\"error\",\"id\":9,\"ok\":false,\"code\":\"cancelled\",\"message\":\"transcription cancelled\"}\n")
                .await
                .ok()?;
            Some(cancel)
        });
        (host_in, tokio::io::BufReader::new(host_out).lines(), task)
    }

    /// Stated bound: an aborted transcription either stops inside the sidecar and
    /// keeps the process, or is given up on within CANCEL_GRACE (1 s) and killed.
    #[tokio::test]
    async fn a_cancelled_transcription_stops_in_place_within_the_grace() {
        let (mut stdin, mut stdout, sidecar) = fake_sidecar(Some(Duration::from_millis(30)));
        let started = std::time::Instant::now();
        assert!(send_cancel(&mut stdin, 9).await);
        assert!(drain_reply(&mut stdout, 9, CANCEL_GRACE).await);
        assert!(started.elapsed() < Duration::from_millis(500));
        let cancel: serde_json::Value =
            serde_json::from_str(&sidecar.await.unwrap().unwrap()).unwrap();
        assert_eq!(cancel, serde_json::json!({ "type": "cancel", "id": 9 }));
    }

    #[tokio::test]
    async fn a_sidecar_that_does_not_stop_is_given_up_after_the_grace() {
        let (mut stdin, mut stdout, _sidecar) = fake_sidecar(None);
        let grace = Duration::from_millis(200);
        let started = std::time::Instant::now();
        assert!(send_cancel(&mut stdin, 9).await);
        assert!(!drain_reply(&mut stdout, 9, grace).await);
        let waited = started.elapsed();
        assert!(
            waited >= grace && waited < grace + Duration::from_millis(300),
            "{waited:?}"
        );
    }

    #[tokio::test]
    async fn abort_sets_flag_and_is_consumed() {
        let client = GpuSidecarClient::new();

        tokio::time::timeout(Duration::from_secs(1), client.abort_active_process())
            .await
            .expect("idle abort should not wait for the full timeout");

        assert!(!client.abort_pending());
    }

    #[test]
    fn a_stale_abort_leaves_the_current_request_alone() {
        let client = GpuSidecarClient::new();
        let older_take = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let current_take = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let _request = client.begin_request(Some(current_take.clone()));

        assert!(!client.abort_request(&older_take));
        assert!(!client.abort_pending());
        assert!(client.is_serving(&current_take));
    }

    #[tokio::test]
    async fn the_owners_abort_stops_its_request() {
        let client = Arc::new(GpuSidecarClient::new());
        let current_take = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let _request = client.begin_request(Some(current_take.clone()));
        let waiter_client = Arc::clone(&client);
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let waiter = tokio::spawn(async move {
            let notified = waiter_client.abort_notified_for_test();
            ready_tx.send(()).unwrap();
            notified.await;
        });
        ready_rx.await.unwrap();

        assert!(client.abort_request(&current_take));
        assert!(client.abort_pending());
        tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("the in-flight request is woken to abort")
            .unwrap();
    }

    #[test]
    fn a_request_whose_owner_was_already_cancelled_aborts_at_admission() {
        let client = GpuSidecarClient::new();
        let take = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let _request = client.admit(Some(take));
        assert!(client.abort_pending());

        let next = GpuSidecarClient::new();
        let _request = next.admit(Some(Arc::new(std::sync::atomic::AtomicBool::new(false))));
        assert!(!next.abort_pending());
    }

    /// A stand-in child: `stops` says whether it answers a cancel in time.
    struct FakeChild {
        stops: bool,
        asked: Asked,
    }

    impl StopInPlace for FakeChild {
        async fn stop_in_place(&mut self, id: u64, cancel_sent: bool) -> bool {
            self.asked.lock().unwrap().push((id, cancel_sent));
            tokio::time::sleep(Duration::from_millis(20)).await;
            self.stops
        }
    }

    type Asked = Arc<std::sync::Mutex<Vec<(u64, bool)>>>;
    type FakeProcess = Arc<tokio::sync::Mutex<Option<FakeChild>>>;

    fn fake(stops: bool) -> (FakeProcess, Asked) {
        let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
        let child = FakeChild {
            stops,
            asked: asked.clone(),
        };
        (Arc::new(tokio::sync::Mutex::new(Some(child))), asked)
    }

    /// Abandon a request whose task is aborted while it is `in_flight`.
    async fn abandon(process: &FakeProcess, in_flight: InFlight) {
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let process = process.clone();
        let abandoned = async move {
            let mut lease = ProcessLease::new(process.lock_owned().await);
            lease.in_flight = in_flight;
            entered_tx.send(()).unwrap();
            std::future::pending::<()>().await;
        };
        tokio::select! {
            _ = abandoned => unreachable!(),
            _ = entered_rx => {}
        }
    }

    #[tokio::test]
    async fn an_abandoned_request_discards_the_process_it_was_waiting_on() {
        let (process, asked) = fake(true);
        abandon(&process, InFlight::Unstoppable).await;
        assert!(
            process.lock().await.is_none(),
            "take B never inherits A's child"
        );
        assert!(asked.lock().unwrap().is_empty());

        let (finished, _) = fake(true);
        drop(ProcessLease::new(finished.clone().lock_owned().await));
        assert!(
            finished.lock().await.is_some(),
            "a completed request keeps the warm process"
        );
    }

    /// The production cancel paths abort the task that owns the request. The
    /// abandoned transcription is still stopped in place, the next request
    /// waits for that stop, and the model stays loaded only when it stopped.
    #[tokio::test]
    async fn an_abandoned_transcription_is_stopped_in_place_before_the_next_request() {
        let (process, asked) = fake(true);
        abandon(&process, InFlight::Transcribing(7)).await;
        assert!(process.lock().await.is_some(), "the warm child is kept");
        assert_eq!(*asked.lock().unwrap(), vec![(7, false)]);

        let (process, asked) = fake(true);
        abandon(&process, InFlight::Cancelling(8)).await;
        assert!(process.lock().await.is_some());
        assert_eq!(
            *asked.lock().unwrap(),
            vec![(8, true)],
            "the cancel is not sent twice"
        );

        let (process, _) = fake(false);
        abandon(&process, InFlight::Transcribing(9)).await;
        assert!(
            process.lock().await.is_none(),
            "a child that does not stop never serves the next request"
        );
    }

    #[test]
    fn an_abort_after_its_request_ended_is_a_no_op() {
        let client = GpuSidecarClient::new();
        let older_take = Arc::new(std::sync::atomic::AtomicBool::new(false));
        drop(client.begin_request(Some(older_take.clone())));

        assert!(!client.abort_request(&older_take));
        assert!(!client.abort_pending());
        assert!(!client.is_serving(&older_take));
    }

    #[tokio::test]
    async fn notify_wakes_waiter() {
        let client = Arc::new(GpuSidecarClient::new());
        let waiter_client = Arc::clone(&client);
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let waiter = tokio::spawn(async move {
            let notified = waiter_client.abort_notified_for_test();
            ready_tx
                .send(())
                .expect("waiter readiness signal should send");
            notified.await;
        });

        ready_rx
            .await
            .expect("waiter readiness signal should be received");
        client.abort_active_process().await;

        tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("abort notify should wake waiter")
            .expect("waiter task should complete");
    }

    #[test]
    fn sidecar_search_dirs_do_not_traverse_parent_directories() {
        let dirs = sidecar_search_dirs(
            Some(PathBuf::from("/opt/Voicetypr/resources")),
            Some(PathBuf::from("/opt/Voicetypr/voicetypr.exe")),
            None,
        );

        assert!(dirs.contains(&PathBuf::from("/opt/Voicetypr/resources")));
        assert!(dirs.contains(&PathBuf::from(
            "/opt/Voicetypr/resources/sidecar/whisper-vulkan/dist"
        )));
        assert!(dirs.contains(&PathBuf::from("/opt/Voicetypr")));
        assert!(!dirs.contains(&PathBuf::from("/opt")));
        assert!(!dirs.contains(&PathBuf::from("/")));
    }

    #[test]
    fn transcribe_requests_use_duration_based_timeout() {
        let probe = SidecarRequest::Probe {
            id: 1,
            model_path: "model.bin",
        };
        let transcribe = SidecarRequest::Transcribe {
            id: 2,
            model_path: "model.bin",
            audio_path: "missing-audio.wav",
            language: None,
            translate: false,
            initial_prompt: None,
        };

        assert_eq!(probe.response_timeout(), CONTROL_REQUEST_TIMEOUT);
        assert_eq!(transcribe.response_timeout(), DEFAULT_TRANSCRIPTION_TIMEOUT);
        // No audio_ctx is sent: the sidecar's stock params retain full context.
        assert!(serde_json::to_value(&transcribe)
            .unwrap()
            .get("audio_ctx")
            .is_none());
    }

    #[test]
    fn vulkan_decoder_leaves_audio_context_at_stock_default() {
        let source = include_str!("../../../sidecar/whisper-vulkan/src/main.rs");
        let body = source
            .split("fn transcribe_with_context(")
            .nth(1)
            .unwrap()
            .split("fn load_audio_16khz_mono(")
            .next()
            .unwrap();
        assert!(!body.contains(".set_audio_ctx("));
    }

    #[test]
    fn transcription_timeout_scales_with_audio_duration_and_stays_bounded() {
        assert_eq!(
            transcription_timeout_for_duration(1.0),
            std::time::Duration::from_secs(MIN_TRANSCRIPTION_TIMEOUT_SECS)
        );
        assert_eq!(
            transcription_timeout_for_duration(600.0),
            std::time::Duration::from_secs(MAX_TRANSCRIPTION_TIMEOUT_SECS)
        );
    }

    #[test]
    fn should_attempt_vulkan_warm_on_preload_respects_mode_and_prior_failure() {
        assert!(!should_attempt_vulkan_warm_on_preload("cpu", None));
        assert!(!should_attempt_vulkan_warm_on_preload("cpu", Some(true)));
        assert!(should_attempt_vulkan_warm_on_preload("gpu", None));
        assert!(should_attempt_vulkan_warm_on_preload("gpu", Some(false)));
        assert!(should_attempt_vulkan_warm_on_preload("auto", None));
        assert!(should_attempt_vulkan_warm_on_preload("auto", Some(true)));
        assert!(!should_attempt_vulkan_warm_on_preload("auto", Some(false)));
    }

    #[test]
    fn gpu_error_classifier_reports_missing_vulkan_loader() {
        let diagnostic = classify_gpu_error(
            "Vulkan loader missing: install or update your NVIDIA, AMD, or Intel graphics driver so vulkan-1.dll is available.",
        );

        assert_eq!(diagnostic.code, "vulkan_loader_missing");
        assert_eq!(diagnostic.action, "update_graphics_driver");
        assert!(diagnostic.message.contains("NVIDIA, AMD, or Intel"));
    }

    #[test]
    fn gpu_error_classifier_separates_packaging_from_protocol_errors() {
        let missing_sidecar =
            classify_gpu_error("Whisper Vulkan sidecar not found. Searched: C:\\app\\missing.exe");
        assert_eq!(missing_sidecar.code, "sidecar_missing");
        assert_eq!(missing_sidecar.action, "report_bug");

        let protocol = classify_gpu_error(
            "failed to parse Vulkan sidecar response: expected value; response_bytes=4",
        );
        assert_eq!(protocol.code, "sidecar_protocol_error");
        assert_eq!(protocol.action, "report_bug");
    }

    #[test]
    fn gpu_error_classifier_maps_runtime_failures_to_driver_guidance() {
        let no_device = classify_gpu_error("probe_failed: no Vulkan device available");
        assert_eq!(no_device.code, "vulkan_device_missing");
        assert_eq!(no_device.action, "update_graphics_driver");

        let init_failed = classify_gpu_error("context_failed: vkCreateInstance returned -9");
        assert_eq!(init_failed.code, "driver_or_runtime_failed");
        assert_eq!(init_failed.action, "update_graphics_driver");

        let timeout = classify_gpu_error("Vulkan sidecar request timed out");

        let unknown_io = classify_gpu_error("failed to read model header");
        assert_eq!(unknown_io.code, "gpu_failed");
        assert_eq!(unknown_io.action, "use_cpu");
        assert_eq!(timeout.code, "sidecar_timeout");
        assert_eq!(timeout.action, "use_cpu");
    }

    #[test]
    fn sidecar_timing_responses_deserialize_from_json_numbers() {
        let probe = serde_json::from_str::<SidecarResponse>(
            r#"{"type":"probe","id":7,"ok":true,"backend":"vulkan","load_time_ms":123}"#,
        )
        .expect("probe response should parse");
        assert!(matches!(
            probe,
            SidecarResponse::Probe {
                id: 7,
                load_time_ms: 123,
                ..
            }
        ));

        let transcription = serde_json::from_str::<SidecarResponse>(
            r#"{"type":"transcription","id":8,"ok":true,"backend":"vulkan","text":"hello","transcript_language":"en","segments":[{"start":0.0,"end":1.5,"text":"hello"}],"audio_duration_ms":1500,"processing_duration_ms":456}"#,
        )
        .expect("transcription response should parse");
        assert!(matches!(
            transcription,
            SidecarResponse::Transcription {
                id: 8,
                processing_duration_ms: 456,
                audio_duration_ms: 1500,
                ..
            }
        ));
    }

    #[test]
    fn sidecar_segments_map_to_transcription_segments_without_speaker_id() {
        let segments = sidecar_segments_to_transcription_segments(vec![SidecarSegment {
            start: 0.5,
            end: 2.25,
            text: "hello".to_string(),
        }]);

        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].text, "hello");
        assert_eq!(segments[0].start_ms, Some(500));
        assert_eq!(segments[0].end_ms, Some(2250));
        assert_eq!(segments[0].speaker_id, None);
    }

    #[test]
    fn seconds_to_duration_ms_rejects_invalid_values() {
        assert_eq!(seconds_to_duration_ms(-1.0), None);
        assert_eq!(seconds_to_duration_ms(f64::NAN), None);
        assert_eq!(seconds_to_duration_ms(0.0), Some(0));
    }
}
