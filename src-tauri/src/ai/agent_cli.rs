//! Isolated, single-use runtime for agent-CLI polish providers.
//!
//! This module coordinates executable detection, capability caching and refresh.
//! `invocation` consumes a Claude spare once or falls back to a cold start.
//! `policy` builds in-memory options, not spawn-ready arguments: dynamic prompts
//! must pass through `private_input` or travel via stdin/ACP with the text.
//! `process` owns the bounded child process group, never a shell command string.

mod catalog_refresh;
mod early_result;
mod hot_spare;
mod invocation;
mod model_cache;
mod models;
mod opencode_acp;
mod output;
mod policy;
mod private_input;
mod process;
mod resolution;

pub(crate) use hot_spare::{hot_spare_generation, invalidate_hot_spare, warm_hot_spare_if_current};
pub use invocation::AgentCliRuntime;
pub use models::{list_models, AgentCliModel};
pub(crate) use policy::supports_fast_mode;
pub(crate) use private_input::initialize as initialize_private_input;
pub use resolution::resolve_binary;

use policy::{
    claude_capabilities_from_help, spec_for, supported_reasoning_levels, AgentCliSpec,
    ClaudeCapabilities,
};
use process::{apply_no_window, run_isolated_command, MAX_CAPTURE_BYTES};
use resolution::{resolve_binary_state, resolved_path, BinaryResolution};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::LazyLock;
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::Mutex;

/// Hard wall-clock cap for any single cold-spawn agent-CLI polish. Cold process
/// startup and remote inference are provider-independent sources of latency, so
/// every CLI receives the same bounded budget.
const COLD_SPAWN_TIMEOUT_MS: u64 = 20_000;

pub(crate) fn cold_spawn_timeout_ms(_provider: &str) -> u64 {
    COLD_SPAWN_TIMEOUT_MS
}

fn cold_spawn_timeout(provider: &str) -> Duration {
    Duration::from_millis(cold_spawn_timeout_ms(provider))
}

/// Run a bounded `--help` capability probe. Claude falls back conservatively
/// when this optional probe fails; pi/omp then fail mandatory-capability checks.
struct CachedCapabilities {
    binary_path: PathBuf,
    capabilities: ClaudeCapabilities,
    help: Vec<u8>,
}
static POLISH_CAPABILITY_CACHE: LazyLock<Mutex<HashMap<&'static str, CachedCapabilities>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Bumped on every capability invalidation. An in-flight `--help` probe
/// snapshots the epoch before probing and only repopulates the cache if the
/// epoch still matches, so a probe that started before a public Refresh
/// cannot defeat the invalidation with a stale result.
static POLISH_CAPABILITY_EPOCH: AtomicU64 = AtomicU64::new(0);

/// Drop cached `--help` capabilities for a provider. The public provider
/// Refresh runs this: it must not leave the polish runtime serving
/// capabilities learned from a binary that has since been updated or
/// replaced on PATH.
pub async fn invalidate_polish_capabilities(provider: &str) {
    crate::commands::ai_lifecycle::invalidate();
    model_cache::invalidate(provider);
    let Some(spec) = spec_for(provider) else {
        return;
    };
    // Bump the epoch and drop the entry under the SAME cache lock so the
    // invalidation is atomic for every cache reader: an in-flight probe
    // that snapshotted the previous epoch can never repopulate stale
    // capabilities after this completes.
    let cache = &*POLISH_CAPABILITY_CACHE;
    let mut guard = cache.lock().await;
    POLISH_CAPABILITY_EPOCH.fetch_add(1, Ordering::SeqCst);
    guard.remove(spec.provider_id);
}

async fn discover_capabilities_for_polish(
    binary_path: &Path,
    spec: &'static AgentCliSpec,
    refresh: bool,
) -> (ClaudeCapabilities, Vec<u8>, bool) {
    let cache = &*POLISH_CAPABILITY_CACHE;
    let mut cached = cache.lock().await;
    if refresh {
        POLISH_CAPABILITY_EPOCH.fetch_add(1, Ordering::SeqCst);
        cached.remove(spec.provider_id);
    } else if let Some(entry) = cached.get(spec.provider_id) {
        // A polish request can retain the previous binary path while Refresh
        // resolves its replacement. Even probes in the same epoch must only
        // reuse capabilities discovered from their own binary.
        if entry.binary_path == binary_path {
            return (entry.capabilities, entry.help.clone(), true);
        }
    }
    let epoch = POLISH_CAPABILITY_EPOCH.load(Ordering::SeqCst);
    drop(cached);

    let mut command = Command::new(binary_path);
    command.args(spec.help_argv);
    command.env("PATH", resolved_path(false).await);
    command.env("ZSH_TMUX_AUTOSTART", "false");
    apply_no_window(&mut command);
    match run_isolated_command(command, None, Duration::from_secs(3), MAX_CAPTURE_BYTES).await {
        // A help payload that hit the capture ceiling is unusable; fall back
        // to conservative defaults exactly like a failed probe.
        Ok(capture) if capture.status.success() && !capture.stdout_truncated => {
            let mut help = capture.stdout;
            if !capture.stderr.is_empty() {
                help.extend_from_slice(&capture.stderr);
            }
            let capabilities = claude_capabilities_from_help(&help);
            let mut guard = cache.lock().await;
            if POLISH_CAPABILITY_EPOCH.load(Ordering::SeqCst) == epoch {
                guard.insert(
                    spec.provider_id,
                    CachedCapabilities {
                        binary_path: binary_path.to_path_buf(),
                        capabilities,
                        help: help.clone(),
                    },
                );
            }
            drop(guard);
            (capabilities, help, false)
        }
        _ => (ClaudeCapabilities::default(), Vec::new(), false),
    }
}

/// Best-effort prefetch of a provider's polish readiness: resolve the binary
/// and fill the capability cache with one `--help` probe. Called at recording
/// start for the selected agent-CLI provider so the first polish skips the
/// probe. No user text leaves the machine; failures stay silent because the
/// polish path re-resolves and falls back exactly as before.
async fn prefetch_capabilities_with_binary(spec: &'static AgentCliSpec, binary_path: &Path) {
    let _ = discover_capabilities_for_polish(binary_path, spec, false).await;
}

async fn prefetch_spec(spec: &'static AgentCliSpec) {
    if let Some(binary_path) = resolve_binary(spec.binary).await {
        prefetch_capabilities_with_binary(spec, &binary_path).await;
    }
}

pub(crate) async fn prefetch_polish_capabilities(provider_id: &str) {
    if let Some(spec) = spec_for(provider_id) {
        prefetch_spec(spec).await;
    }
}

/// Executable resolution result sent to the settings UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentCliProbeState {
    Ready,
    Missing,
    UnsafeLauncher,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct AgentCliProbe {
    pub state: AgentCliProbeState,
    /// Static reasoning levels supported by Voicetypr's provider adapter.
    #[serde(rename = "reasoningLevels")]
    pub reasoning_levels: Vec<String>,
    /// Whether this adapter can invoke the CLI's native fast service mode.
    #[serde(rename = "supportsFastMode")]
    pub supports_fast_mode: bool,
}

impl AgentCliProbe {
    fn unavailable(state: AgentCliProbeState) -> Self {
        Self {
            state,
            reasoning_levels: Vec::new(),
            supports_fast_mode: false,
        }
    }
}

fn probe_for_resolution(spec: &AgentCliSpec, resolution: &BinaryResolution) -> AgentCliProbe {
    match resolution {
        BinaryResolution::Found(_) => AgentCliProbe {
            state: AgentCliProbeState::Ready,
            reasoning_levels: supported_reasoning_levels(spec),
            supports_fast_mode: supports_fast_mode(spec.provider_id),
        },
        BinaryResolution::Missing => AgentCliProbe::unavailable(AgentCliProbeState::Missing),
        BinaryResolution::UnsafeLauncher => {
            AgentCliProbe::unavailable(AgentCliProbeState::UnsafeLauncher)
        }
    }
}

/// Detect whether an agent CLI is installed.
///
/// Availability is executable resolution only. Do not run `--version`,
/// `--help`, auth checks, or model commands here: those are provider behavior,
/// not installation signals, and they made settings load slow and brittle.
/// Runtime capability validation remains on the actual polish path.
pub async fn probe(provider: &str, refresh_path: bool) -> AgentCliProbe {
    let Some(spec) = spec_for(provider) else {
        return AgentCliProbe::unavailable(AgentCliProbeState::Missing);
    };
    // An explicit Refresh re-hydrates PATH below; it must also drop the
    // cached polish capabilities so the next polish run re-probes `--help`
    // against the binary that is installed NOW, not the one seen earlier.
    if refresh_path {
        invalidate_polish_capabilities(provider).await;
    }
    let resolution = resolve_binary_state(spec.binary, refresh_path).await;
    if resolution == BinaryResolution::Missing {
        log::debug!(
            "Agent CLI detection could not resolve binary '{}' for provider '{}'",
            spec.binary,
            provider
        );
    }
    probe_for_resolution(spec, &resolution)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "agent_cli_defaults_tests.rs"]
mod defaults_tests;
#[cfg(test)]
mod live_tests;
#[cfg(all(test, unix))]
mod transport_tests;
