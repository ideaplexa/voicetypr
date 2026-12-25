//! A prepared Claude process is consumed once, never a reusable conversation.

use parking_lot::Mutex;
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::Instant;

use super::catalog_refresh::apply_claude_effort_env;
use super::output::parse_cli_output;
use super::policy::{
    cold_argv_for_model_with_options, help_advertises_flag, required_capabilities_present,
    CLAUDE_CODE_SPEC,
};
use super::process::{
    apply_no_window, drain_bounded, group_kill_is_settled, map_process_failure,
    terminate_process_group, BoundedReadTask, ProcessFailure, ProcessGroupGuard, MAX_CAPTURE_BYTES,
};
use super::{
    cold_spawn_timeout, discover_capabilities_for_polish, private_input, resolve_binary,
    resolved_path,
};
use crate::ai::contract::AiPolishRequest;
use crate::ai::error::{AiProviderError, MappedAiProviderError};
use crate::ai::providers::PROVIDER_CLAUDE_CODE;
use command_group::AsyncCommandGroup;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::LazyLock;
use std::time::Duration;
use tempfile::TempDir;
use tokio::process::Command;

pub(super) static CLAUDE_SPARE: LazyLock<HotSpare> = LazyLock::new(HotSpare::default);
// Configuration invalidation is separate from consuming/expiring a spare.
static HOT_SPARE_SETTINGS_EPOCH: AtomicU64 = AtomicU64::new(0);

pub(crate) fn invalidate_hot_spare() {
    HOT_SPARE_SETTINGS_EPOCH.fetch_add(1, Ordering::SeqCst);
    CLAUDE_SPARE.invalidate();
}

pub(crate) fn hot_spare_generation() -> u64 {
    HOT_SPARE_SETTINGS_EPOCH.load(Ordering::SeqCst)
}

/// Prepare only the selected, enabled provider's complete request configuration.
pub(crate) async fn warm_hot_spare_if_current(request: &AiPolishRequest, generation: u64) {
    let spare_generation = CLAUDE_SPARE.generation();
    if generation != hot_spare_generation() {
        return;
    }
    if request.provider_id != PROVIDER_CLAUDE_CODE {
        invalidate_hot_spare();
        return;
    }
    let Some(binary_path) = resolve_binary(CLAUDE_CODE_SPEC.binary).await else {
        invalidate_hot_spare();
        return;
    };
    let (capabilities, help, _) =
        discover_capabilities_for_polish(&binary_path, &CLAUDE_CODE_SPEC, false).await;
    if !required_capabilities_present(&CLAUDE_CODE_SPEC, &help)
        || !help_advertises_flag(&help, "--input-format")
        || !help_advertises_flag(&help, "--output-format")
    {
        invalidate_hot_spare();
        return;
    }
    let argv = cold_argv_for_model_with_options(
        &CLAUDE_CODE_SPEC,
        &request.prompt,
        &request.model_id,
        capabilities,
        request.reasoning_level.as_deref(),
        request.fast_mode,
    );
    if generation == hot_spare_generation() {
        CLAUDE_SPARE
            .warm_if_current(&binary_path, &argv, spare_generation)
            .await;
    }
}

const IDLE_EXPIRY: Duration = Duration::from_secs(10 * 60);

#[derive(Clone, Default)]
pub(super) struct HotSpare {
    shared: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    generation: u64,
    spare: Option<Prepared>,
}

struct Prepared {
    binary_path: PathBuf,
    argv: Vec<String>,
    created: Instant,
    child: Option<ProcessGroupGuard>,
    stdout: Option<tokio::task::JoinHandle<Result<String, MappedAiProviderError>>>,
    stderr: Option<BoundedReadTask>,
    cwd: Option<TempDir>,
    prompt_files: Option<TempDir>,
}

impl HotSpare {
    #[cfg(all(test, unix))]
    async fn take_and_run(
        &self,
        binary_path: &Path,
        argv: &[String],
        text: &str,
    ) -> Option<Result<String, MappedAiProviderError>> {
        self.take_and_run_with_budget(binary_path, argv, text, Duration::from_secs(10))
            .await
    }

    pub(super) fn generation(&self) -> u64 {
        self.shared.lock().generation
    }

    #[cfg(all(test, unix))]
    pub(super) async fn warm(&self, binary_path: &Path, argv: &[String]) {
        self.warm_if_current(binary_path, argv, self.generation())
            .await;
    }

    pub(super) async fn warm_if_current(
        &self,
        binary_path: &Path,
        argv: &[String],
        expected_generation: u64,
    ) {
        let generation = {
            let mut state = self.shared.lock();
            if state.generation != expected_generation {
                return;
            }
            // Recording-time language may still be unknown. Preserve the exact
            // last-request spare; settings changes explicitly invalidate it.
            if state
                .spare
                .as_ref()
                .is_some_and(|spare| spare.created.elapsed() < IDLE_EXPIRY)
            {
                return;
            }
            state.generation += 1;
            if state.spare.take().is_some() {
                log::info!("Claude hot spare invalidated");
            }
            state.generation
        };
        let Ok(spare) = Prepared::spawn(binary_path, argv).await else {
            return;
        };
        let expires = spare.created + IDLE_EXPIRY;
        {
            let mut state = self.shared.lock();
            if state.generation != generation {
                log::info!("Claude hot spare invalidated");
                return;
            }
            state.spare = Some(spare);
            log::info!("Claude hot spare prepared");
        }
        let shared = Arc::downgrade(&self.shared);
        tokio::spawn(async move {
            tokio::time::sleep_until(expires).await;
            if let Some(shared) = shared.upgrade() {
                let mut state = shared.lock();
                if state.generation == generation {
                    state.generation += 1;
                    if state.spare.take().is_some() {
                        log::info!("Claude hot spare expired");
                    }
                }
            }
        });
    }

    /// Synchronously kills the idle group and prevents pending spawns publishing.
    pub(super) fn invalidate(&self) {
        let mut state = self.shared.lock();
        state.generation += 1;
        if state.spare.take().is_some() {
            log::info!("Claude hot spare invalidated");
        }
    }

    pub(super) async fn take_and_run_with_budget(
        &self,
        binary_path: &Path,
        argv: &[String],
        text: &str,
        budget: Duration,
    ) -> Option<Result<String, MappedAiProviderError>> {
        let spare = {
            let mut state = self.shared.lock();
            state.generation += 1;
            let spare = state.spare.take()?;
            if !spare.matches(binary_path, argv) {
                log::info!("Claude hot spare mismatch");
                return None;
            }
            if spare.created.elapsed() >= IDLE_EXPIRY {
                log::info!("Claude hot spare expired");
                return None;
            }
            log::info!("Claude hot spare consumed");
            spare
        };
        // Reserve half the executor's existing budget for the caller's cold fallback.
        Some(
            spare
                .run(
                    text,
                    budget.min(cold_spawn_timeout(PROVIDER_CLAUDE_CODE) / 2),
                )
                .await,
        )
    }
}

impl Prepared {
    fn matches(&self, binary_path: &Path, argv: &[String]) -> bool {
        self.binary_path == binary_path && self.argv == argv
    }

    async fn spawn(binary_path: &Path, argv: &[String]) -> Result<Self, MappedAiProviderError> {
        let mut stream_argv = argv.to_vec();
        for index in 0..stream_argv.len().saturating_sub(1) {
            if stream_argv[index] == "--output-format" && stream_argv[index + 1] == "json" {
                stream_argv[index + 1] = "stream-json".to_string();
            }
        }
        stream_argv.extend(["--input-format", "stream-json", "--verbose"].map(str::to_string));
        let cwd = TempDir::new().map_err(|error| map_process_failure(ProcessFailure::Io(error)))?;
        let prompt_files = private_input::private_directory()?;
        let stream_argv =
            private_input::private_argv(&CLAUDE_CODE_SPEC, &stream_argv, prompt_files.path())?;
        let mut command = Command::new(binary_path);
        command.args(&stream_argv);
        apply_claude_effort_env(&mut command, &CLAUDE_CODE_SPEC, argv);
        command.current_dir(cwd.path());
        command.env("PATH", resolved_path(false).await);
        command.env("ZSH_TMUX_AUTOSTART", "false");
        for (name, value) in CLAUDE_CODE_SPEC.static_env {
            command.env(name, value);
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command.kill_on_drop(true);
        apply_no_window(&mut command);
        #[cfg(test)]
        private_input::assert_no_canaries(&command);
        let child = ProcessGroupGuard::new(
            command
                .group_spawn()
                .map_err(|error| map_process_failure(ProcessFailure::Spawn(error)))?,
        );
        // Establish ownership before extracting pipes so every failure kills and reaps.
        let mut spare = Self {
            binary_path: binary_path.to_path_buf(),
            argv: argv.to_vec(),
            created: Instant::now(),
            child: Some(child),
            stdout: None,
            stderr: None,
            cwd: Some(cwd),
            prompt_files: Some(prompt_files),
        };
        let child = spare.child.as_mut().unwrap();
        let stdout = child.inner().stdout.take().ok_or_else(bad_response)?;
        let stderr = child.inner().stderr.take().ok_or_else(bad_response)?;
        spare.stdout = Some(tokio::spawn(read_result(stdout)));
        spare.stderr = Some(tokio::spawn(drain_bounded(stderr, MAX_CAPTURE_BYTES)));
        Ok(spare)
    }

    async fn run(mut self, text: &str, timeout: Duration) -> Result<String, MappedAiProviderError> {
        let deadline = Instant::now() + timeout;
        let result = tokio::time::timeout_at(deadline, async {
            let input = serde_json::json!({
                "type": "user",
                "message": {"role": "user", "content": text}
            });
            let mut bytes = serde_json::to_vec(&input).map_err(|_| bad_response())?;
            bytes.push(b'\n');
            // Keep stdin open: EOF can make Claude exit before returning its result.
            let child = self.child.as_mut().unwrap();
            let stdin = child.inner().stdin.as_mut().ok_or_else(bad_response)?;
            stdin
                .write_all(&bytes)
                .await
                .map_err(|error| map_process_failure(ProcessFailure::Io(error)))?;
            stdin
                .flush()
                .await
                .map_err(|error| map_process_failure(ProcessFailure::Io(error)))?;
            let result = self
                .stdout
                .as_mut()
                .unwrap()
                .await
                .map_err(|_| bad_response())?;
            self.stdout.take();
            if child
                .inner()
                .try_wait()
                .map_err(|error| map_process_failure(ProcessFailure::Io(error)))?
                .is_some_and(|status| !status.success())
            {
                return Err(MappedAiProviderError::new(AiProviderError::AgentCli(
                    "The prepared CLI exited unsuccessfully.".to_string(),
                )));
            }
            result
        })
        .await
        .unwrap_or_else(|_| Err(MappedAiProviderError::new(AiProviderError::Timeout)));
        // Cleanup shares the request deadline; Drop still owns cleanup on cancellation.
        let child = self.child.as_mut().unwrap();
        let pgid = child.inner().id();
        let kill_result = child.start_kill();
        if matches!(
            tokio::time::timeout_at(deadline, child.wait()).await,
            Ok(Ok(_))
        ) && group_kill_is_settled(&kill_result, pgid)
        {
            child.disarm();
            self.child.take();
        }
        result
    }
}

impl Drop for Prepared {
    fn drop(&mut self) {
        for task in [self.stderr.take()].into_iter().flatten() {
            task.abort();
        }
        if let Some(task) = self.stdout.take() {
            task.abort();
        }
        if let Some(mut child) = self.child.take() {
            let _ = child.start_kill();
            let cwd = self.cwd.take();
            let prompt_files = self.prompt_files.take();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let _ = terminate_process_group(&mut child).await;
                    drop(cwd);
                    drop(prompt_files);
                });
            }
        }
    }
}

fn bad_response() -> MappedAiProviderError {
    MappedAiProviderError::new(AiProviderError::BadResponse)
}

/// Byte-based JSONL framing caps the entire conversation, including a line
/// without a newline. Assistant/system events never become polished text.
async fn read_result(
    mut stdout: tokio::process::ChildStdout,
) -> Result<String, MappedAiProviderError> {
    let mut line = Vec::new();
    let mut captured = 0usize;
    let mut chunk = [0u8; 8192];
    loop {
        let read = stdout
            .read(&mut chunk)
            .await
            .map_err(|error| map_process_failure(ProcessFailure::Io(error)))?;
        captured += read;
        if captured > MAX_CAPTURE_BYTES {
            return Err(bad_response());
        }
        for &byte in &chunk[..read] {
            if byte == b'\n' {
                if let Some(result) = parse_result_line(&line) {
                    return result;
                }
                line.clear();
            } else {
                line.push(byte);
            }
        }
        if read == 0 {
            return parse_result_line(&line).unwrap_or_else(|| Err(bad_response()));
        }
    }
}

fn parse_result_line(line: &[u8]) -> Option<Result<String, MappedAiProviderError>> {
    let value: Value = serde_json::from_slice(line).ok()?;
    (value.get("type").and_then(Value::as_str) == Some("result"))
        .then(|| parse_cli_output(CLAUDE_CODE_SPEC.output, line))
}

#[cfg(all(test, unix))]
mod tests;
