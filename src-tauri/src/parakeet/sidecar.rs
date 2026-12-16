#![allow(dead_code)]

use super::error::ParakeetError;
use super::messages::{
    ParakeetCommand, ParakeetResponse, ParakeetStreamConfig, ParakeetStreamEngine,
};
use crate::utils::ring_log::redact_all_paths;
use base64::{engine::general_purpose, Engine as _};
use log::{debug, error, warn};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::async_runtime::{Receiver, RwLock};
use tauri::AppHandle;
use tauri_plugin_shell::{process::CommandEvent, ShellExt};
use tokio::io::AsyncWriteExt;
use tokio::process::Child;
use tokio::sync::OwnedRwLockWriteGuard;

use crate::utils::logger::log_performance;

mod coverage;
pub use coverage::ParakeetStreamFinalReport;
use coverage::{StreamCoverage, StreamEnd};

const STREAM_INACTIVITY_TIMEOUT: Duration = Duration::from_secs(30);
const STREAM_FINALIZE_TIMEOUT: Duration = Duration::from_secs(30);
const STREAM_OPEN_TIMEOUT: Duration = Duration::from_secs(30);
const STREAM_WRITE_TIMEOUT: Duration = Duration::from_secs(1);
/// Bounded queue for cosmetic preview PCM only. Chunks typically arrive every
/// ~100–320 ms (see `chunk_ms` / preview cadence); capacity 64 keeps ~6–20 s of
/// preview backlog without unbounded RAM growth while the sidecar drains stdin.
const STREAM_PREVIEW_CHUNK_CHANNEL_CAPACITY: usize = 64;
/// Terminal finalize/cancel signals use a separate channel so they are not stuck
/// behind a full preview chunk queue.
const STREAM_TERMINAL_CONTROL_CHANNEL_CAPACITY: usize = 8;

#[derive(Debug, Clone)]
pub struct ParakeetStreamPartial {
    pub text: String,
    pub is_confirmed: bool,
    pub confidence: Option<f32>,
}

/// Ack for one `stream_warm`: the warm's ms, or `None` when it did not run.
type StreamWarmAck = tokio::sync::oneshot::Sender<Option<u64>>;
pub(super) type StreamActive = Arc<dyn Fn() -> bool + Send + Sync>;

pub struct ParakeetStreamHandle {
    coverage: StreamCoverage,
    chunk_tx: tokio::sync::mpsc::Sender<Vec<i16>>,
    terminal_tx: tokio::sync::mpsc::Sender<StreamTerminalControl>,
    warm_tx: tokio::sync::mpsc::Sender<StreamWarmAck>,
    stream_finalizing: Arc<AtomicBool>,
    final_rx: tokio::sync::Mutex<
        Option<tokio::sync::oneshot::Receiver<Result<StreamEnd, ParakeetError>>>,
    >,
}

#[cfg_attr(target_os = "windows", allow(dead_code))]
#[derive(Clone)]
pub(crate) struct StreamWarmer {
    warm_tx: tokio::sync::mpsc::Sender<StreamWarmAck>,
    stream_finalizing: Arc<AtomicBool>,
}

#[cfg_attr(target_os = "windows", allow(dead_code))]
impl StreamWarmer {
    /// The stream still takes audio: not finalizing, cancelled or ended.
    pub(crate) fn open(&self) -> bool {
        !self.stream_finalizing.load(Ordering::SeqCst) && !self.warm_tx.is_closed()
    }

    /// Resolves when the sidecar ran the warm, skipped it, or the stream ended.
    pub(crate) async fn warm(&self) -> Option<u64> {
        let (ack, done) = tokio::sync::oneshot::channel();
        self.warm_tx.try_send(ack).ok()?;
        done.await.ok().flatten()
    }
}

#[derive(Debug, PartialEq, Eq)]
enum StreamTerminalControl {
    Finalize,
    Cancel,
}

pub struct ParakeetStreamOpenRequest {
    pub app: AppHandle,
    pub model_id: String,
    pub model_version: Option<String>,
    pub language: Option<String>,
    pub sample_rate: u32,
    pub channels: u16,
    pub engine: ParakeetStreamEngine,
    pub chunk_ms: Option<u16>,
    pub config: Option<ParakeetStreamConfig>,
    pub warm: bool,
    pub(super) active: Option<StreamActive>,
}

impl ParakeetStreamHandle {
    pub fn send_chunk(&self, samples: &[i16]) -> Result<(), ParakeetError> {
        use tokio::sync::mpsc::error::TrySendError;

        let count = samples.len() as u64;
        let terminated = if self.stream_finalizing.load(Ordering::SeqCst) {
            true
        } else {
            match self.chunk_tx.try_send(samples.to_vec()) {
                Ok(()) => {
                    self.coverage
                        .accepted_samples
                        .fetch_add(count, Ordering::Relaxed);
                    return Ok(());
                }
                Err(TrySendError::Full(_)) => false,
                Err(TrySendError::Closed(_)) => true,
            }
        };
        self.coverage.dropped_chunks.fetch_add(1, Ordering::Relaxed);
        self.coverage
            .dropped_samples
            .fetch_add(count, Ordering::Relaxed);
        if terminated {
            Err(ParakeetError::Terminated)
        } else {
            // Preview remains usable; the final report invalidates coverage.
            Ok(())
        }
    }

    /// Asks the sidecar for one keep-warm between this stream's live decodes.
    #[cfg_attr(target_os = "windows", allow(dead_code))]
    pub(crate) fn warmer(&self) -> StreamWarmer {
        StreamWarmer {
            warm_tx: self.warm_tx.clone(),
            stream_finalizing: self.stream_finalizing.clone(),
        }
    }

    pub async fn finalize(&self) -> Result<String, ParakeetError> {
        self.finish().await.map(|end| end.text)
    }

    async fn finish(&self) -> Result<StreamEnd, ParakeetError> {
        let Some(rx) = self.final_rx.lock().await.take() else {
            return Err(ParakeetError::SidecarError {
                code: "stream_already_finalized".to_string(),
                message: "Stream finalization was already requested".to_string(),
            });
        };
        self.stream_finalizing.store(true, Ordering::SeqCst);
        self.terminal_tx
            .send(StreamTerminalControl::Finalize)
            .await
            .map_err(|_| ParakeetError::Terminated)?;
        match tokio::time::timeout(STREAM_FINALIZE_TIMEOUT, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(ParakeetError::Terminated),
            Err(_) => Err(ParakeetError::Timeout {
                operation: "finalize_stream".to_string(),
                timeout_secs: STREAM_FINALIZE_TIMEOUT.as_secs(),
            }),
        }
    }

    pub fn cancel(&self) {
        self.stream_finalizing.store(true, Ordering::SeqCst);
        let _ = self.terminal_tx.try_send(StreamTerminalControl::Cancel);
    }
}

impl Drop for ParakeetStreamHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Every preview chunk already accepted into the bounded queue, in FIFO order,
/// before `FinalizeStream` is written to the sidecar.
fn drain_buffered_preview_chunks(
    chunk_rx: &mut tokio::sync::mpsc::Receiver<Vec<i16>>,
) -> Vec<Vec<i16>> {
    let mut drained = Vec::new();
    while let Ok(samples) = chunk_rx.try_recv() {
        drained.push(samples);
    }
    drained
}

/// Sidecar writes for a finalize terminal signal: all buffered preview chunks, then finalize.
fn finalize_terminal_command_sequence(
    chunk_rx: &mut tokio::sync::mpsc::Receiver<Vec<i16>>,
) -> Vec<ParakeetCommand> {
    drain_buffered_preview_chunks(chunk_rx)
        .into_iter()
        .map(|samples| ParakeetCommand::AudioChunk {
            pcm_b64: encode_i16_le_base64(&samples),
        })
        .chain(std::iter::once(ParakeetCommand::FinalizeStream {}))
        .collect()
}

fn extract_json_payload(raw: &str) -> Option<&str> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    (start < end).then_some(&raw[start..=end])
}

fn parse_response_line(raw: &str) -> Result<ParakeetResponse, ParakeetError> {
    parse_unscrubbed_response_line(raw).map(|response| match response {
        ParakeetResponse::Error {
            code,
            message,
            details,
        } => ParakeetResponse::Error {
            code,
            message: redact_all_paths(&message),
            details,
        },
        ParakeetResponse::Warmed { warmed, ms, error } => ParakeetResponse::Warmed {
            warmed,
            ms,
            error: error.as_deref().map(redact_all_paths),
        },
        other => other,
    })
}

fn parse_unscrubbed_response_line(raw: &str) -> Result<ParakeetResponse, ParakeetError> {
    match serde_json::from_str::<ParakeetResponse>(raw) {
        Ok(response) => Ok(response),
        Err(_) => {
            let Some(payload) = extract_json_payload(raw) else {
                return Err(ParakeetError::InvalidResponse);
            };
            match serde_json::from_str::<ParakeetResponse>(payload) {
                Ok(response) => {
                    debug!("Recovered Parakeet response from a noisy sidecar line");
                    Ok(response)
                }
                Err(_) => Err(ParakeetError::InvalidResponse),
            }
        }
    }
}

fn log_parakeet_stderr(raw: &str) {
    let lower = raw.to_ascii_lowercase();
    let looks_like_error = lower.contains("error")
        || lower.contains("fail")
        || lower.contains("rate limit")
        || lower.contains("huggingface")
        || raw.contains('❌');
    let line = &redact_all_paths(raw);
    if is_benign_coreml_shape_probe(raw) {
        log::info!(
            "Parakeet sidecar: Core ML shape probe emitted a benign diagnostic; model loading continued"
        );
    // The sidecar writes no recognized text to stderr, and each line is cut at
    // its first path-like token before it is logged, so its diagnostics
    // stay in the log: without them a Parakeet failure cannot be diagnosed.
    } else if looks_like_error {
        warn!("Parakeet sidecar: {}", line);
    } else {
        log::info!("Parakeet sidecar: {}", line);
    }
}

fn response_from_command_event(
    event: CommandEvent,
) -> Result<Option<ParakeetResponse>, ParakeetError> {
    let (line_bytes, from_stdout) = match event {
        CommandEvent::Stdout(line) => (line, true),
        CommandEvent::Stderr(line) => (line, false),
        CommandEvent::Terminated(payload) => {
            error!(
                "Parakeet sidecar terminated unexpectedly code={:?}",
                payload.code
            );
            return Err(ParakeetError::Terminated);
        }
        CommandEvent::Error(err) => {
            error!("Error from Parakeet sidecar pipe: {err}");
            return Err(ParakeetError::SpawnError(err));
        }
        _ => return Ok(None),
    };

    let text = String::from_utf8_lossy(&line_bytes);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }

    match parse_response_line(trimmed) {
        Ok(response) => Ok(Some(response)),
        Err(err) => {
            if from_stdout {
                error!(
                    "Failed to parse Parakeet sidecar stdout protocol line ({} bytes)",
                    trimmed.len()
                );
                Err(err)
            } else {
                log_parakeet_stderr(trimmed);
                Ok(None)
            }
        }
    }
}

fn encode_i16_le_base64(samples: &[i16]) -> String {
    let mut bytes = Vec::with_capacity(samples.len() * 2);
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    general_purpose::STANDARD.encode(bytes)
}

async fn request_with_timeout<F>(
    operation: String,
    timeout_secs: u64,
    timeout: Duration,
    request: F,
) -> Result<ParakeetResponse, ParakeetError>
where
    F: std::future::Future<Output = Result<ParakeetResponse, ParakeetError>>,
{
    match tokio::time::timeout(timeout, request).await {
        Ok(result) => result,
        Err(_) => Err(ParakeetError::Timeout {
            operation,
            timeout_secs,
        }),
    }
}

async fn timed_request<F>(
    command: &ParakeetCommand,
    request: F,
) -> Result<ParakeetResponse, ParakeetError>
where
    F: std::future::Future<Output = Result<ParakeetResponse, ParakeetError>>,
{
    let operation = command.operation_name().to_string();
    let timeout_secs = command.request_timeout_secs();
    request_with_timeout(
        operation,
        timeout_secs,
        Duration::from_secs(timeout_secs),
        request,
    )
    .await
}

/// Cancellable command dispatch shared by
/// [`ParakeetClient::send_with_progress_and_cancel`]: runs the first attempt,
/// and on `Terminated` (when the user did NOT cancel) respawns and retries once.
/// EVERY attempt is wrapped in [`timed_request`] — including the cancel-flag
/// path — so a sidecar that stays alive but stops responding still hits the
/// command deadline instead of hanging forever.
///
/// `make_request(is_retry, cancel)` produces the deadline-bounded sidecar
/// future (or a stand-in under test); the caller owns sidecar lifecycle around
/// it. Extracted so the deadline-on-cancel-path invariant is unit-testable
/// without spawning a real process.
async fn dispatch_cancellable<F, Fut>(
    command: &ParakeetCommand,
    cancel_flag: Option<Arc<AtomicBool>>,
    mut make_request: F,
) -> Result<ParakeetResponse, ParakeetError>
where
    F: FnMut(bool, Option<Arc<AtomicBool>>) -> Fut,
    Fut: std::future::Future<Output = Result<ParakeetResponse, ParakeetError>>,
{
    // First attempt — always deadline-bounded, even with a cancel flag. This was
    // the bug: the cancel path used to call the sidecar directly, so a live but
    // unresponsive sidecar could hang indefinitely while still polling cancel.
    let response = timed_request(command, make_request(false, cancel_flag.clone())).await;
    match response {
        Err(ParakeetError::Terminated)
            if !cancel_flag
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::Relaxed)) =>
        {
            // The sidecar died but the user did not cancel: respawn once and
            // retry. The retry shared the same bug class, so it is bounded too.
            timed_request(command, make_request(true, cancel_flag.clone())).await
        }
        other => other,
    }
}

pub struct ParakeetSidecar {
    rx: Receiver<CommandEvent>,
    child: Option<Child>,
    /// Core ML `(model_id, model_version)` confirmed loaded in this live child.
    /// Updated ONLY while holding `ParakeetClient.inner`'s write lock, and
    /// destroyed automatically whenever the child is retired or replaced.
    #[cfg_attr(
        not(any(all(test, unix), all(target_os = "macos", target_arch = "aarch64"))),
        allow(dead_code)
    )]
    loaded_model: Option<(String, Option<String>)>,
}

impl ParakeetSidecar {
    fn command_invalidates_loaded_model(command: &ParakeetCommand) -> bool {
        matches!(
            command,
            ParakeetCommand::LoadModel { .. }
                | ParakeetCommand::UnloadModel {}
                | ParakeetCommand::DeleteModel { .. }
                | ParakeetCommand::Shutdown {}
        )
    }
}

pub(crate) fn validate_load_response(
    response: &ParakeetResponse,
    expected_id: &str,
    expected_version: Option<&str>,
) -> Result<(), ParakeetError> {
    match response {
        ParakeetResponse::Ok { .. } => Ok(()),
        ParakeetResponse::Status {
            loaded_model,
            model_version,
            ..
        } => {
            let ok = match (
                loaded_model.as_deref(),
                model_version.as_deref(),
                expected_version,
            ) {
                (Some(id), mv, Some(expected_v)) if mv == Some(expected_v) => {
                    id == expected_id
                        || id == format!("{expected_id}-{expected_v}")
                        || id.starts_with(expected_id)
                }
                (Some(id), _, None) => id == expected_id || id.starts_with(expected_id),
                _ => false,
            };
            if ok {
                Ok(())
            } else {
                Err(ParakeetError::SidecarError {
                    code: "load_mismatch".to_string(),
                    message: format!(
                        "Sidecar loaded '{:?}' (version {:?}) but '{}' (version {:?}) was requested",
                        loaded_model, model_version, expected_id, expected_version
                    ),
                })
            }
        }
        ParakeetResponse::Error { code, message, .. } => Err(ParakeetError::SidecarError {
            code: code.clone(),
            message: message.clone(),
        }),
        _ => Err(ParakeetError::SidecarError {
            code: "unexpected_response".to_string(),
            message: "Unexpected response from sidecar".to_string(),
        }),
    }
}

#[cfg(all(test, unix))]
mod blocked_preview_tests;
#[cfg(any(all(test, unix), all(target_os = "macos", target_arch = "aarch64")))]
mod coreml_slot;
mod transport;

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(crate) use coreml_slot::CoremlLoadPhase;

impl ParakeetSidecar {
    pub async fn spawn(app: &AppHandle, binary_name: &str) -> Result<Self, ParakeetError> {
        let spawn_start = Instant::now();
        // In Tauri v2, use the shell plugin and pass just the filename.
        // The externalBin entry in tauri.conf.json must include this binary.
        let command = app
            .shell()
            .sidecar(binary_name)
            .map_err(|e| ParakeetError::SpawnError(e.to_string()))?;
        let sidecar = Self::start(command.into())?;
        log_performance(
            "PARAKEET_SPAWN",
            spawn_start.elapsed().as_millis() as u64,
            Some(&format!("binary={binary_name}")),
        );

        log::info!(
            "Spawned Parakeet sidecar pid={} name={}",
            sidecar
                .child
                .as_ref()
                .and_then(Child::id)
                .unwrap_or_default(),
            binary_name
        );
        Ok(sidecar)
    }

    pub async fn request(
        &mut self,
        command: &ParakeetCommand,
    ) -> Result<ParakeetResponse, ParakeetError> {
        self.request_with_progress_and_cancel(command, None::<&mut fn(f32, Option<&str>)>, None)
            .await
    }

    async fn write_command(&mut self, command: &ParakeetCommand) -> Result<(), ParakeetError> {
        let mut payload = serde_json::to_vec(command)?;
        payload.push(b'\n');
        self.child
            .as_mut()
            .and_then(|child| child.stdin.as_mut())
            .ok_or(ParakeetError::Terminated)?
            .write_all(&payload)
            .await
            .map_err(|_| {
                warn!("Parakeet sidecar stdin closed; treating the child as terminated");
                ParakeetError::Terminated
            })
    }

    async fn write_stream_commands(
        &mut self,
        commands: &[ParakeetCommand],
    ) -> Result<(), ParakeetError> {
        tokio::time::timeout(STREAM_WRITE_TIMEOUT, async {
            for command in commands {
                self.write_command(command).await?;
            }
            Ok(())
        })
        .await
        .map_err(|_| ParakeetError::Timeout {
            operation: "stream_write".into(),
            timeout_secs: STREAM_WRITE_TIMEOUT.as_secs(),
        })?
    }

    async fn write_warm(
        &mut self,
        command: &ParakeetCommand,
        active: impl Fn() -> bool,
    ) -> Result<bool, ParakeetError> {
        let mut payload = serde_json::to_vec(command)?;
        payload.push(b'\n');
        let stdin = self
            .child
            .as_mut()
            .and_then(|child| child.stdin.as_mut())
            .ok_or(ParakeetError::Terminated)?;
        tokio::time::timeout(
            STREAM_WRITE_TIMEOUT,
            transport::write_while_active(stdin, &payload, active),
        )
        .await
        .map_err(|_| ParakeetError::Timeout {
            operation: command.operation_name().into(),
            timeout_secs: STREAM_WRITE_TIMEOUT.as_secs(),
        })?
    }

    async fn next_protocol_response(&mut self) -> Result<ParakeetResponse, ParakeetError> {
        loop {
            let Some(event) = self.rx.recv().await else {
                return Err(ParakeetError::Terminated);
            };

            let (line_bytes, from_stdout) = match event {
                CommandEvent::Stdout(line) => (line, true),
                CommandEvent::Stderr(line) => (line, false),
                CommandEvent::Terminated(payload) => {
                    error!(
                        "Parakeet sidecar terminated unexpectedly code={:?}",
                        payload.code
                    );
                    return Err(ParakeetError::Terminated);
                }
                CommandEvent::Error(err) => {
                    error!("Error from Parakeet sidecar pipe: {err}");
                    return Err(ParakeetError::SpawnError(err));
                }
                _ => continue,
            };

            let text = String::from_utf8_lossy(&line_bytes);
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }

            match parse_response_line(trimmed) {
                Ok(response) => return Ok(response),
                Err(err) => {
                    if from_stdout {
                        error!(
                            "Failed to parse Parakeet sidecar stdout protocol line ({} bytes)",
                            trimmed.len()
                        );
                        return Err(err);
                    }
                    log_parakeet_stderr(trimmed);
                }
            }
        }
    }

    pub async fn request_with_progress_and_cancel<F>(
        &mut self,
        command: &ParakeetCommand,
        progress_callback: Option<&mut F>,
        cancel_flag: Option<Arc<AtomicBool>>,
    ) -> Result<ParakeetResponse, ParakeetError>
    where
        F: FnMut(f32, Option<&str>),
    {
        if let Some(cancel) = &cancel_flag {
            tokio::select! {
                result = self.write_command(command) => result?,
                () = async {
                    while !cancel.load(Ordering::Relaxed) {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                } => return Err(cancelled_error()),
            }
        } else {
            self.write_command(command).await?;
        }
        self.read_response(progress_callback, cancel_flag).await
    }

    async fn read_response<F: FnMut(f32, Option<&str>)>(
        &mut self,
        mut progress_callback: Option<&mut F>,
        cancel_flag: Option<Arc<AtomicBool>>,
    ) -> Result<ParakeetResponse, ParakeetError> {
        loop {
            if cancel_flag
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::Relaxed))
            {
                self.child.take();
                return Err(ParakeetError::SidecarError {
                    code: "cancelled".to_string(),
                    message: "Cancelled by user".to_string(),
                });
            }

            let event = if cancel_flag.is_some() {
                tokio::select! {
                    event = self.rx.recv() => event,
                    _ = tokio::time::sleep(Duration::from_millis(100)) => continue,
                }
            } else {
                self.rx.recv().await
            };

            let Some(event) = event else {
                break;
            };

            let (line_bytes, from_stdout) = match event {
                CommandEvent::Stdout(line) => (line, true),
                CommandEvent::Stderr(line) => (line, false),
                CommandEvent::Terminated(payload) => {
                    error!(
                        "Parakeet sidecar terminated unexpectedly code={:?}",
                        payload.code
                    );
                    return Err(ParakeetError::Terminated);
                }
                CommandEvent::Error(err) => {
                    error!("Error from Parakeet sidecar pipe: {err}");
                    return Err(ParakeetError::SpawnError(err));
                }
                _ => continue,
            };

            let text = String::from_utf8_lossy(&line_bytes);
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }

            // The sidecar redirects stdout->stderr around native CoreML calls, so a
            // protocol response (load/transcribe result or status) can surface on
            // stderr instead of stdout. Parse responses from EITHER stream; a
            // non-protocol stderr line is only a diagnostic log.
            match parse_response_line(trimmed) {
                Ok(ParakeetResponse::Error { code, message, .. }) => {
                    return Err(ParakeetError::SidecarError { code, message });
                }
                Ok(ParakeetResponse::Progress { progress, phase }) => {
                    if let Some(callback) = progress_callback.as_deref_mut() {
                        callback(progress, phase.as_deref());
                    }
                }
                Ok(response) => return Ok(response),
                Err(err) => {
                    if from_stdout {
                        error!(
                            "Failed to parse Parakeet sidecar stdout protocol line ({} bytes)",
                            trimmed.len()
                        );
                        return Err(err);
                    }
                    // FluidAudio writes its REAL download/runtime diagnostics
                    // to stderr (HuggingFace rate-limits, `downloadFailed`,
                    // CoreML errors, …) as plain text, not JSON protocol.
                    // Surface error-looking lines at `warn!`; floor everything
                    // else at `info!` (NOT `trace!`) — the shipped app logs at
                    // info level, so trace lines are invisible in field logs,
                    // which would hide the last thing FluidAudio prints before a
                    // stall. `info` keeps that stall context visible by default.
                    log_parakeet_stderr(trimmed);
                }
            }
        }

        Err(ParakeetError::Terminated)
    }

    pub fn kill(self) {
        if let Some(mut child) = self.child {
            if let Err(err) = child.start_kill() {
                warn!("Failed to kill Parakeet sidecar: {err:?}");
            }
        }
    }
}

/// The sidecar slot owned by one in-flight request. Once the request's command
/// may have reached the child (`armed`), dropping this without a clean reply,
/// including when the whole task is aborted (Escape), retires the child so no
/// later request can read this request's late output.
struct HeldSlot {
    /// Declared before `guard` so the load marker clears before the slot is released.
    loading: Option<LoadingModel>,
    guard: Option<OwnedRwLockWriteGuard<Option<ParakeetSidecar>>>,
    armed: bool,
}

impl Drop for HeldSlot {
    fn drop(&mut self) {
        if self.armed {
            if let Some(guard) = self.guard.as_mut() {
                ParakeetClient::clear_sidecar(guard);
            }
        }
    }
}

fn is_cancelled(cancel: Option<&Arc<AtomicBool>>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
}

fn cancelled_error() -> ParakeetError {
    ParakeetError::SidecarError {
        code: "cancelled".to_string(),
        message: "Cancelled by user".to_string(),
    }
}

/// Waits for the sidecar slot, giving up as soon as the request is cancelled.
async fn acquire_slot(
    inner: Arc<RwLock<Option<ParakeetSidecar>>>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<OwnedRwLockWriteGuard<Option<ParakeetSidecar>>, ParakeetError> {
    let acquire = inner.write_owned();
    tokio::pin!(acquire);
    loop {
        if is_cancelled(cancel) {
            return Err(cancelled_error());
        }
        tokio::select! {
            guard = &mut acquire => return Ok(guard),
            _ = tokio::time::sleep(Duration::from_millis(100)), if cancel.is_some() => {}
        }
    }
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
pub(crate) enum SlotRun {
    Busy,
    Closed,
    NoChild,
    Ran(Result<ParakeetResponse, ParakeetError>),
}

pub struct ParakeetClient {
    binary_name: String,
    inner: Arc<RwLock<Option<ParakeetSidecar>>>,
    loading_model: Arc<AtomicBool>,
}

/// Marks the sidecar as loading a model while an admitted load holds the slot.
struct LoadingModel(Arc<AtomicBool>);

impl LoadingModel {
    fn start(flag: &Arc<AtomicBool>) -> Self {
        flag.store(true, Ordering::SeqCst);
        Self(flag.clone())
    }
}

impl Drop for LoadingModel {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl ParakeetClient {
    pub fn new(binary_name: impl Into<String>) -> Self {
        Self {
            binary_name: binary_name.into(),
            inner: Arc::new(RwLock::new(None)),
            loading_model: Arc::new(AtomicBool::new(false)),
        }
    }

    /// True while an admitted model load holds the sidecar, not while it waits.
    pub fn is_loading_model(&self) -> bool {
        self.loading_model.load(Ordering::SeqCst)
    }

    fn clear_sidecar(slot: &mut Option<ParakeetSidecar>) {
        if let Some(sidecar) = slot.take() {
            sidecar.kill();
        }
    }

    pub async fn send(
        &self,
        app: &AppHandle,
        command: &ParakeetCommand,
    ) -> Result<ParakeetResponse, ParakeetError> {
        self.send_holding_slot(
            command,
            None,
            |_, _| {},
            || ParakeetSidecar::spawn(app, &self.binary_name),
        )
        .await
    }

    pub async fn send_with_progress_and_cancel<F>(
        &self,
        app: &AppHandle,
        command: &ParakeetCommand,
        cancel_flag: Option<Arc<AtomicBool>>,
        progress_callback: F,
    ) -> Result<ParakeetResponse, ParakeetError>
    where
        F: FnMut(f32, Option<&str>),
    {
        self.send_holding_slot(command, cancel_flag, progress_callback, || {
            ParakeetSidecar::spawn(app, &self.binary_name)
        })
        .await
    }

    /// Like [`Self::send`], but a request whose caller gave up (`abandoned`)
    /// while it waited for the slot is dropped at admission without touching
    /// the child. Once admitted it runs to the end, so it never retires it.
    #[cfg(target_os = "macos")]
    pub async fn send_unless_abandoned(
        &self,
        app: &AppHandle,
        command: &ParakeetCommand,
        abandoned: &AtomicBool,
    ) -> Result<ParakeetResponse, ParakeetError> {
        let timeout_secs = command.request_timeout_secs();
        let admission =
            crate::transcription::engine_clock::queue(acquire_slot(self.inner.clone(), None));
        let guard = tokio::time::timeout(Duration::from_secs(timeout_secs), admission)
            .await
            .map_err(|_| ParakeetError::Timeout {
                operation: command.operation_name().to_string(),
                timeout_secs,
            })??;
        if abandoned.load(Ordering::SeqCst) {
            return Err(cancelled_error());
        }
        self.run_holding(
            guard,
            command,
            None,
            |_, _| {},
            || ParakeetSidecar::spawn(app, &self.binary_name),
        )
        .await
    }

    /// Background work such as a keep-warm inference: waits at most `wait`
    /// for the slot and never spawns a child.
    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    pub(crate) async fn send_when_free(
        &self,
        command: &ParakeetCommand,
        wait: Duration,
        active: impl Fn() -> bool,
    ) -> SlotRun {
        let guard = if wait.is_zero() {
            let Ok(guard) = self.inner.clone().try_write_owned() else {
                return SlotRun::Busy;
            };
            guard
        } else {
            tokio::select! {
                result = tokio::time::timeout(wait, self.inner.clone().write_owned()) => {
                    let Ok(guard) = result else { return SlotRun::Busy };
                    guard
                }
                () = async {
                    while active() {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                } => return SlotRun::Closed,
            }
        };
        if !active() {
            return SlotRun::Closed;
        }
        let mut slot = HeldSlot {
            loading: None,
            guard: Some(guard),
            armed: false,
        };
        let Some(sidecar) = slot.guard.as_mut().and_then(|g| g.as_mut()) else {
            return SlotRun::NoChild;
        };
        // Speculative dictation may only use the resident model. Check under
        // the same slot hold as the write, so an unload cannot race the request.
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        if let ParakeetCommand::Transcribe {
            model_id,
            model_version,
            ..
        } = command
        {
            if !model_id
                .as_deref()
                .is_some_and(|id| sidecar.has_loaded_model(id, model_version.as_deref()))
            {
                return SlotRun::Closed;
            }
        }
        let invalidates = ParakeetSidecar::command_invalidates_loaded_model(command);
        slot.armed = true;
        match sidecar.write_warm(command, active).await {
            Ok(false) => {
                slot.armed = false;
                return SlotRun::Closed;
            }
            Err(error) => {
                if invalidates {
                    sidecar.loaded_model = None;
                }
                return SlotRun::Ran(Err(error));
            }
            Ok(true) => {
                if invalidates {
                    sidecar.loaded_model = None;
                }
            }
        }
        let response = timed_request(
            command,
            sidecar.read_response(None::<&mut fn(f32, Option<&str>)>, None),
        )
        .await;
        slot.armed = !matches!(response, Ok(_) | Err(ParakeetError::SidecarError { .. }));
        SlotRun::Ran(response)
    }

    async fn acquire_slot_for(
        &self,
        command: &ParakeetCommand,
        cancel_flag: Option<&Arc<AtomicBool>>,
    ) -> Result<OwnedRwLockWriteGuard<Option<ParakeetSidecar>>, ParakeetError> {
        // Admission: wait for the slot (given up on cancel) before any attempt's
        // deadline starts, so an admitted command always gets its full execution
        // budget. A cancellable transcription request waits as long as its user
        // lets it: its pill says what it waits for. Any other wait is bounded by
        // the command's own budget.
        let timeout_secs = command.request_timeout_secs();
        let admission = crate::transcription::engine_clock::queue(acquire_slot(
            self.inner.clone(),
            cancel_flag,
        ));
        if cancel_flag.is_some()
            && crate::transcription::engine_clock::current()
                .is_some_and(|clock| clock.pauses_while_queued())
        {
            admission.await
        } else {
            match tokio::time::timeout(Duration::from_secs(timeout_secs), admission).await {
                Ok(guard) => guard,
                Err(_) => Err(ParakeetError::Timeout {
                    operation: command.operation_name().to_string(),
                    timeout_secs,
                }),
            }
        }
    }

    /// Runs one request while owning the sidecar slot. The slot is held
    /// outside the deadline-bounded attempts (see [`HeldSlot`]), so a request
    /// that ends without a clean reply, whether by timeout, cancel, crash,
    /// a pipe or protocol error, or its task being aborted, retires exactly the
    /// child it used before any other request can reach it. A request that is
    /// cancelled or runs out of time while still waiting for the slot, for
    /// example behind a live stream, returns and touches nothing.
    async fn send_holding_slot<F, S, SFut>(
        &self,
        command: &ParakeetCommand,
        cancel_flag: Option<Arc<AtomicBool>>,
        progress_callback: F,
        spawn: S,
    ) -> Result<ParakeetResponse, ParakeetError>
    where
        F: FnMut(f32, Option<&str>),
        S: Fn() -> SFut,
        SFut: std::future::Future<Output = Result<ParakeetSidecar, ParakeetError>>,
    {
        let guard = self.acquire_slot_for(command, cancel_flag.as_ref()).await?;
        self.run_holding(guard, command, cancel_flag, progress_callback, spawn)
            .await
    }

    /// Runs one request in the slot `guard` holds; see [`Self::send_holding_slot`].
    async fn run_holding<F, S, SFut>(
        &self,
        guard: OwnedRwLockWriteGuard<Option<ParakeetSidecar>>,
        command: &ParakeetCommand,
        cancel_flag: Option<Arc<AtomicBool>>,
        progress_callback: F,
        spawn: S,
    ) -> Result<ParakeetResponse, ParakeetError>
    where
        F: FnMut(f32, Option<&str>),
        S: Fn() -> SFut,
        SFut: std::future::Future<Output = Result<ParakeetSidecar, ParakeetError>>,
    {
        self.run_holding_inner(
            guard,
            command,
            cancel_flag,
            progress_callback,
            spawn,
            true,
            false,
        )
        .await
        .0
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_holding_inner<F, S, SFut>(
        &self,
        guard: OwnedRwLockWriteGuard<Option<ParakeetSidecar>>,
        command: &ParakeetCommand,
        cancel_flag: Option<Arc<AtomicBool>>,
        progress_callback: F,
        spawn: S,
        allow_retry: bool,
        keep_guard_on_terminated: bool,
    ) -> (
        Result<ParakeetResponse, ParakeetError>,
        Option<OwnedRwLockWriteGuard<Option<ParakeetSidecar>>>,
    )
    where
        F: FnMut(f32, Option<&str>),
        S: Fn() -> SFut,
        SFut: std::future::Future<Output = Result<ParakeetSidecar, ParakeetError>>,
    {
        // The progress callback is shared across the (at most two) sequential
        // attempts; the two attempts never overlap, so the lock is uncontended.
        let progress = Arc::new(tokio::sync::Mutex::new(progress_callback));
        let held = Arc::new(tokio::sync::Mutex::new(Some(HeldSlot {
            loading: matches!(command, ParakeetCommand::LoadModel { .. })
                .then(|| LoadingModel::start(&self.loading_model)),
            guard: Some(guard),
            armed: false,
        })));
        let attempt_slot = held.clone();
        let spawn = &spawn;
        let invalidates = ParakeetSidecar::command_invalidates_loaded_model(command);
        let make_request = move |is_retry: bool, cancel: Option<Arc<AtomicBool>>| {
            let progress = progress.clone();
            let held = attempt_slot.clone();
            async move {
                let mut slot = held.lock().await;
                let Some(held_slot) = slot.as_mut() else {
                    return Err(ParakeetError::Terminated);
                };
                let Some(guard) = held_slot.guard.as_mut() else {
                    return Err(ParakeetError::Terminated);
                };
                if is_retry {
                    // The previous attempt's child died; this request still
                    // owns the slot, so it replaces that child and no other.
                    Self::clear_sidecar(guard);
                    held_slot.armed = false;
                }
                if guard.is_none() {
                    guard.replace(spawn().await?);
                }
                if is_cancelled(cancel.as_ref()) {
                    return Err(cancelled_error());
                }
                held_slot.armed = true;
                match guard.as_mut() {
                    Some(sidecar) => {
                        if invalidates {
                            sidecar.loaded_model = None;
                        }
                        let mut cb = progress.lock().await;
                        sidecar
                            .request_with_progress_and_cancel(command, Some(&mut *cb), cancel)
                            .await
                    }
                    None => Err(ParakeetError::Terminated),
                }
            }
        };

        // Delegate the dispatch: wraps attempts in `timed_request` (deadline
        // enforced even on the cancel path) and optionally retries once on
        // Terminated-while-not-cancelled.
        let response = if allow_retry {
            dispatch_cancellable(command, cancel_flag.clone(), make_request).await
        } else {
            timed_request(command, make_request(false, cancel_flag.clone())).await
        };

        // Only a reply the child finished cleanly (a result, or its own error
        // response) leaves it in sync; anything else retires it on drop.
        let clean = match &response {
            Ok(_) => true,
            Err(ParakeetError::SidecarError { code, .. }) => code.as_str() != "cancelled",
            _ => false,
        };
        let mut kept_guard = None;
        if let Some(mut slot) = held.lock().await.take() {
            if clean {
                slot.armed = false;
                if let Some(sidecar) = slot.guard.as_mut().and_then(|g| g.as_mut()) {
                    match &response {
                        Ok(resp) => {
                            if let ParakeetCommand::LoadModel {
                                model_id,
                                model_version,
                                eager_unload,
                                ..
                            } = command
                            {
                                if *eager_unload != Some(true)
                                    && validate_load_response(
                                        resp,
                                        model_id,
                                        model_version.as_deref(),
                                    )
                                    .is_ok()
                                {
                                    sidecar.loaded_model =
                                        Some((model_id.clone(), model_version.clone()));
                                }
                            }
                        }
                        Err(ParakeetError::SidecarError { code, .. })
                            if code == "model_not_loaded" =>
                        {
                            sidecar.loaded_model = None;
                        }
                        _ => {}
                    }
                }
                slot.loading = None;
                kept_guard = slot.guard.take();
            } else if keep_guard_on_terminated
                && matches!(response, Err(ParakeetError::Terminated))
                && !is_cancelled(cancel_flag.as_ref())
            {
                if let Some(guard) = slot.guard.as_mut() {
                    Self::clear_sidecar(guard);
                }
                slot.armed = false;
                slot.loading = None;
                kept_guard = slot.guard.take();
            }
        }

        (response, kept_guard)
    }

    pub async fn open_stream<F>(
        &self,
        request: ParakeetStreamOpenRequest,
        partial_callback: F,
    ) -> Result<ParakeetStreamHandle, ParakeetError>
    where
        F: FnMut(ParakeetStreamPartial) + Send + 'static,
    {
        let binary_name = self.binary_name.clone();
        let ParakeetStreamOpenRequest {
            app,
            model_id,
            model_version,
            language,
            sample_rate,
            channels,
            engine,
            chunk_ms,
            config,
            warm,
            active,
        } = request;
        let command = ParakeetCommand::StartStream {
            model_id,
            model_version,
            language,
            sample_rate,
            channels,
            engine,
            chunk_ms,
            config,
            warm,
        };
        self.open_stream_with(command, active, partial_callback, async move {
            ParakeetSidecar::spawn(&app, &binary_name).await
        })
        .await
    }

    async fn open_stream_with(
        &self,
        start_command: ParakeetCommand,
        active: Option<StreamActive>,
        mut partial_callback: impl FnMut(ParakeetStreamPartial) + Send + 'static,
        spawn: impl std::future::Future<Output = Result<ParakeetSidecar, ParakeetError>>
            + Send
            + 'static,
    ) -> Result<ParakeetStreamHandle, ParakeetError> {
        let inner = self.inner.clone();
        let (chunk_tx, mut chunk_rx) =
            tokio::sync::mpsc::channel::<Vec<i16>>(STREAM_PREVIEW_CHUNK_CHANNEL_CAPACITY);
        let (terminal_tx, mut terminal_rx) =
            tokio::sync::mpsc::channel(STREAM_TERMINAL_CONTROL_CHANNEL_CAPACITY);
        let (warm_tx, mut warm_rx) =
            tokio::sync::mpsc::channel::<StreamWarmAck>(STREAM_TERMINAL_CONTROL_CHANNEL_CAPACITY);
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let (final_tx, final_rx) = tokio::sync::oneshot::channel();
        let open_aborted = Arc::new(AtomicBool::new(false));
        let stream_finalizing = Arc::new(AtomicBool::new(false));
        let task_finalizing = stream_finalizing.clone();
        let task_open_aborted = open_aborted.clone();
        let opening_take = active.clone();

        tauri::async_runtime::spawn(async move {
            let mut ready_tx = Some(ready_tx);
            let mut final_tx = Some(final_tx);
            let mut guard = inner.write().await;
            let still_active = || active.as_ref().is_none_or(|check| check());
            if task_open_aborted.load(Ordering::Relaxed) || !still_active() {
                return;
            }
            if guard.is_none() {
                match spawn.await {
                    Ok(sidecar) => {
                        guard.replace(sidecar);
                    }
                    Err(error) => {
                        if let Some(tx) = ready_tx.take() {
                            let _ = tx.send(Err(error));
                        }
                        if let Some(tx) = final_tx.take() {
                            let _ = tx.send(Err(ParakeetError::Terminated));
                        }
                        return;
                    }
                }
            }

            let Some(sidecar) = guard.as_mut() else {
                if let Some(tx) = ready_tx.take() {
                    let _ = tx.send(Err(ParakeetError::Terminated));
                }
                if let Some(tx) = final_tx.take() {
                    let _ = tx.send(Err(ParakeetError::Terminated));
                }
                return;
            };

            if task_open_aborted.load(Ordering::Relaxed) || !still_active() {
                return;
            }
            if let Err(error) = sidecar.write_stream_commands(&[start_command]).await {
                Self::clear_sidecar(&mut guard);
                if let Some(tx) = ready_tx.take() {
                    let _ = tx.send(Err(error));
                }
                if let Some(tx) = final_tx.take() {
                    let _ = tx.send(Err(ParakeetError::Terminated));
                }
                return;
            }

            let open_deadline = tokio::time::sleep(STREAM_OPEN_TIMEOUT);
            tokio::pin!(open_deadline);
            loop {
                tokio::select! {
                    response = sidecar.next_protocol_response() => {
                        match response {
                            Ok(ParakeetResponse::StreamStarted { language_applied }) => {
                                if let Some(tx) = ready_tx.take() {
                                    let _ = tx.send(Ok(language_applied));
                                }
                                break;
                            }
                            Ok(ParakeetResponse::StreamPartial {
                                text,
                                is_confirmed,
                                confidence,
                            }) if active.is_none() => {
                                partial_callback(ParakeetStreamPartial {
                                    text,
                                    is_confirmed,
                                    confidence,
                                });
                            }
                            Ok(ParakeetResponse::Error { code, message, .. }) => {
                                if let Some(tx) = ready_tx.take() {
                                    let _ = tx.send(Err(ParakeetError::SidecarError {
                                        code: code.clone(),
                                        message: message.clone(),
                                    }));
                                }
                                if let Some(tx) = final_tx.take() {
                                    let _ = tx.send(Err(ParakeetError::SidecarError { code, message }));
                                }
                                let _ = sidecar;
                                Self::clear_sidecar(&mut guard);
                                return;
                            }
                            Ok(_) => {}
                            Err(error) => {
                                if let Some(tx) = ready_tx.take() {
                                    let _ = tx.send(Err(error));
                                }
                                if let Some(tx) = final_tx.take() {
                                    let _ = tx.send(Err(ParakeetError::Terminated));
                                }
                                let _ = sidecar;
                                Self::clear_sidecar(&mut guard);
                                return;
                            }
                        }
                    }
                    _ = &mut open_deadline => {
                        let operation = "start_stream".to_string();
                        if let Some(tx) = ready_tx.take() {
                            let _ = tx.send(Err(ParakeetError::Timeout {
                                operation: operation.clone(),
                                timeout_secs: STREAM_OPEN_TIMEOUT.as_secs(),
                            }));
                        }
                        if let Some(tx) = final_tx.take() {
                            let _ = tx.send(Err(ParakeetError::Timeout {
                                operation,
                                timeout_secs: STREAM_OPEN_TIMEOUT.as_secs(),
                            }));
                        }
                        let _ = sidecar;
                        Self::clear_sidecar(&mut guard);
                        return;
                    }
                }
            }

            let mut accept_preview_chunks = true;
            let mut clear_after_exit = false;
            // Acks wait in request order; the sidecar answers each in order.
            let mut warm_acks = std::collections::VecDeque::<StreamWarmAck>::new();
            let mut warm_open = true;
            'stream: loop {
                tokio::select! {
                    biased;

                    terminal = terminal_rx.recv() => {
                        match terminal {
                            Some(StreamTerminalControl::Finalize) => {
                                accept_preview_chunks = false;
                                chunk_rx.close();
                                let commands = finalize_terminal_command_sequence(&mut chunk_rx);
                                if let Err(error) = sidecar.write_stream_commands(&commands).await {
                                    if let Some(tx) = final_tx.take() {
                                        let _ = tx.send(Err(error));
                                    }
                                    clear_after_exit = true;
                                    break 'stream;
                                }
                            }
                            Some(StreamTerminalControl::Cancel) => {
                                chunk_rx.close();
                                if let Some(tx) = final_tx.take() {
                                    let _ = tx.send(Err(ParakeetError::SidecarError {
                                        code: "cancelled".to_string(),
                                        message: "Stream cancelled".to_string(),
                                    }));
                                }
                                clear_after_exit = true;
                                break;
                            }
                            None => {
                                chunk_rx.close();
                                clear_after_exit = true;
                                break;
                            }
                        }
                    }
                    ack = warm_rx.recv(), if warm_open => {
                        let Some(ack) = ack else {
                            warm_open = false;
                            continue;
                        };
                        // Never start a warm once the stop is under way.
                        if !accept_preview_chunks || !still_active() {
                            let _ = ack.send(None);
                            continue;
                        }
                        match sidecar.write_warm(&ParakeetCommand::StreamWarm {}, || {
                            !task_finalizing.load(Ordering::SeqCst) && still_active()
                        }).await {
                            Ok(true) => warm_acks.push_back(ack),
                            Ok(false) => { let _ = ack.send(None); }
                            Err(error) => {
                                let _ = ack.send(None);
                                if let Some(tx) = final_tx.take() {
                                    let _ = tx.send(Err(error));
                                }
                                clear_after_exit = true;
                                break;
                            }
                        }
                    }
                    chunk = chunk_rx.recv(), if accept_preview_chunks => {
                        let Some(samples) = chunk else {
                            clear_after_exit = true;
                            break;
                        };
                        let command = ParakeetCommand::AudioChunk {
                            pcm_b64: encode_i16_le_base64(&samples),
                        };
                        if let Err(error) = sidecar.write_stream_commands(&[command]).await {
                            if let Some(tx) = final_tx.take() {
                                let _ = tx.send(Err(error));
                            }
                            clear_after_exit = true;
                            break;
                        }
                    }
                    event = sidecar.rx.recv() => {
                        let Some(event) = event else {
                            if let Some(tx) = final_tx.take() {
                                let _ = tx.send(Err(ParakeetError::Terminated));
                            }
                            clear_after_exit = true;
                            break;
                        };
                        match response_from_command_event(event) {
                            Ok(Some(ParakeetResponse::StreamPartial { text, is_confirmed, confidence }))
                                if active.is_none() || (!task_finalizing.load(Ordering::SeqCst) && still_active()) => {
                                partial_callback(ParakeetStreamPartial { text, is_confirmed, confidence });
                            }
                            Ok(Some(ParakeetResponse::StreamWarmed { ran, ms })) => {
                                if let Some(ack) = warm_acks.pop_front() {
                                    let _ = ack.send(ran.then_some(ms));
                                }
                            }
                            Ok(Some(ParakeetResponse::StreamFinal { text, final_drained })) => {
                                if let Some(tx) = final_tx.take() {
                                    let _ = tx.send(Ok(StreamEnd {
                                        text,
                                        final_drained: !accept_preview_chunks && final_drained,
                                    }));
                                }
                                break;
                            }
                            Ok(Some(ParakeetResponse::StreamCancelled {})) => {
                                if let Some(tx) = final_tx.take() {
                                    let _ = tx.send(Err(ParakeetError::SidecarError {
                                        code: "cancelled".to_string(),
                                        message: "Stream cancelled".to_string(),
                                    }));
                                }
                                break;
                            }
                            Ok(Some(ParakeetResponse::Error { code, message, .. })) => {
                                if let Some(tx) = final_tx.take() {
                                    let _ = tx.send(Err(ParakeetError::SidecarError { code, message }));
                                }
                                clear_after_exit = true;
                                break;
                            }
                            Ok(Some(_)) | Ok(None) => {}
                            Err(error) => {
                                if let Some(tx) = final_tx.take() {
                                    let _ = tx.send(Err(error));
                                }
                                clear_after_exit = true;
                                break;
                            }
                        }
                    }
                    _ = tokio::time::sleep(STREAM_INACTIVITY_TIMEOUT) => {
                        if let Some(tx) = final_tx.take() {
                            let _ = tx.send(Err(ParakeetError::Timeout {
                                operation: "stream_session".to_string(),
                                timeout_secs: STREAM_INACTIVITY_TIMEOUT.as_secs(),
                            }));
                        }
                        clear_after_exit = true;
                        break;
                    }
                }
            }
            if clear_after_exit {
                let _ = sidecar;
                Self::clear_sidecar(&mut guard);
            }
        });

        match tokio::time::timeout(STREAM_OPEN_TIMEOUT, ready_rx).await {
            Err(_) => {
                open_aborted.store(true, Ordering::Relaxed);
                Err(ParakeetError::Timeout {
                    operation: "start_stream".to_string(),
                    timeout_secs: STREAM_OPEN_TIMEOUT.as_secs(),
                })
            }
            Ok(ready) => match ready {
                Ok(Ok(language_applied)) => {
                    let handle = ParakeetStreamHandle {
                        coverage: StreamCoverage {
                            language_applied,
                            ..Default::default()
                        },
                        chunk_tx,
                        terminal_tx,
                        warm_tx,
                        stream_finalizing,
                        final_rx: tokio::sync::Mutex::new(Some(final_rx)),
                    };
                    if opening_take.is_some_and(|active| !active()) {
                        tauri::async_runtime::spawn(async move {
                            let _ = handle.finalize().await;
                        });
                        return Err(cancelled_error());
                    }
                    Ok(handle)
                }
                Ok(Err(error)) => Err(error),
                Err(_) => Err(ParakeetError::Terminated),
            },
        }
    }

    pub async fn shutdown(&self) {
        if let Some(sidecar) = self.inner.write().await.take() {
            sidecar.kill();
        }
    }
}

fn is_benign_coreml_shape_probe(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("e5rt encountered an stl exception")
        && lower.contains("failed to propagateinputtensorshapes")
        && lower.contains("zero shape error")
}

#[cfg(test)]
mod swift_log_tests {
    /// The sidecar's stderr is forwarded to the app log, and a native error's
    /// localized text can name a file or carry other private text.
    #[test]
    fn the_sidecar_never_logs_localized_error_text() {
        let source = include_str!("../../../sidecar/parakeet-swift/Sources/main.swift");
        let leaks: Vec<_> = source
            .lines()
            .filter(|line| {
                line.trim_start().starts_with("log(")
                    && (line.contains("localizedDescription") || line.contains("\\(language)"))
            })
            .collect();
        assert!(leaks.is_empty(), "{leaks:#?}");
    }
}

#[cfg(test)]
mod tests {
    use super::{
        dispatch_cancellable, drain_buffered_preview_chunks, extract_json_payload,
        finalize_terminal_command_sequence, is_benign_coreml_shape_probe, parse_response_line,
        request_with_timeout, ParakeetStreamHandle, StreamEnd, StreamTerminalControl,
    };
    use crate::parakeet::error::ParakeetError;

    #[test]
    fn sidecar_diagnostics_keep_their_words_but_lose_every_absolute_path() {
        for (raw, kept, private) in [
            (
                "downloadFailed: couldn't write /Users/jane/Library/Application Support/FluidAudio/Models/x.mlmodelc (No space left)",
                "downloadFailed: couldn't write",
                "jane",
            ),
            ("Error at \"/private/var/folders/ab/T/model.bin\": permission denied", "Error at", "folders"),
            ("failed to open '/opt/models/v3' now", "failed to open", "models"),
            ("CoreML error: file:///Volumes/disk/m.mlmodelc missing", "CoreML error:", "Volumes"),
            (r"load failed: C:\Users\jane\AppData\Local\model", "load failed:", "jane"),
            ("cache=~/Library/Caches/x failed", "", "Caches"),
        ] {
            let logged = crate::utils::ring_log::redact_all_paths(raw);
            assert!(logged.starts_with(kept), "{logged}");
            assert!(!logged.contains(private), "{logged}");
        }
    }
    use crate::parakeet::messages::{
        ParakeetCommand, ParakeetResponse, SHORT_REQUEST_TIMEOUT_SECS,
    };
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    fn test_stream_finalizing() -> Arc<AtomicBool> {
        Arc::new(AtomicBool::new(false))
    }

    #[tokio::test]
    async fn an_interrupted_request_retires_its_child_and_a_clean_one_keeps_it() {
        use super::{HeldSlot, ParakeetClient, ParakeetSidecar};
        let client = ParakeetClient::new("unused");
        for (armed, kept) in [(true, false), (false, true)] {
            let (_events, rx) = tokio::sync::mpsc::channel(1);
            *client.inner.write().await = Some(ParakeetSidecar {
                rx,
                child: None,
                loaded_model: None,
            });
            drop(HeldSlot {
                loading: None,
                guard: Some(client.inner.clone().write_owned().await),
                armed,
            });
            assert_eq!(client.inner.read().await.is_some(), kept);
        }
    }

    #[tokio::test]
    async fn the_next_holder_never_sees_a_finished_load_as_running() {
        use super::{HeldSlot, LoadingModel, ParakeetClient};
        let client = std::sync::Arc::new(ParakeetClient::new("unused"));
        let load = HeldSlot {
            loading: Some(LoadingModel::start(&client.loading_model)),
            guard: Some(client.inner.clone().write_owned().await),
            armed: false,
        };
        assert!(client.is_loading_model());
        let next = {
            let client = client.clone();
            tokio::spawn(async move {
                let _slot = client.inner.clone().write_owned().await;
                client.is_loading_model()
            })
        };

        drop(load);

        assert!(!next.await.unwrap());
    }

    #[tokio::test(start_paused = true)]
    async fn a_cancelled_request_waiting_behind_a_stream_returns_and_sends_nothing() {
        use super::{ParakeetClient, ParakeetError, ParakeetSidecar};
        let client = ParakeetClient::new("unused");
        let (_events, rx) = tokio::sync::mpsc::channel(1);
        *client.inner.write().await = Some(ParakeetSidecar {
            rx,
            child: None,
            loaded_model: None,
        });
        let stream_owner = client.inner.clone().write_owned().await;
        let cancel = Arc::new(AtomicBool::new(false));
        let escape = cancel.clone();

        let (result, ()) = tokio::join!(
            client.send_holding_slot(
                &ParakeetCommand::Status {},
                Some(cancel),
                |_, _| {},
                || async {
                    Err(ParakeetError::SpawnError(
                        "no spawn in this test".to_string(),
                    ))
                },
            ),
            async move {
                tokio::time::sleep(Duration::from_secs(1)).await;
                escape.store(true, Ordering::Relaxed);
            }
        );

        assert!(matches!(
            result,
            Err(ParakeetError::SidecarError { ref code, .. }) if code == "cancelled"
        ));
        assert!(stream_owner.is_some(), "the stream keeps its sidecar");
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_stuck_behind_a_stream_returns_at_its_deadline_and_leaves_the_stream_alone() {
        use super::{ParakeetClient, ParakeetError, ParakeetSidecar};
        let client = ParakeetClient::new("unused");
        let (_events, rx) = tokio::sync::mpsc::channel(1);
        *client.inner.write().await = Some(ParakeetSidecar {
            rx,
            child: None,
            loaded_model: None,
        });
        let stream_owner = client.inner.clone().write_owned().await;

        let result = tokio::time::timeout(
            Duration::from_secs(SHORT_REQUEST_TIMEOUT_SECS * 10),
            client.send_holding_slot(
                &ParakeetCommand::Status {},
                None,
                |_, _| {},
                || async {
                    Err(ParakeetError::SpawnError(
                        "no spawn in this test".to_string(),
                    ))
                },
            ),
        )
        .await;

        assert!(
            matches!(result, Ok(Err(ParakeetError::Timeout { .. }))),
            "the waiter returns at its own deadline"
        );
        assert!(stream_owner.is_some(), "the stream keeps its sidecar");
    }

    #[tokio::test(start_paused = true)]
    async fn a_dictation_load_queued_behind_a_cold_compile_gets_the_sidecar_when_it_ends() {
        use super::{ParakeetClient, ParakeetError, ParakeetSidecar};
        let client = ParakeetClient::new("unused");
        let (_events, rx) = tokio::sync::mpsc::channel(1);
        *client.inner.write().await = Some(ParakeetSidecar {
            rx,
            child: None,
            loaded_model: None,
        });
        let launch_load = client.inner.clone().write_owned().await;
        let compile = Duration::from_secs(106);
        tokio::spawn(async move {
            tokio::time::sleep(compile).await;
            drop(launch_load);
        });
        let started = tokio::time::Instant::now();

        let result = client
            .send_holding_slot(
                &ParakeetCommand::LoadModel {
                    model_id: "parakeet-tdt-0.6b-v3".to_string(),
                    model_version: Some("v3".to_string()),
                    force_download: Some(false),
                    local_path: None,
                    cache_dir: None,
                    precision: "bf16".to_string(),
                    attention: "local".to_string(),
                    local_attention_context: 256,
                    chunk_duration: None,
                    overlap_duration: None,
                    eager_unload: None,
                },
                None,
                |_, _| {},
                || async { Err(ParakeetError::SpawnError("reached the sidecar".to_string())) },
            )
            .await;

        assert!(
            matches!(&result, Err(ParakeetError::SpawnError(m)) if m == "reached the sidecar"),
            "the queued load reaches the sidecar instead of timing out: {result:?}"
        );
        assert!(started.elapsed() >= compile);
    }

    #[test]
    fn extract_json_payload_returns_object_slice() {
        let raw = r#"noise before {"type":"status","loadedModel":"parakeet-tdt-0.6b-v2","modelVersion":"v2"}"#;
        assert_eq!(
            extract_json_payload(raw),
            Some(r#"{"type":"status","loadedModel":"parakeet-tdt-0.6b-v2","modelVersion":"v2"}"#)
        );
    }

    #[test]
    fn parse_response_line_accepts_clean_json() {
        let raw = r#"{"type":"status","loadedModel":"parakeet-tdt-0.6b-v2","modelVersion":"v2"}"#;
        let response = parse_response_line(raw).expect("expected valid response");

        match response {
            ParakeetResponse::Status {
                loaded_model,
                model_version,
                ..
            } => {
                assert_eq!(loaded_model.as_deref(), Some("parakeet-tdt-0.6b-v2"));
                assert_eq!(model_version.as_deref(), Some("v2"));
            }
            other => panic!("unexpected response: {:?}", other),
        }
    }

    #[test]
    fn parse_response_line_recovers_json_after_noisy_prefix() {
        let raw = r#"E5RT encountered an STL exception. msg = Failed to PropagateInputTensorShapes: std::runtime_error during type inference for ios17.slice_by_index: zero shape error. {"type":"status","loadedModel":"parakeet-tdt-0.6b-v2","modelVersion":"v2"}"#;
        assert!(is_benign_coreml_shape_probe(raw));
        assert!(!is_benign_coreml_shape_probe(
            "downloadFailed: unauthorized"
        ));
        let response = parse_response_line(raw).expect("expected recovered response");

        match response {
            ParakeetResponse::Status {
                loaded_model,
                model_version,
                ..
            } => {
                assert_eq!(loaded_model.as_deref(), Some("parakeet-tdt-0.6b-v2"));
                assert_eq!(model_version.as_deref(), Some("v2"));
            }
            other => panic!("unexpected response: {:?}", other),
        }
    }

    #[test]
    fn parse_response_line_accepts_progress_events() {
        let raw = r#"{"type":"progress","progress":0.42,"phase":"downloading 1/3"}"#;
        let response = parse_response_line(raw).expect("expected valid response");

        match response {
            ParakeetResponse::Progress { progress, phase } => {
                assert!((progress - 0.42).abs() < f32::EPSILON);
                assert_eq!(phase.as_deref(), Some("downloading 1/3"));
            }
            other => panic!("unexpected response: {:?}", other),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn request_with_timeout_returns_typed_timeout_for_pending_receive() {
        let err = tokio::time::timeout(
            Duration::from_secs(1),
            request_with_timeout(
                "status".to_string(),
                SHORT_REQUEST_TIMEOUT_SECS,
                Duration::from_millis(10),
                std::future::pending::<Result<ParakeetResponse, ParakeetError>>(),
            ),
        )
        .await
        .expect("the request did not time out")
        .expect_err("expected timeout");

        assert!(matches!(
            err,
            ParakeetError::Timeout {
                operation,
                timeout_secs: SHORT_REQUEST_TIMEOUT_SECS,
            } if operation == "status"
        ));
    }
    #[tokio::test(start_paused = true)]
    async fn cancellable_dispatch_enforces_deadline_on_first_attempt_with_cancel_flag() {
        // Reproduces the bug: send_with_progress_and_cancel used to call the
        // sidecar directly (no timed_request) when a cancel_flag was present, so a
        // sidecar that stayed alive but never responded hung forever while still
        // polling cancel. The dispatch must wrap the FIRST attempt in a deadline
        // even with a cancel flag.
        //
        // Fails on the pre-fix code: without the wrap, `make_request`'s pending
        // future never resolves, the outer guard elapses, and `.expect` panics.
        let command = ParakeetCommand::Status {};
        let cancel = Some(Arc::new(AtomicBool::new(false)));
        let make_request = |_is_retry: bool, _cancel: Option<Arc<AtomicBool>>| async move {
            // A sidecar that stays alive but never sends a protocol line.
            std::future::pending::<Result<ParakeetResponse, ParakeetError>>().await
        };

        let result = tokio::time::timeout(
            Duration::from_secs(command.request_timeout_secs() * 2),
            dispatch_cancellable(&command, cancel, make_request),
        )
        .await;

        let err = result
            .expect("dispatch hung — the cancel path's first attempt is not deadline-bounded")
            .expect_err("expected a typed Timeout, not a response");
        let expected = command.request_timeout_secs();
        assert!(matches!(
            err,
            ParakeetError::Timeout { operation, timeout_secs }
                if operation == "status" && timeout_secs == expected
        ));
        assert_eq!(expected, SHORT_REQUEST_TIMEOUT_SECS);
    }

    #[tokio::test(start_paused = true)]
    async fn cancellable_dispatch_enforces_deadline_on_retry_with_cancel_flag() {
        // The retry branch shared the same bug: when the first attempt returned
        // Terminated (sidecar died) the retry also skipped timed_request. With a
        // cancel flag present, a retry that never responds must still hit the
        // deadline rather than hang. Fails on the pre-fix code via the same
        // outer-guard panic as the first-attempt case.
        let command = ParakeetCommand::Status {};
        let cancel = Some(Arc::new(AtomicBool::new(false)));
        let make_request = |is_retry: bool, _cancel: Option<Arc<AtomicBool>>| async move {
            if is_retry {
                std::future::pending::<Result<ParakeetResponse, ParakeetError>>().await
            } else {
                Err(ParakeetError::Terminated)
            }
        };

        let result = tokio::time::timeout(
            Duration::from_secs(command.request_timeout_secs() * 2),
            dispatch_cancellable(&command, cancel, make_request),
        )
        .await;

        let err = result
            .expect("dispatch hung on retry — the cancel path's retry is not deadline-bounded")
            .expect_err("expected a typed Timeout, not a response");
        assert!(matches!(
            err,
            ParakeetError::Timeout { operation, .. } if operation == "status"
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn cancellable_dispatch_preserves_cancel_polling() {
        // The added deadline must NOT mask cancellation: when the (simulated)
        // sidecar honors the cancel flag and aborts, the dispatch surfaces the
        // cancellation promptly instead of waiting the full deadline. Proves the
        // wrap preserves cancel polling rather than always timing out.
        let command = ParakeetCommand::Status {};
        let cancel = Some(Arc::new(AtomicBool::new(true))); // already cancelled
        let make_request = |_is_retry: bool, cancel: Option<Arc<AtomicBool>>| async move {
            if cancel.as_ref().is_some_and(|f| f.load(Ordering::Relaxed)) {
                Err(ParakeetError::SidecarError {
                    code: "cancelled".to_string(),
                    message: "Cancelled by user".to_string(),
                })
            } else {
                std::future::pending::<Result<ParakeetResponse, ParakeetError>>().await
            }
        };

        let started = tokio::time::Instant::now();
        let err = dispatch_cancellable(&command, cancel, make_request)
            .await
            .expect_err("expected cancellation, not a response");
        // Returned promptly (well before the deadline) — cancel polling wins.
        assert!(started.elapsed() < Duration::from_secs(command.request_timeout_secs()));
        assert!(matches!(
            err,
            ParakeetError::SidecarError { code, .. } if code == "cancelled"
        ));
    }

    #[tokio::test]
    async fn dropping_stream_handle_sends_cancel_on_terminal_channel() {
        let (chunk_tx, _chunk_rx) = tokio::sync::mpsc::channel(4);
        let (terminal_tx, mut terminal_rx) = tokio::sync::mpsc::channel(8);
        let handle = ParakeetStreamHandle {
            coverage: Default::default(),
            warm_tx: tokio::sync::mpsc::channel(1).0,
            chunk_tx,
            terminal_tx,
            stream_finalizing: test_stream_finalizing(),
            final_rx: tokio::sync::Mutex::new(None),
        };

        drop(handle);

        assert_eq!(
            terminal_rx.recv().await,
            Some(StreamTerminalControl::Cancel)
        );
    }

    #[test]
    fn send_chunk_delivers_samples_when_capacity_available() {
        let (chunk_tx, mut chunk_rx) = tokio::sync::mpsc::channel(4);
        let (terminal_tx, _terminal_rx) = tokio::sync::mpsc::channel(8);
        let handle = ParakeetStreamHandle {
            coverage: Default::default(),
            warm_tx: tokio::sync::mpsc::channel(1).0,
            chunk_tx,
            terminal_tx,
            stream_finalizing: test_stream_finalizing(),
            final_rx: tokio::sync::Mutex::new(None),
        };

        handle.send_chunk(&[10, 20, 30]).expect("chunk send");
        assert_eq!(chunk_rx.try_recv().unwrap(), vec![10, 20, 30]);
    }

    #[test]
    fn finalize_sequence_drains_buffered_chunks_before_finalize_command() {
        let (chunk_tx, mut chunk_rx) = tokio::sync::mpsc::channel(8);
        chunk_tx.try_send(vec![1, 2]).unwrap();
        chunk_tx.try_send(vec![3]).unwrap();

        let sequence = finalize_terminal_command_sequence(&mut chunk_rx);

        assert_eq!(sequence.len(), 3);
        assert!(matches!(sequence[0], ParakeetCommand::AudioChunk { .. }));
        assert!(matches!(sequence[1], ParakeetCommand::AudioChunk { .. }));
        assert!(matches!(
            sequence[2],
            ParakeetCommand::FinalizeStream { .. }
        ));
        assert!(chunk_rx.try_recv().is_err());
        assert!(drain_buffered_preview_chunks(&mut chunk_rx).is_empty());
    }

    #[test]
    fn send_chunk_returns_terminated_after_finalize_requested() {
        let (chunk_tx, _chunk_rx) = tokio::sync::mpsc::channel(4);
        let (terminal_tx, _terminal_rx) = tokio::sync::mpsc::channel(8);
        let stream_finalizing = Arc::new(AtomicBool::new(true));
        let handle = ParakeetStreamHandle {
            coverage: Default::default(),
            warm_tx: tokio::sync::mpsc::channel(1).0,
            chunk_tx,
            terminal_tx,
            stream_finalizing,
            final_rx: tokio::sync::Mutex::new(None),
        };

        let err = handle.send_chunk(&[7]).expect_err("after finalize flag");
        assert!(matches!(err, ParakeetError::Terminated));
    }

    #[test]
    fn send_chunk_returns_terminated_when_chunk_channel_closed() {
        let (chunk_tx, chunk_rx) = tokio::sync::mpsc::channel(4);
        drop(chunk_rx);
        let (terminal_tx, _terminal_rx) = tokio::sync::mpsc::channel(8);
        let handle = ParakeetStreamHandle {
            coverage: Default::default(),
            warm_tx: tokio::sync::mpsc::channel(1).0,
            chunk_tx,
            terminal_tx,
            stream_finalizing: test_stream_finalizing(),
            final_rx: tokio::sync::Mutex::new(None),
        };

        let err = handle.send_chunk(&[1]).expect_err("closed chunk channel");
        assert!(matches!(err, ParakeetError::Terminated));
    }

    #[tokio::test]
    async fn full_queue_counts_drops_without_waiting_and_invalidates_coverage() {
        let (final_tx, final_rx) = tokio::sync::oneshot::channel();
        let (chunk_tx, mut chunk_rx) = tokio::sync::mpsc::channel(1);
        let (terminal_tx, _terminal_rx) = tokio::sync::mpsc::channel(8);
        let handle = ParakeetStreamHandle {
            coverage: Default::default(),
            warm_tx: tokio::sync::mpsc::channel(1).0,
            chunk_tx,
            terminal_tx,
            stream_finalizing: test_stream_finalizing(),
            final_rx: tokio::sync::Mutex::new(Some(final_rx)),
        };

        handle.send_chunk(&[1]).expect("first chunk queued");
        handle.send_chunk(&[2, 3]).expect("first overflow");
        handle.send_chunk(&[4, 5, 6]).expect("second overflow");

        assert_eq!(chunk_rx.try_recv().unwrap(), vec![1]);
        assert!(chunk_rx.try_recv().is_err());
        let _ = final_tx.send(Ok(StreamEnd {
            text: "partial coverage".into(),
            final_drained: true,
        }));
        let report = handle.finalize_report(0).await;
        assert_eq!(report.accepted_samples, 1);
        assert_eq!(report.dropped_chunks, 2);
        assert_eq!(report.dropped_samples, 5);
        assert!(report.final_drained);
        assert!(!report.has_complete_coverage());
    }

    #[tokio::test]
    async fn terminal_cancel_reaches_worker_when_chunk_queue_saturated() {
        let (chunk_tx, _chunk_rx) = tokio::sync::mpsc::channel(1);
        let (terminal_tx, mut terminal_rx) = tokio::sync::mpsc::channel(8);
        let handle = ParakeetStreamHandle {
            coverage: Default::default(),
            warm_tx: tokio::sync::mpsc::channel(1).0,
            chunk_tx,
            terminal_tx,
            stream_finalizing: test_stream_finalizing(),
            final_rx: tokio::sync::Mutex::new(None),
        };

        handle.send_chunk(&[99]).expect("saturate preview queue");
        handle.cancel();

        assert_eq!(
            terminal_rx.recv().await,
            Some(StreamTerminalControl::Cancel)
        );
    }

    #[tokio::test]
    async fn terminal_finalize_not_blocked_by_full_chunk_queue() {
        let (chunk_tx, _chunk_rx) = tokio::sync::mpsc::channel(1);
        let (terminal_tx, mut terminal_rx) = tokio::sync::mpsc::channel(8);
        let (final_tx, final_rx) = tokio::sync::oneshot::channel();
        let handle = ParakeetStreamHandle {
            coverage: Default::default(),
            warm_tx: tokio::sync::mpsc::channel(1).0,
            chunk_tx,
            terminal_tx,
            stream_finalizing: test_stream_finalizing(),
            final_rx: tokio::sync::Mutex::new(Some(final_rx)),
        };

        handle.send_chunk(&[1]).expect("fill preview queue");

        let finalize_task = tokio::spawn(async move { handle.finalize_report(1).await });
        assert_eq!(
            terminal_rx.recv().await,
            Some(StreamTerminalControl::Finalize)
        );
        let _ = final_tx.send(Ok(StreamEnd {
            text: "final".into(),
            final_drained: true,
        }));
        let report = finalize_task.await.unwrap();
        assert_eq!(report.final_text.as_deref(), Some("final"));
        assert!(report.final_drained);
        assert_eq!(report.accepted_samples, 1);
        assert_eq!(report.dropped_frames, 1);
        assert!(!report.has_complete_coverage());
    }

    #[tokio::test]
    async fn finalize_consumes_final_rx_once() {
        let (chunk_tx, _) = tokio::sync::mpsc::channel(4);
        let (terminal_tx, mut terminal_rx) = tokio::sync::mpsc::channel(8);
        let (final_tx, final_rx) = tokio::sync::oneshot::channel();
        let handle = Arc::new(ParakeetStreamHandle {
            coverage: Default::default(),
            warm_tx: tokio::sync::mpsc::channel(1).0,
            chunk_tx,
            terminal_tx,
            stream_finalizing: test_stream_finalizing(),
            final_rx: tokio::sync::Mutex::new(Some(final_rx)),
        });

        let drain_terminal = tokio::spawn(async move {
            terminal_rx.recv().await;
        });

        let worker = handle.clone();
        let finalize_task = tokio::spawn(async move { worker.finalize().await });
        let _ = final_tx.send(Ok(StreamEnd {
            text: "once".into(),
            final_drained: true,
        }));
        assert_eq!(finalize_task.await.unwrap().unwrap(), "once");
        let _ = drain_terminal.await;

        assert!(matches!(
            handle.finalize().await,
            Err(ParakeetError::SidecarError { code, .. }) if code == "stream_already_finalized"
        ));
    }

    #[test]
    fn parse_response_line_accepts_diarization_events() {
        let raw = r#"{"type":"diarization","segments":[{"speakerId":"speaker_1","start":0.5,"end":2.25}]}"#;
        let response = parse_response_line(raw).expect("expected valid response");

        match response {
            ParakeetResponse::Diarization { segments } => {
                assert_eq!(segments.len(), 1);
                assert_eq!(segments[0].speaker_id, "speaker_1");
                assert!((segments[0].start - 0.5).abs() < f32::EPSILON);
                assert!((segments[0].end - 2.25).abs() < f32::EPSILON);
            }
            other => panic!("unexpected response: {:?}", other),
        }
    }

    #[test]
    fn sidecar_errors_and_warmup_failures_carry_no_path() {
        let raw = r#"{"type":"error","code":"file_not_found","message":"Audio file not found: /Users/maya/rec.wav"}"#;
        match parse_response_line(raw).unwrap() {
            ParakeetResponse::Error { message, .. } => {
                assert_eq!(message, "Audio file not found: [PATH_REDACTED]")
            }
            other => panic!("unexpected response: {:?}", other),
        }
        let raw = r#"{"type":"warmed","warmed":false,"ms":0,"error":"couldn't be saved in ~/Library/Caches/warm.wav"}"#;
        match parse_response_line(raw).unwrap() {
            ParakeetResponse::Warmed { error, .. } => assert_eq!(
                error.as_deref(),
                Some("couldn't be saved in [PATH_REDACTED]")
            ),
            other => panic!("unexpected response: {:?}", other),
        }
    }

    #[test]
    fn parse_response_line_rejects_non_json_output() {
        let err = parse_response_line("definitely not json").expect_err("expected parse failure");
        assert!(matches!(err, ParakeetError::InvalidResponse));
    }

    #[test]
    fn parse_response_line_accepts_transcription() {
        let raw = r#"{"type":"transcription","text":"Hello world","segments":[],"language":"en","duration":1.25}"#;
        let response = parse_response_line(raw).expect("expected valid transcription response");
        match response {
            ParakeetResponse::Transcription { text, duration, .. } => {
                assert_eq!(text, "Hello world");
                assert!((duration.unwrap() - 1.25_f32).abs() < 1e-4);
            }
            other => panic!("unexpected response: {:?}", other),
        }
    }

    #[test]
    fn parse_response_line_rejects_banner_line() {
        let err = parse_response_line("🔄 LOAD MODEL REQUEST")
            .expect_err("expected parse failure for banner");
        assert!(matches!(err, ParakeetError::InvalidResponse));
    }

    #[test]
    fn parse_response_line_recovers_transcription_from_noisy_line() {
        let raw = r#"🔄 LOAD MODEL REQUEST {"type":"transcription","text":"Noisy","segments":[]}"#;
        let response =
            parse_response_line(raw).expect("expected recovery via extract_json_payload");
        match response {
            ParakeetResponse::Transcription { text, .. } => {
                assert_eq!(text, "Noisy");
            }
            other => panic!("unexpected response: {:?}", other),
        }
    }
}
