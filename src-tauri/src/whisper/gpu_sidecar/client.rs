#![cfg_attr(not(target_os = "windows"), allow(dead_code, unused_imports))]

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tauri::async_runtime::{Mutex as AsyncMutex, RwLock as AsyncRwLock};
use tauri::AppHandle;

use super::diagnostics::{classify_gpu_error, is_permanent_gpu_refusal_code};
use super::process::{
    send_cancel, GpuSidecarProcess, InFlight, ProcessLease, StopInPlace, CANCEL_GRACE,
};
use super::protocol::{
    sidecar_error, sidecar_segments_to_transcription_segments, SidecarRequest, SidecarResponse,
};
use crate::whisper::transcriber::{WhisperTranscriptionOutput, WhisperTranscriptionTimings};

pub(crate) const SIDECAR_ABORT_ERROR: &str = "Vulkan sidecar request aborted";

/// How long a cancel waits for the sidecar lock before giving up on reaping.
const REAP_LOCK_WAIT: Duration = Duration::from_millis(250);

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
    pub(super) process: Arc<AsyncMutex<Option<GpuSidecarProcess>>>,
    status: AsyncRwLock<AccelerationRuntimeStatus>,
    abort_requested: AtomicBool,
    abort_notify: tokio::sync::Notify,
    active_owner: std::sync::Mutex<Option<Arc<AtomicBool>>>,
    /// Permanent session refusal latch set when the GPU is missing/unsuitable
    /// or the CPU lacks required Whisper ISA extensions. Once latched, GPU
    /// attempts are skipped even in `gpu` mode so we never retry or spam
    /// fallback toasts on every take.
    refusal_latched: AtomicBool,
}

/// Marks whose request holds the sidecar; clears it however the request ends.
pub(super) struct ActiveRequest<'a>(&'a GpuSidecarClient);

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
            refusal_latched: AtomicBool::new(false),
        }
    }

    /// True once a permanent refusal (`no_suitable_gpu`, `gpu_unsuitable`, or
    /// `cpu_isa_unsupported`) has been latched for this session.
    pub fn is_permanently_refused(&self) -> bool {
        self.refusal_latched.load(Ordering::SeqCst)
    }

    fn active_owner(&self) -> std::sync::MutexGuard<'_, Option<Arc<AtomicBool>>> {
        self.active_owner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn begin_request(&self, owner: Option<Arc<AtomicBool>>) -> ActiveRequest<'_> {
        *self.active_owner() = owner;
        ActiveRequest(self)
    }

    /// Start a request: clear any older abort, publish the owner, then look at
    /// its flag. A cancel landing before publication is seen here; one landing
    /// after it finds the owner and signals the abort.
    pub(super) fn admit(&self, owner: Option<Arc<AtomicBool>>) -> ActiveRequest<'_> {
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
        if self.is_permanently_refused() {
            // Preserve the latched refusal status and `gpu_available = Some(false)`
            // so slow/incompatible GPU machines keep CPU-friendly routing.
            let mut status = self.status.write().await;
            status.mode = mode.to_string();
            status.effective_backend = "cpu".to_string();
            status.gpu_available = Some(false);
            return;
        }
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
        if !should_attempt_vulkan_warm_on_preload_with_refusal(
            mode,
            gpu_available,
            self.is_permanently_refused(),
        ) {
            log::debug!(
                "Skipping Vulkan sidecar warm on preload (mode={mode}, gpu_available={gpu_available:?}, refused={})",
                self.is_permanently_refused()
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
        if self.is_permanently_refused() {
            return Err(self.latched_refusal_error().await);
        }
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
                probe_encode_ms,
                ..
            }) => {
                let message = match probe_encode_ms {
                    Some(encode_ms) => format!(
                        "GPU acceleration is available (model loaded in {load_time_ms}ms, warm encode {encode_ms}ms)."
                    ),
                    None => format!(
                        "GPU acceleration is available (model loaded in {load_time_ms}ms)."
                    ),
                };
                *self.status.write().await = AccelerationRuntimeStatus {
                    mode: mode.to_string(),
                    effective_backend: backend,
                    gpu_available: Some(true),
                    message,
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
        if self.is_permanently_refused() {
            return Err(self.latched_refusal_error().await);
        }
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
                if code == "context_failed" || is_permanent_gpu_refusal_code(&code) {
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
        crate::whisper::ensure_cpu_supported()?;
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

    async fn latched_refusal_error(&self) -> String {
        let status = self.status.read().await;
        status
            .last_error
            .clone()
            .unwrap_or_else(|| status.message.clone())
    }

    pub(super) async fn record_gpu_error(&self, mode: &str, error: &str) {
        let diagnostic = classify_gpu_error(error);
        if is_permanent_gpu_refusal_code(diagnostic.code) {
            self.refusal_latched.store(true, Ordering::SeqCst);
        }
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
    pub(super) fn abort_pending(&self) -> bool {
        self.abort_requested.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    pub(super) fn abort_notified_for_test(&self) -> impl std::future::Future<Output = ()> + '_ {
        self.abort_notify.notified()
    }
}

/// Whether preload should spawn/probe the Vulkan sidecar for the given acceleration mode.
#[cfg(test)]
pub(crate) fn should_attempt_vulkan_warm_on_preload(
    mode: &str,
    gpu_available: Option<bool>,
) -> bool {
    should_attempt_vulkan_warm_on_preload_with_refusal(mode, gpu_available, false)
}

pub(crate) fn should_attempt_vulkan_warm_on_preload_with_refusal(
    mode: &str,
    gpu_available: Option<bool>,
    permanently_refused: bool,
) -> bool {
    if permanently_refused || mode == "cpu" {
        return false;
    }
    if mode == "auto" && gpu_available == Some(false) {
        return false;
    }
    true
}
