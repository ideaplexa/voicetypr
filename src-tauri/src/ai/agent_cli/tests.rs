use super::policy::CLAUDE_CODE_SPEC;
use super::*;
use crate::ai::providers::{
    PROVIDER_AGY, PROVIDER_CLAUDE_CODE, PROVIDER_CODEX, PROVIDER_FX, PROVIDER_OMP,
    PROVIDER_OPENCODE, PROVIDER_PI,
};

#[test]
fn every_agent_cli_uses_the_full_cold_spawn_budget() {
    for provider in [
        PROVIDER_CLAUDE_CODE,
        PROVIDER_PI,
        PROVIDER_OMP,
        PROVIDER_CODEX,
        PROVIDER_OPENCODE,
        PROVIDER_FX,
        PROVIDER_AGY,
    ] {
        assert_eq!(cold_spawn_timeout_ms(provider), 20_000, "{provider}");
    }
}

#[cfg(unix)]
#[tokio::test]
#[serial_test::serial]
async fn capability_refresh_reprobes_an_updated_binary() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::TempDir::new().unwrap();
    let binary = dir.path().join("claude");
    std::fs::write(&binary, b"#!/bin/sh\nprintf 'first-help\\n'\n").unwrap();
    let mut permissions = std::fs::metadata(&binary).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&binary, permissions).unwrap();

    let cache = &*POLISH_CAPABILITY_CACHE;
    cache.lock().await.remove(CLAUDE_CODE_SPEC.provider_id);

    let (_, first_help, first_cached) =
        discover_capabilities_for_polish(&binary, &CLAUDE_CODE_SPEC, false).await;
    assert!(!first_cached);
    assert_eq!(first_help, b"first-help\n");

    std::fs::write(&binary, b"#!/bin/sh\nprintf 'second-help\\n'\n").unwrap();
    let (_, stale_help, stale_cached) =
        discover_capabilities_for_polish(&binary, &CLAUDE_CODE_SPEC, false).await;
    assert!(stale_cached);
    assert_eq!(stale_help, b"first-help\n");

    let (_, refreshed_help, refreshed_cached) =
        discover_capabilities_for_polish(&binary, &CLAUDE_CODE_SPEC, true).await;
    assert!(!refreshed_cached);
    assert_eq!(refreshed_help, b"second-help\n");

    cache.lock().await.remove(CLAUDE_CODE_SPEC.provider_id);
}

#[cfg(unix)]
#[tokio::test]
#[serial_test::serial]
async fn prefetch_fills_the_capability_cache_the_polish_path_reads() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::TempDir::new().unwrap();
    let binary = dir.path().join("claude");
    std::fs::write(&binary, b"#!/bin/sh\nprintf 'prefetched-help\\n'\n").unwrap();
    let mut permissions = std::fs::metadata(&binary).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&binary, permissions).unwrap();

    let cache = &*POLISH_CAPABILITY_CACHE;
    cache.lock().await.remove(CLAUDE_CODE_SPEC.provider_id);

    prefetch_capabilities_with_binary(&CLAUDE_CODE_SPEC, &binary).await;

    let (_, help, cached) =
        discover_capabilities_for_polish(&binary, &CLAUDE_CODE_SPEC, false).await;
    assert!(cached, "prefetch must populate the shared capability cache");
    assert_eq!(help, b"prefetched-help\n");

    cache.lock().await.remove(CLAUDE_CODE_SPEC.provider_id);
}

#[cfg(unix)]
#[tokio::test]
#[serial_test::serial]
async fn public_probe_refresh_invalidates_cached_polish_capabilities() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::TempDir::new().unwrap();
    let binary = dir.path().join("claude");
    std::fs::write(&binary, b"#!/bin/sh\nprintf 'stale-help\\n'\n").unwrap();
    let mut permissions = std::fs::metadata(&binary).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&binary, permissions).unwrap();

    let cache = &*POLISH_CAPABILITY_CACHE;
    cache.lock().await.remove(CLAUDE_CODE_SPEC.provider_id);

    let (_, _, populated) =
        discover_capabilities_for_polish(&binary, &CLAUDE_CODE_SPEC, false).await;
    assert!(!populated);
    let (_, _, cached) = discover_capabilities_for_polish(&binary, &CLAUDE_CODE_SPEC, false).await;
    assert!(cached, "precondition: capabilities are cached");

    // Ordinary detection (no refresh) must leave the cache alone.
    let _ = probe(PROVIDER_CLAUDE_CODE, false).await;
    assert!(
        cache
            .lock()
            .await
            .contains_key(CLAUDE_CODE_SPEC.provider_id),
        "non-refresh detection must keep cached capabilities"
    );

    // The public Refresh path must drop them so polish re-probes --help.
    let _ = probe(PROVIDER_CLAUDE_CODE, true).await;
    assert!(
        !cache
            .lock()
            .await
            .contains_key(CLAUDE_CODE_SPEC.provider_id),
        "public refresh must invalidate cached polish capabilities"
    );

    cache.lock().await.remove(CLAUDE_CODE_SPEC.provider_id);
}

#[cfg(unix)]
#[serial_test::serial]
#[tokio::test]
async fn inflight_capability_probe_cannot_repopulate_after_public_refresh() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::TempDir::new().unwrap();
    let started = dir.path().join("probe-started");
    let release = dir.path().join("release-probe");
    let binary = dir.path().join("claude");
    // The fake CLI signals when the probe has actually started (so the
    // cache check and epoch snapshot have passed), then blocks until the
    // test releases it — ordering is explicit, not sleep-raced.
    std::fs::write(
        &binary,
        format!(
            "#!/bin/sh\ntouch '{}'\nwhile [ ! -f '{}' ]; do sleep 0.02; done\nprintf 'late-help\\n'\n",
            started.display(),
            release.display()
        ),
    )
    .unwrap();
    let mut permissions = std::fs::metadata(&binary).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&binary, permissions).unwrap();

    let cache = &*POLISH_CAPABILITY_CACHE;
    cache.lock().await.remove(CLAUDE_CODE_SPEC.provider_id);
    let probe_binary = binary.clone();
    let probe_task = tokio::spawn(async move {
        discover_capabilities_for_polish(&probe_binary, &CLAUDE_CODE_SPEC, false).await
    });
    // Barrier 1: the child is running, so the probe has passed its cache
    // check and captured the pre-refresh epoch.
    wait_for_path(&started, Duration::from_secs(10)).await;

    // The invalidation step the public Refresh performs (epoch bump +
    // cache drop under the same lock the in-flight probe re-checks).
    // Invoked directly instead of probe(provider, true): the public path
    // also resolves the REAL login shell (up to 15s) before probing,
    // which would race this fake child's bounded --help timeout — that
    // wiring is covered separately by
    // `public_probe_refresh_invalidates_cached_polish_capabilities`.
    invalidate_polish_capabilities(CLAUDE_CODE_SPEC.provider_id).await;

    // Barrier 2: deterministic release; the probe completes AFTER the
    // invalidation landed.
    std::fs::write(&release, b"").unwrap();
    let (_, help, cached) = probe_task.await.unwrap();
    assert_eq!(help, b"late-help\n");
    assert!(!cached);
    assert!(
        !cache
            .lock()
            .await
            .contains_key(CLAUDE_CODE_SPEC.provider_id),
        "a probe that started before the refresh must not repopulate stale capabilities"
    );

    // The next polish probe re-runs --help instead of trusting the stale
    // pre-refresh run.
    let (_, help_after, cached_after) =
        discover_capabilities_for_polish(&binary, &CLAUDE_CODE_SPEC, false).await;
    assert!(!cached_after);
    assert_eq!(help_after, b"late-help\n");

    cache.lock().await.remove(CLAUDE_CODE_SPEC.provider_id);
}

#[cfg(unix)]
#[serial_test::serial]
#[tokio::test]
async fn concurrent_capability_probes_after_refresh_do_not_reuse_another_binarys_help() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::TempDir::new().unwrap();
    let started = dir.path().join("old-probe-started");
    let release = dir.path().join("release-old-probe");
    let old_binary = dir.path().join("old-claude");
    let new_binary = dir.path().join("new-claude");
    std::fs::write(
        &old_binary,
        format!(
            "#!/bin/sh\ntouch '{}'\nwhile [ ! -f '{}' ]; do sleep 0.02; done\nprintf 'old-help\\n'\n",
            started.display(),
            release.display()
        ),
    )
    .unwrap();
    std::fs::write(
        &new_binary,
        b"#!/bin/sh\nprintf 'new-help --no-session-persistence\\n'\n",
    )
    .unwrap();
    for binary in [&old_binary, &new_binary] {
        let mut permissions = std::fs::metadata(binary).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(binary, permissions).unwrap();
    }

    invalidate_polish_capabilities(CLAUDE_CODE_SPEC.provider_id).await;
    // A polish call that already resolved the old path can begin probing
    // after invalidation. It shares the new path's epoch, so the epoch
    // alone cannot protect the replacement's cached capabilities.
    let old_probe = tokio::spawn(async move {
        discover_capabilities_for_polish(&old_binary, &CLAUDE_CODE_SPEC, false).await
    });
    wait_for_path(&started, Duration::from_secs(10)).await;
    let (_, new_help, new_cached) =
        discover_capabilities_for_polish(&new_binary, &CLAUDE_CODE_SPEC, false).await;
    assert!(!new_cached);
    assert_eq!(new_help, b"new-help --no-session-persistence\n");

    std::fs::write(&release, b"").unwrap();
    let (_, old_help, old_cached) = old_probe.await.unwrap();
    assert!(!old_cached);
    assert_eq!(old_help, b"old-help\n");

    let (_, help, cached) =
        discover_capabilities_for_polish(&new_binary, &CLAUDE_CODE_SPEC, false).await;
    assert!(!cached, "a different binary's help must not be a cache hit");
    assert_eq!(help, new_help);
    let (_, help, cached) =
        discover_capabilities_for_polish(&new_binary, &CLAUDE_CODE_SPEC, false).await;
    assert!(cached, "the matching binary should still use the cache");
    assert_eq!(help, new_help);
    invalidate_polish_capabilities(CLAUDE_CODE_SPEC.provider_id).await;
}

/// Bounded, event-driven wait for a readiness marker a fake child writes
/// when it starts. Replaces fixed sleeps: the test proceeds as soon as
/// (and only after) the observed event happens, or fails loudly.
#[cfg(unix)]
async fn wait_for_path(path: &Path, deadline: Duration) {
    let expiry = tokio::time::Instant::now() + deadline;
    while !path.exists() {
        assert!(
            tokio::time::Instant::now() < expiry,
            "readiness marker {:?} never appeared",
            path
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[test]
fn probe_uses_executable_resolution_without_runtime_gates() {
    let ready = probe_for_resolution(
        &CLAUDE_CODE_SPEC,
        &BinaryResolution::Found(PathBuf::from("/safe/claude")),
    );
    assert_eq!(ready.state, AgentCliProbeState::Ready);
    assert_eq!(ready.reasoning_levels, ["low", "medium"]);
    assert!(ready.supports_fast_mode);

    let fx_ready = probe_for_resolution(
        &super::policy::FX_SPEC,
        &BinaryResolution::Found(PathBuf::from("/safe/fx")),
    );
    assert_eq!(fx_ready.state, AgentCliProbeState::Ready);
    assert!(fx_ready.reasoning_levels.is_empty());
    assert!(!fx_ready.supports_fast_mode);

    let missing = probe_for_resolution(&CLAUDE_CODE_SPEC, &BinaryResolution::Missing);
    assert_eq!(missing.state, AgentCliProbeState::Missing);
    assert!(!missing.supports_fast_mode);

    let unsafe_launcher =
        probe_for_resolution(&CLAUDE_CODE_SPEC, &BinaryResolution::UnsafeLauncher);
    assert_eq!(unsafe_launcher.state, AgentCliProbeState::UnsafeLauncher);
}
