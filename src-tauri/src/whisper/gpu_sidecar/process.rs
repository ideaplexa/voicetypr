#![cfg_attr(not(target_os = "windows"), allow(dead_code, unused_imports))]

#[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
use std::path::Path;
use std::time::Duration;

use tauri::AppHandle;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

use super::paths::resolve_sidecar_binary;
use super::protocol::{parse_response, SidecarRequest, SidecarResponse};

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x08000000;

/// How long an aborted transcription may take to stop inside the sidecar before
/// the process is killed instead. Stopping keeps the model loaded; a kill costs
/// a reload of seconds on the next request.
pub(super) const CANCEL_GRACE: Duration = Duration::from_secs(1);

pub(super) struct GpuSidecarProcess {
    pub(super) child: Child,
    pub(super) stdin: ChildStdin,
    pub(super) stdout: Lines<BufReader<ChildStdout>>,
    /// The model the sidecar's context holds, known after a request on it succeeded.
    #[cfg_attr(
        not(any(test, all(target_os = "windows", target_arch = "x86_64"))),
        allow(dead_code)
    )]
    pub(super) model: Option<String>,
}

pub(super) fn ensure_sidecar_spawn_prerequisites() -> Result<(), String> {
    crate::whisper::ensure_cpu_supported()?;
    ensure_vulkan_loader_available()
}

impl GpuSidecarProcess {
    pub(super) async fn spawn(app: &AppHandle, request_kind: &'static str) -> Result<Self, String> {
        ensure_sidecar_spawn_prerequisites()?;
        let path = resolve_sidecar_binary(app)?;
        log::info!("Spawning Whisper Vulkan sidecar for a {request_kind} request");

        let mut command = Command::new(&path);
        command
            .env_remove("GGML_VK_VISIBLE_DEVICES")
            .env_remove("VOICETYPR_SIDECAR_TEST_CPU_FALLBACK")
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

    pub(super) async fn write_request(
        &mut self,
        request: &SidecarRequest<'_>,
    ) -> Result<(), String> {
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

    pub(super) async fn read_response(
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
    pub(super) fn note_reply(&mut self, request: &SidecarRequest<'_>, response: &SidecarResponse) {
        self.model = response.ok().then(|| request.model_path().to_string());
    }

    #[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
    pub(super) fn holds(&mut self, model_path: &Path) -> bool {
        matches!(self.child.try_wait(), Ok(None))
            && self
                .model
                .as_deref()
                .is_some_and(|model| Path::new(model) == model_path)
    }

    pub(super) async fn kill_and_wait(&mut self) {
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

/// A sidecar that can be asked to stop a running transcription and keep its
/// loaded model.
pub(super) trait StopInPlace: Send + 'static {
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
pub(super) enum InFlight {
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
pub(super) struct ProcessLease<T: StopInPlace> {
    process: Option<tokio::sync::OwnedMutexGuard<Option<T>>>,
    pub(super) in_flight: InFlight,
}

impl<T: StopInPlace> ProcessLease<T> {
    pub(super) fn new(process: tokio::sync::OwnedMutexGuard<Option<T>>) -> Self {
        Self {
            process: Some(process),
            in_flight: InFlight::Idle,
        }
    }

    pub(super) fn slot(&mut self) -> &mut Option<T> {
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

/// Ask the sidecar to stop request `id`. False when the line could not be
/// written within CANCEL_GRACE.
pub(super) async fn send_cancel<W: tokio::io::AsyncWrite + Unpin>(stdin: &mut W, id: u64) -> bool {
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
pub(super) async fn drain_reply<R: tokio::io::AsyncBufRead + Unpin>(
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
