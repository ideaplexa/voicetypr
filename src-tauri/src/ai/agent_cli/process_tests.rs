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
    let capture = run_isolated_command(command, None, Duration::from_secs(30), MAX_CAPTURE_BYTES)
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
    let capture = run_isolated_command(command, None, Duration::from_secs(30), MAX_CAPTURE_BYTES)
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
    let capture = run_isolated_command(command, None, Duration::from_secs(30), MAX_CAPTURE_BYTES)
        .await
        .unwrap();

    assert!(capture.status.success());
    assert_eq!(capture.stderr.len(), MAX_CAPTURE_BYTES);
    assert!(!capture.stdout_truncated);
    assert_eq!(capture.complete_stdout().unwrap(), b"done");
}

#[cfg(unix)]
fn stdout_requests_auth(bytes: &[u8]) -> bool {
    bytes
        .windows(b"OAuth login required".len())
        .any(|window| window == b"OAuth login required")
}

#[cfg(unix)]
#[tokio::test]
async fn progressive_auth_detection_interrupts_a_blocked_stdin_write() {
    let mut command = Command::new("/bin/sh");
    command.args([
        "-c",
        "printf 'OAuth login required at https://example.invalid\n'; sleep 30",
    ]);
    let payload = vec![b'x'; 1024 * 1024];
    let started = std::time::Instant::now();

    let capture = run_isolated_command_until(
        command,
        Some(&payload),
        Duration::from_secs(3),
        MAX_CAPTURE_BYTES,
        None,
        Some(stdout_requests_auth),
        None,
    )
    .await
    .expect("auth prompt capture");

    assert!(
        started.elapsed() < Duration::from_secs(2),
        "auth detection must not wait for the blocked stdin writer or timeout"
    );
    assert!(stdout_requests_auth(&capture.stdout));
    assert!(!capture.status.success());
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
