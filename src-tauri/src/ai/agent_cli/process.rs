//! Isolated subprocesses, cancellation, bounded capture and diagnostic limits.
//! Trusted Rust uses tokio directly, not a wildcard webview shell permission.

use super::early_result;
use crate::ai::error::{AiProviderError, MappedAiProviderError};
use command_group::{AsyncCommandGroup, AsyncGroupChild};
#[cfg(test)]
use std::future::Future;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;
use tempfile::TempDir;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

pub(super) const MAX_CAPTURE_BYTES: usize = 128 * 1024;
const MAX_CLI_ERROR_CHARS: usize = 200;

/// Owns a process group/job until it has been explicitly killed and reaped.
/// Dropping an in-flight command (executor cancellation or an outer deadline)
/// synchronously kills the whole group, then detaches a reaper task.
pub(super) struct ProcessGroupGuard {
    child: Option<AsyncGroupChild>,
}

impl ProcessGroupGuard {
    pub(super) fn new(child: AsyncGroupChild) -> Self {
        Self { child: Some(child) }
    }

    pub(super) fn inner(&mut self) -> &mut tokio::process::Child {
        self.child
            .as_mut()
            .expect("process group must exist while command is running")
            .inner()
    }

    pub(super) fn start_kill(&mut self) -> std::io::Result<()> {
        self.child
            .as_mut()
            .expect("process group must exist while command is running")
            .start_kill()
    }

    pub(super) async fn wait(&mut self) -> std::io::Result<ExitStatus> {
        self.child
            .as_mut()
            .expect("process group must exist while command is running")
            .wait()
            .await
    }

    pub(super) fn disarm(&mut self) {
        let _ = self.child.take();
    }
}

impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        let _ = child.start_kill();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            std::mem::drop(handle.spawn(async move {
                let _ = child.wait().await;
            }));
        }
    }
}

/// Call only after the group has been waited on. macOS answers a kill of a
/// group whose members have all exited but are not yet reaped with EPERM,
/// not ESRCH (a CLI that quits on stdin EOF before the kill), so EPERM counts
/// as settled once a signal-0 probe finds the reaped group empty.
#[cfg_attr(not(unix), allow(unused_variables))]
pub(super) fn group_kill_is_settled(result: &std::io::Result<()>, pgid: Option<u32>) -> bool {
    match result {
        Ok(()) => true,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::InvalidInput | std::io::ErrorKind::NotFound
            ) =>
        {
            true
        }
        #[cfg(unix)]
        Err(error) if error.raw_os_error() == Some(libc::ESRCH) => true,
        #[cfg(unix)]
        Err(error) if error.raw_os_error() == Some(libc::EPERM) => {
            pgid.and_then(|pgid| libc::pid_t::try_from(pgid).ok())
                .is_some_and(|pgid| {
                    // SAFETY: signal 0 only checks whether the group exists.
                    let probe = unsafe { libc::killpg(pgid, 0) };
                    probe == -1
                        && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
                })
        }
        Err(_) => false,
    }
}

pub(super) async fn terminate_process_group(child: &mut ProcessGroupGuard) -> std::io::Result<()> {
    let pgid = child.inner().id();
    let kill_result = child.start_kill();
    let wait_result = child.wait().await.map(|_| ());
    if group_kill_is_settled(&kill_result, pgid) && wait_result.is_ok() {
        child.disarm();
    }
    wait_result
}

/// Capture result from an isolated child. Both streams are always drained
pub(super) struct ProcessCapture {
    pub(super) status: ExitStatus,
    pub(super) stdout: Vec<u8>,
    /// True when stdout exceeded `max_capture_bytes` and the drain dropped
    /// the tail. The retained bytes are a partial payload.
    pub(super) stdout_truncated: bool,
    /// Per-stream capture ceiling this run was drained with.
    max_capture_bytes: usize,
    pub(super) stderr: Vec<u8>,
    /// stdout held a complete result, so the child was stopped without
    /// waiting for its own shutdown; `status` then reflects that kill.
    pub(super) result_before_exit: bool,
}

impl ProcessCapture {
    /// stdout of a successful, complete capture. A capture that hit the
    /// ceiling holds a partial payload — parsing it could paste half a
    /// polish result or half a JSONL stream — so it is refused even though
    /// the child exited successfully.
    pub(super) fn complete_stdout(&self) -> Result<&[u8], MappedAiProviderError> {
        if self.stdout_truncated {
            log::warn!(
                "CLI stdout exceeded the {} KiB capture ceiling; refusing partial output",
                self.max_capture_bytes / 1024
            );
            return Err(MappedAiProviderError::new(AiProviderError::BadResponse));
        }
        Ok(&self.stdout)
    }
}

#[derive(Debug)]
pub(super) enum ProcessFailure {
    Spawn(std::io::Error),
    Io(std::io::Error),
    Timeout,
}

/// Run a configured command from a unique temporary cwd. The `TempDir` stays
/// alive until the child has been reaped and both drain tasks have completed.
pub(super) async fn run_isolated_command(
    command: Command,
    stdin_bytes: Option<&[u8]>,
    timeout: Duration,
    max_capture_bytes: usize,
) -> Result<ProcessCapture, ProcessFailure> {
    run_isolated_command_until(command, stdin_bytes, timeout, max_capture_bytes, None).await
}

/// As [`run_isolated_command`], but when `stdout_complete` accepts the
/// captured stdout the child is stopped at once instead of being awaited.
pub(super) async fn run_isolated_command_until(
    mut command: Command,
    stdin_bytes: Option<&[u8]>,
    timeout: Duration,
    max_capture_bytes: usize,
    stdout_complete: Option<fn(&[u8]) -> bool>,
) -> Result<ProcessCapture, ProcessFailure> {
    let deadline = tokio::time::Instant::now() + timeout;
    let temp_dir = TempDir::new().map_err(ProcessFailure::Io)?;
    command.current_dir(temp_dir.path());
    command.stdin(if stdin_bytes.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    command.kill_on_drop(true);

    let mut child = ProcessGroupGuard::new(command.group_spawn().map_err(ProcessFailure::Spawn)?);
    let stdout = match child.inner().stdout.take() {
        Some(stdout) => stdout,
        None => {
            let _ = terminate_process_group(&mut child).await;
            return Err(ProcessFailure::Io(std::io::Error::other(
                "CLI stdout pipe was unavailable",
            )));
        }
    };
    let stderr = match child.inner().stderr.take() {
        Some(stderr) => stderr,
        None => {
            let _ = terminate_process_group(&mut child).await;
            return Err(ProcessFailure::Io(std::io::Error::other(
                "CLI stderr pipe was unavailable",
            )));
        }
    };
    let result_ready = std::sync::Arc::new(tokio::sync::Notify::new());
    let mut stdout_task = Some(match stdout_complete {
        Some(complete) => tokio::spawn(early_result::drain_bounded_signalling(
            stdout,
            max_capture_bytes,
            complete,
            result_ready.clone(),
        )),
        None => tokio::spawn(drain_bounded(stdout, max_capture_bytes)),
    });
    let mut stderr_task = Some(tokio::spawn(drain_bounded(stderr, max_capture_bytes)));

    if let Some(input) = stdin_bytes {
        let mut stdin = match child.inner().stdin.take() {
            Some(stdin) => stdin,
            None => {
                kill_and_reap(&mut child, stdout_task.take(), stderr_task.take()).await;
                return Err(ProcessFailure::Io(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "CLI stdin pipe was unavailable",
                )));
            }
        };
        match tokio::time::timeout_at(deadline, stdin.write_all(input)).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                drop(stdin);
                kill_and_reap(&mut child, stdout_task.take(), stderr_task.take()).await;
                return Err(ProcessFailure::Io(error));
            }
            Err(_) => {
                drop(stdin);
                kill_and_reap(&mut child, stdout_task.take(), stderr_task.take()).await;
                return Err(ProcessFailure::Timeout);
            }
        }
        // Explicitly close stdin so providers waiting for EOF flush promptly.
        drop(stdin);
    }

    let result_before_exit = tokio::select! {
        biased;
        _ = child.wait() => false,
        _ = result_ready.notified() => true,
        _ = tokio::time::sleep_until(deadline) => false,
    };
    if result_before_exit {
        // The result is already complete; killing the group closes the pipes
        // so both drains finish. The exit status no longer says anything.
        let _ = child.start_kill();
    }
    let status = match tokio::time::timeout_at(deadline, child.wait()).await {
        Ok(Ok(status)) => status,
        Ok(Err(error)) => {
            kill_and_reap(&mut child, stdout_task.take(), stderr_task.take()).await;
            return Err(ProcessFailure::Io(error));
        }
        Err(_) => {
            // `kill_on_drop` is defense in depth; explicitly kill and await the
            // child here so timeout never leaves a process or pipe behind.
            kill_and_reap(&mut child, stdout_task.take(), stderr_task.take()).await;
            return Err(ProcessFailure::Timeout);
        }
    };

    let stdout_result = {
        let task = stdout_task
            .as_mut()
            .expect("stdout drain task must be present before joining");
        tokio::time::timeout_at(deadline, task).await
    };
    let (stdout, stdout_truncated) = match stdout_result {
        Err(_) => {
            kill_and_reap(&mut child, stdout_task.take(), stderr_task.take()).await;
            return Err(ProcessFailure::Timeout);
        }
        Ok(joined) => {
            // The task's result has been consumed; remove its handle before
            // handling the result so cleanup cannot await it a second time.
            let _ = stdout_task.take();
            match joined {
                Ok(Ok(captured)) => captured,
                Ok(Err(error)) => {
                    kill_and_reap(&mut child, stdout_task.take(), stderr_task.take()).await;
                    return Err(ProcessFailure::Io(error));
                }
                Err(_) => {
                    kill_and_reap(&mut child, stdout_task.take(), stderr_task.take()).await;
                    return Err(ProcessFailure::Io(std::io::Error::other(
                        "CLI stdout drain task failed",
                    )));
                }
            }
        }
    };

    let stderr_result = {
        let task = stderr_task
            .as_mut()
            .expect("stderr drain task must be present before joining");
        tokio::time::timeout_at(deadline, task).await
    };
    // stderr stays a bounded diagnostic: a dropped tail only trims error
    // context, so its overflow flag is intentionally not surfaced.
    let (stderr, _stderr_truncated) = match stderr_result {
        Err(_) => {
            kill_and_reap(&mut child, stdout_task.take(), stderr_task.take()).await;
            return Err(ProcessFailure::Timeout);
        }
        Ok(joined) => {
            // As above, this completed handle must not be handed to cleanup.
            let _ = stderr_task.take();
            match joined {
                Ok(Ok(captured)) => captured,
                Ok(Err(error)) => return Err(ProcessFailure::Io(error)),
                Err(_) => {
                    return Err(ProcessFailure::Io(std::io::Error::other(
                        "CLI stderr drain task failed",
                    )));
                }
            }
        }
    };
    let _ = terminate_process_group(&mut child).await;
    Ok(ProcessCapture {
        status,
        stdout,
        stdout_truncated,
        max_capture_bytes,
        stderr,
        result_before_exit,
    })
}

/// Drain an entire pipe while retaining only a bounded prefix.
///
/// Draining always runs to EOF so the child can never block on a full pipe
/// (which would deadlock the capture). Returns the retained bytes plus
/// whether anything beyond `max_capture_bytes` was dropped — a set flag
/// means callers must not parse the prefix as a complete payload.
pub(super) async fn drain_bounded<R>(
    mut reader: R,
    max_capture_bytes: usize,
) -> std::io::Result<(Vec<u8>, bool)>
where
    R: tokio::io::AsyncRead + Unpin,
{
    use tokio::io::AsyncReadExt;

    let mut retained = Vec::with_capacity(max_capture_bytes.min(8192));
    let mut chunk = [0_u8; 8192];
    let mut truncated = false;
    loop {
        let read = reader.read(&mut chunk).await?;
        if read == 0 {
            break;
        }
        let take = (max_capture_bytes - retained.len()).min(read);
        retained.extend_from_slice(&chunk[..take]);
        if read > take {
            truncated = true;
        }
    }
    Ok((retained, truncated))
}

pub(super) type BoundedReadTask = tokio::task::JoinHandle<std::io::Result<(Vec<u8>, bool)>>;

pub(super) async fn kill_and_reap(
    child: &mut ProcessGroupGuard,
    stdout_task: Option<BoundedReadTask>,
    stderr_task: Option<BoundedReadTask>,
) {
    let _ = terminate_process_group(child).await;
    for task in [stdout_task, stderr_task].into_iter().flatten() {
        task.abort();
        let _ = task.await;
    }
}

pub(super) fn apply_no_window(command: &mut Command) {
    #[cfg(target_os = "windows")]
    {
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = command;
    }
}

pub(super) fn map_process_failure(failure: ProcessFailure) -> MappedAiProviderError {
    match failure {
        ProcessFailure::Spawn(error) => MappedAiProviderError::new(map_spawn_error(&error)),
        ProcessFailure::Io(error) => MappedAiProviderError::new(AiProviderError::AgentCli(
            sanitize_cli_error(&error.to_string()),
        )),
        ProcessFailure::Timeout => MappedAiProviderError::new(AiProviderError::Timeout),
    }
}

/// Remove control/ANSI bytes and cap untrusted CLI text at 200 characters.
pub(super) fn sanitize_cli_error(raw: &str) -> String {
    let mut clean = String::new();
    let mut in_ansi = false;
    for ch in raw.chars() {
        if ch == '\u{1b}' {
            in_ansi = true;
            continue;
        }
        if in_ansi {
            if ch.is_ascii_alphabetic() {
                in_ansi = false;
            }
            continue;
        }
        if ch.is_control() {
            if matches!(ch, '\n' | '\r' | '\t') {
                clean.push(' ');
            }
        } else {
            clean.push(ch);
        }
        if clean.chars().count() >= MAX_CLI_ERROR_CHARS {
            break;
        }
    }
    let normalized = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    normalized
        .chars()
        .take(MAX_CLI_ERROR_CHARS)
        .collect::<String>()
}

/// Deadline-bound a generic operation. Process helpers perform their own
/// explicit child kill/reap; this utility remains useful for non-process
/// callers and pure timeout tests.
#[cfg(test)]
async fn deadline_bounded<F, Fut>(
    timeout: Duration,
    make_operation: F,
) -> Result<String, MappedAiProviderError>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<String, MappedAiProviderError>>,
{
    match tokio::time::timeout(timeout, make_operation()).await {
        Ok(result) => result,
        Err(_) => Err(MappedAiProviderError::new(AiProviderError::Timeout)),
    }
}

/// Map a process spawn failure to a user-facing provider error. "Not found"
/// (CLI not installed, or PATH miss) is `UnsupportedProvider` so the executor
/// surfaces the raw transcript; permission failures map to `Internal`.
pub(super) fn map_spawn_error(error: &std::io::Error) -> AiProviderError {
    if error.kind() == std::io::ErrorKind::NotFound {
        AiProviderError::UnsupportedProvider
    } else {
        AiProviderError::Internal
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn successful_stdout_overflow_is_flagged_and_refused() {
        // A real child emits 160 KiB on stdout and exits successfully. The
        // drain must keep draining (no deadlock), retain the bounded prefix,
        // report the overflow — and the polish capture must refuse to parse
        // the partial payload instead of pasting it.
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "yes a | head -c 160000"]);
        let capture =
            run_isolated_command(command, None, Duration::from_secs(30), MAX_CAPTURE_BYTES)
                .await
                .expect("overflowing child must be captured without deadlock");

        assert!(capture.status.success());
        assert!(
            capture.stdout_truncated,
            "160 KiB exceeds the 128 KiB capture ceiling"
        );
        assert_eq!(capture.stdout.len(), MAX_CAPTURE_BYTES);
        let error = capture.complete_stdout().unwrap_err();
        assert!(
            matches!(error.error, AiProviderError::BadResponse),
            "partial stdout must never reach a plaintext/JSONL parser"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn successful_stdout_within_cap_completes() {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "printf 'polished text'"]);
        let capture =
            run_isolated_command(command, None, Duration::from_secs(30), MAX_CAPTURE_BYTES)
                .await
                .unwrap();

        assert!(capture.status.success());
        assert!(!capture.stdout_truncated);
        assert_eq!(capture.complete_stdout().unwrap(), b"polished text");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stderr_overflow_stays_a_bounded_diagnostic() {
        // stderr policy: keep draining, keep the bounded prefix, never fail
        // the capture over dropped diagnostics, and never grow unbounded.
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "yes noise | head -c 160000 >&2; printf 'done'"]);
        let capture =
            run_isolated_command(command, None, Duration::from_secs(30), MAX_CAPTURE_BYTES)
                .await
                .unwrap();

        assert!(capture.status.success());
        assert_eq!(capture.stderr.len(), MAX_CAPTURE_BYTES);
        assert!(!capture.stdout_truncated);
        assert_eq!(capture.complete_stdout().unwrap(), b"done");
    }

    #[test]
    fn cli_error_sanitization_is_bounded_and_strips_control_sequences() {
        let raw = format!("\u{1b}[31m{}\nnext", "x".repeat(500));
        let clean = sanitize_cli_error(&raw);
        assert!(clean.chars().count() <= MAX_CLI_ERROR_CHARS);
        assert!(!clean.contains('\u{1b}'));
        assert!(!clean.contains('\n'));
    }

    #[tokio::test(start_paused = true)]
    async fn deadline_bounded_returns_timeout_on_pending_operation() {
        // The kill-timeout invariant: a wedged operation (simulated by a
        // `pending` future — no real process, no network) must surface
        // `Err(Timeout)` at the deadline rather than hanging. Mirrors
        // parakeet's `cancellable_dispatch_enforces_deadline_*` tests.
        let result = deadline_bounded(Duration::from_secs(1), || async {
            std::future::pending::<Result<String, MappedAiProviderError>>().await
        })
        .await;

        let err = result.expect_err("expected Timeout, not a response");
        assert_eq!(err.error, AiProviderError::Timeout);
    }

    #[tokio::test(start_paused = true)]
    async fn deadline_bounded_passes_through_success_before_deadline() {
        let result = deadline_bounded(Duration::from_secs(5), || async {
            Ok("polished".to_string())
        })
        .await;

        assert_eq!(result.unwrap(), "polished");
    }

    #[tokio::test(start_paused = true)]
    async fn deadline_bounded_passes_through_error_before_deadline() {
        let result = deadline_bounded(Duration::from_secs(5), || async {
            Err(MappedAiProviderError::new(AiProviderError::BadResponse))
        })
        .await;

        assert_eq!(result.unwrap_err().error, AiProviderError::BadResponse);
    }

    #[test]
    fn map_spawn_error_classifies_not_found_as_unsupported() {
        // "Not installed" / PATH miss → UnsupportedProvider so the executor
        // surfaces the raw transcript (the CLI simply isn't available).
        let not_found = std::io::Error::new(std::io::ErrorKind::NotFound, "missing");
        assert_eq!(
            map_spawn_error(&not_found),
            AiProviderError::UnsupportedProvider
        );

        let other = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied");
        assert_eq!(map_spawn_error(&other), AiProviderError::Internal);
    }
}
