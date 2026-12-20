use super::test_support::sample_job;
use super::{
    cancelled, remap_timed_out, run_local_engine_with_hard_timeout, tell_if_slow, EngineClock,
    LOCAL_ENGINE_TIMEOUT_GRACE, PARAKEET_PREPARING_AFTER,
};
use crate::transcription::error::{TranscriptionError, TranscriptionErrorCode};
use crate::transcription::request::CancellationToken;
#[cfg(target_os = "macos")]
use crate::transcription::request::TimeoutPolicy;
use crate::transcription::{TranscriptionResult, TranscriptionSource};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[tokio::test]
async fn local_hard_timeout_returns_timeout_and_cancels_without_waiting_for_engine() {
    let cancellation = CancellationToken::new();
    let timed_out = Arc::new(AtomicBool::new(false));
    let started = Arc::new(AtomicBool::new(false));
    let started_in_engine = started.clone();

    let result = run_local_engine_with_hard_timeout(
        async move {
            started_in_engine.store(true, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(200)).await;
            Ok(TranscriptionResult::new(&sample_job(), "late"))
        },
        Some(Duration::from_millis(5)),
        Duration::from_millis(5),
        cancellation.clone(),
        timed_out.clone(),
        TranscriptionSource::DesktopRecording,
        &EngineClock::new(),
    )
    .await;

    assert!(started.load(Ordering::SeqCst));
    assert!(cancellation.is_cancelled());
    assert_eq!(
        cancellation.cause(),
        Some(crate::transcription::request::CancelCause::EngineTimeout)
    );
    assert!(timed_out.load(Ordering::SeqCst));
    assert_eq!(result.unwrap_err().code, TranscriptionErrorCode::Timeout);
}

#[tokio::test(start_paused = true)]
async fn a_take_queued_behind_a_file_job_times_out_on_its_decode_not_its_wait() {
    let gate = Arc::new(tokio::sync::Mutex::new(()));
    let file_job = gate.clone().lock_owned().await;
    let cancellation = CancellationToken::new();
    let timed_out = Arc::new(AtomicBool::new(false));
    let clock = EngineClock::new();
    let decode_started = Arc::new(AtomicBool::new(false));
    let take = tokio::spawn({
        let (gate, cancellation, timed_out, clock, decode_started) = (
            gate.clone(),
            cancellation.clone(),
            timed_out.clone(),
            clock.clone(),
            decode_started.clone(),
        );
        async move {
            let should_cancel = {
                let cancellation = cancellation.clone();
                move || cancellation.is_cancelled()
            };
            let decode = clock.scope(async move {
                let _engine =
                    crate::transcription::engines::lock_local_model_gate(&gate, should_cancel)
                        .await
                        .map_err(|_| cancelled(TranscriptionSource::DesktopRecording))?;
                decode_started.store(true, Ordering::SeqCst);
                std::future::pending::<Result<TranscriptionResult, TranscriptionError>>().await
            });
            run_local_engine_with_hard_timeout(
                decode,
                Some(Duration::from_secs(180)),
                LOCAL_ENGINE_TIMEOUT_GRACE,
                cancellation,
                timed_out,
                TranscriptionSource::DesktopRecording,
                &clock,
            )
            .await
        }
    });

    tokio::time::sleep(Duration::from_secs(300)).await;
    assert!(
        !take.is_finished(),
        "the wait for the engine must not time out"
    );
    assert!(!cancellation.is_cancelled());
    assert!(!decode_started.load(Ordering::SeqCst));

    drop(file_job);
    tokio::time::sleep(Duration::from_secs(181)).await;
    assert!(decode_started.load(Ordering::SeqCst));
    assert!(!take.is_finished(), "the decode gets its whole budget");

    tokio::time::sleep(Duration::from_secs(2)).await;
    let result = take.await.unwrap();
    assert_eq!(result.unwrap_err().code, TranscriptionErrorCode::Timeout);
    assert_eq!(
        cancellation.cause(),
        Some(crate::transcription::request::CancelCause::EngineTimeout)
    );
    assert!(timed_out.load(Ordering::SeqCst));
}

#[tokio::test]
async fn local_engine_success_within_grace_is_not_remapped_to_timeout() {
    // The cooperative watchdog has fired right around the decode's completion
    // — exactly the completion window the old in-helper Ok-path remap read
    // inside of. Simulate that by pre-setting the shared flag.
    let cancellation = CancellationToken::new();
    let timed_out = Arc::new(AtomicBool::new(true));

    // The decode completes successfully well within the hard deadline
    // (budget + grace), i.e. inside the grace window around the cooperative
    // deadline.
    let result = run_local_engine_with_hard_timeout(
        async { Ok(TranscriptionResult::new(&sample_job(), "decoded")) },
        Some(Duration::from_millis(50)),
        Duration::from_secs(2),
        cancellation.clone(),
        timed_out.clone(),
        TranscriptionSource::DesktopRecording,
        &EngineClock::new(),
    )
    .await;

    // A genuine successful decode must be returned as-is — the helper no
    // longer consults the watchdog flag for a completed result; the caller
    // remaps only after aborting the watchdog.
    let ok = result.expect("successful decode must not be remapped to Timeout");
    assert_eq!(ok.raw_text, "decoded");
    // The helper must not cancel on the Ok path — only its own hard-timeout
    // branch cancels.
    assert!(
        !cancellation.is_cancelled(),
        "helper must not cancel on a completed result"
    );
}

#[test]
fn remap_timed_out_relabels_cancelled_as_timeout_only_when_fired() {
    let err = || {
        Err::<TranscriptionResult, _>(TranscriptionError::new(
            TranscriptionErrorCode::Cancelled,
            TranscriptionSource::DesktopRecording,
            "Transcription cancelled",
        ))
    };

    // Watchdog fired: a cancellation is really a timeout.
    let remapped = remap_timed_out(err(), true, TranscriptionSource::DesktopRecording);
    assert_eq!(remapped.unwrap_err().code, TranscriptionErrorCode::Timeout);

    // No watchdog: a real user cancellation stays cancelled.
    let kept = remap_timed_out(err(), false, TranscriptionSource::DesktopRecording);
    assert_eq!(kept.unwrap_err().code, TranscriptionErrorCode::Cancelled);
}

#[test]
fn remap_timed_out_maps_every_result_to_timeout_when_fired() {
    let cases = [
        Ok(TranscriptionResult::new(&sample_job(), "hi")),
        Err(TranscriptionError::new(
            TranscriptionErrorCode::Cancelled,
            TranscriptionSource::DesktopRecording,
            "Transcription cancelled",
        )),
        Err(TranscriptionError::new(
            TranscriptionErrorCode::EngineFailed,
            TranscriptionSource::DesktopRecording,
            "boom",
        )),
    ];

    for result in cases {
        let remapped = remap_timed_out(result, true, TranscriptionSource::DesktopRecording);
        assert_eq!(remapped.unwrap_err().code, TranscriptionErrorCode::Timeout);
    }

    let kept_ok = remap_timed_out(
        Ok(TranscriptionResult::new(&sample_job(), "hi")),
        false,
        TranscriptionSource::DesktopRecording,
    )
    .unwrap();
    assert_eq!(kept_ok.raw_text, "hi");

    for code in [
        TranscriptionErrorCode::Cancelled,
        TranscriptionErrorCode::EngineFailed,
    ] {
        let kept = remap_timed_out(
            Err(TranscriptionError::new(
                code,
                TranscriptionSource::DesktopRecording,
                "original",
            )),
            false,
            TranscriptionSource::DesktopRecording,
        );
        assert_eq!(kept.unwrap_err().code, code);
    }
}

#[tokio::test(start_paused = true)]
async fn a_parakeet_compile_tells_the_user_once_and_still_delivers_the_take() {
    let told = std::cell::Cell::new(0);
    let compile = async {
        tokio::time::sleep(std::time::Duration::from_secs(106)).await;
        "loaded"
    };

    let result = tell_if_slow(
        compile,
        PARAKEET_PREPARING_AFTER,
        || true,
        || told.set(told.get() + 1),
    )
    .await;

    assert_eq!(result, "loaded");
    assert_eq!(told.get(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_take_stopped_during_a_model_switch_is_told_within_about_two_seconds() {
    let start = tokio::time::Instant::now();
    let told_at = std::cell::Cell::new(None);
    let rest_of_a_switch_load = async {
        tokio::time::sleep(std::time::Duration::from_secs(4)).await;
        "loaded"
    };

    let result = tell_if_slow(
        rest_of_a_switch_load,
        PARAKEET_PREPARING_AFTER,
        || true,
        || told_at.set(Some(start.elapsed().as_secs())),
    )
    .await;

    assert_eq!(result, "loaded");
    assert_eq!(told_at.get(), Some(2));
}

#[tokio::test(start_paused = true)]
async fn a_warm_parakeet_load_shows_nothing() {
    let told = std::cell::Cell::new(false);
    let warm = async {
        tokio::time::sleep(std::time::Duration::from_millis(700)).await;
        "loaded"
    };

    let result = tell_if_slow(warm, PARAKEET_PREPARING_AFTER, || true, || told.set(true)).await;

    assert_eq!(result, "loaded");
    assert!(!told.get());
}

#[tokio::test(start_paused = true)]
async fn a_wait_behind_another_job_shows_nothing_until_the_load_itself_runs() {
    let start = tokio::time::Instant::now();
    let told_at = std::cell::Cell::new(None);
    let queued_then_compile = async {
        tokio::time::sleep(std::time::Duration::from_secs(120)).await;
        "loaded"
    };
    let loading = || start.elapsed() >= std::time::Duration::from_secs(40);

    let result = tell_if_slow(
        queued_then_compile,
        PARAKEET_PREPARING_AFTER,
        loading,
        || told_at.set(Some(start.elapsed().as_secs())),
    )
    .await;

    assert_eq!(result, "loaded");
    assert_eq!(told_at.get(), Some(40));
}

#[tokio::test(start_paused = true)]
async fn a_long_wait_with_no_load_running_shows_nothing() {
    let told = std::cell::Cell::new(false);
    let behind_a_file_job = async {
        tokio::time::sleep(std::time::Duration::from_secs(90)).await;
        "loaded"
    };

    let result = tell_if_slow(
        behind_a_file_job,
        PARAKEET_PREPARING_AFTER,
        || false,
        || told.set(true),
    )
    .await;

    assert_eq!(result, "loaded");
    assert!(!told.get());
}

#[tokio::test(start_paused = true)]
async fn an_aborted_take_leaves_no_watchdog_to_cancel_the_next_one() {
    let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = cancelled.clone();
    let watchdog = super::AbortOnDrop(tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(180)).await;
        flag.store(true, std::sync::atomic::Ordering::SeqCst);
    }));
    let take = tokio::spawn(async move {
        let _watchdog = watchdog;
        std::future::pending::<()>().await;
    });

    take.abort();
    let _ = take.await;
    tokio::time::sleep(std::time::Duration::from_secs(600)).await;

    assert!(!cancelled.load(std::sync::atomic::Ordering::SeqCst));
}

#[cfg(target_os = "macos")]
#[test]
fn a_short_parakeet_dictation_outlasts_two_measured_compiles() {
    let measured_compile = std::time::Duration::from_secs(106);
    let parakeet = super::ActiveEngineSelection::Parakeet {
        model_name: "parakeet-tdt-0.6b-v3".to_string(),
    };
    let budget = super::transcription_watchdog_budget(Some(5_000))
        + super::preparation_allowance(&parakeet, &TimeoutPolicy::Interactive);
    assert!(budget > measured_compile * 2 + std::time::Duration::from_secs(60));
    assert_eq!(
        super::preparation_allowance(&parakeet, &TimeoutPolicy::Upload),
        std::time::Duration::ZERO
    );
}
