use super::client::{cancelled_error, wait_until_cancelled};
use super::protocol::{log_parakeet_stderr, parse_response_line};
use super::stream_types::STREAM_WRITE_TIMEOUT;
use super::transport;
use crate::parakeet::error::ParakeetError;
use crate::parakeet::messages::{ParakeetCommand, ParakeetResponse};
use crate::utils::logger::log_performance;
use log::{error, warn};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::async_runtime::Receiver;
use tauri::AppHandle;
use tauri_plugin_shell::{process::CommandEvent, ShellExt};
use tokio::io::AsyncWriteExt;
use tokio::process::Child;

pub struct ParakeetSidecar {
    pub(super) rx: Receiver<CommandEvent>,
    pub(super) child: Option<Child>,
    /// Core ML `(model_id, model_version)` confirmed loaded in this live child.
    /// Updated ONLY while holding `ParakeetClient.inner`'s write lock, and
    /// destroyed automatically whenever the child is retired or replaced.
    #[cfg_attr(
        not(any(all(test, unix), all(target_os = "macos", target_arch = "aarch64"))),
        allow(dead_code)
    )]
    pub(super) loaded_model: Option<(String, Option<String>)>,
}

impl ParakeetSidecar {
    pub(super) fn command_invalidates_loaded_model(command: &ParakeetCommand) -> bool {
        matches!(
            command,
            ParakeetCommand::LoadModel { .. }
                | ParakeetCommand::UnloadModel {}
                | ParakeetCommand::DeleteModel { .. }
                | ParakeetCommand::Shutdown {}
        )
    }
}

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

    pub(super) async fn write_command(
        &mut self,
        command: &ParakeetCommand,
    ) -> Result<(), ParakeetError> {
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

    pub(super) async fn write_stream_commands(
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

    pub(super) async fn write_warm(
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

    pub(super) async fn next_protocol_response(
        &mut self,
    ) -> Result<ParakeetResponse, ParakeetError> {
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
                biased;
                () = wait_until_cancelled(cancel) => {
                    self.terminate_child_for_cancel(command).await;
                    return Err(cancelled_error());
                }
                result = self.write_command(command) => result?,
            }
        } else {
            self.write_command(command).await?;
        }
        self.read_response(command, progress_callback, cancel_flag)
            .await
    }

    /// Kill and reap the child before any cancellable caller cleans up model
    /// transactions. Filesystem recovery is safe only once the process that
    /// was writing staging files cannot write another byte.
    async fn terminate_child_for_cancel(&mut self, command: &ParakeetCommand) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        let _ = child.start_kill();
        let reaped = match tokio::time::timeout(Duration::from_secs(5), child.wait()).await {
            Ok(Ok(_status)) => true,
            Ok(Err(error)) => {
                warn!("Failed to reap cancelled Parakeet sidecar: {error}");
                false
            }
            Err(_) => {
                warn!("Timed out reaping cancelled Parakeet sidecar");
                false
            }
        };
        if reaped {
            recover_cancelled_cohere_download(command);
        }
    }

    pub(super) async fn read_response<F: FnMut(f32, Option<&str>)>(
        &mut self,
        command: &ParakeetCommand,
        mut progress_callback: Option<&mut F>,
        cancel_flag: Option<Arc<AtomicBool>>,
    ) -> Result<ParakeetResponse, ParakeetError> {
        let cancel_wait = async {
            if let Some(flag) = cancel_flag.as_deref() {
                wait_until_cancelled(flag).await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::pin!(cancel_wait);

        loop {
            if cancel_flag
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::Relaxed))
            {
                self.terminate_child_for_cancel(command).await;
                return Err(cancelled_error());
            }

            let event = if cancel_flag.is_some() {
                tokio::select! {
                    biased;
                    () = &mut cancel_wait => {
                        self.terminate_child_for_cancel(command).await;
                        return Err(cancelled_error());
                    }
                    event = self.rx.recv() => event,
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

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
fn recover_cancelled_cohere_download(command: &ParakeetCommand) {
    if let ParakeetCommand::LoadModel {
        model_id,
        force_download: Some(true),
        ..
    } = command
    {
        crate::parakeet::manager::recovery::recover_after_confirmed_download_cancel(model_id);
    }
}

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
fn recover_cancelled_cohere_download(_: &ParakeetCommand) {}
