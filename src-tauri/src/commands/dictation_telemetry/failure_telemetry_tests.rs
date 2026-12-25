use super::*;
use crate::product_analytics::DictationOutcome;
use crate::recording::delivery::Delivery;

fn new_guard(generation: u64) -> DictationCompletionGuard {
    let mut guard = DictationCompletionGuard::from_snapshot(
        Instant::now(),
        None,
        recording_route(false, "parakeet", "parakeet-tdt-0.6b-v2".to_string()),
        false,
        crate::writing::AppCategory::Other,
    );
    guard.generation = generation;
    crate::observability::begin(generation);
    guard._trace_lease = crate::observability::pin(generation);
    guard
}

fn trace_value(generation: u64, key: &str) -> Option<serde_json::Value> {
    crate::observability::properties(generation)
        .into_iter()
        .find(|(k, _)| *k == key)
        .map(|(_, value)| value)
}

/// Dropping the guard during post-delivery cleanup (e.g. `give_back.finish().await`)
/// must still report the recorded delivery outcome instead of default `Cancelled`.
#[test]
fn abort_after_delivery_never_reports_posted_paste_as_cancelled() {
    let generation = 4419;
    let mut guard = new_guard(generation);
    let _lease = crate::observability::pin(generation);
    guard.delivery(&Delivery::Pasted {
        posted: true,
        ms: 14,
    });
    guard.settle_delivery_outcome();
    assert_eq!(guard.facts.outcome, DictationOutcome::Delivered);
    assert_eq!(
        guard.facts.delivery_outcome,
        crate::product_analytics::DeliveryOutcome::Pasted
    );
    assert_eq!(
        guard.facts.paste,
        crate::product_analytics::DictationPaste::Succeeded
    );
    drop(guard);
    assert_eq!(
        trace_value(generation, "take_result"),
        Some("paste_posted".into())
    );
}

/// A stall paid by the take is told apart from a take that waited on a warm.
#[test]
fn a_paid_reload_is_told_apart_from_a_take_that_waited_on_a_warm() {
    let slow = crate::parakeet::keep_warm::TakeReload::classify(0, 15_457, 18.36);
    let waited = crate::parakeet::keep_warm::TakeReload::classify(12_700, 90, 5.0);
    let fast = crate::parakeet::keep_warm::TakeReload::classify(0, 226, 18.36);
    assert_eq!(slow.as_str(), "paid_by_take");
    assert_eq!(waited.as_str(), "waited_on_warm");
    assert_eq!(fast.as_str(), "none");

    let generation = 4101;
    let _guard = new_guard(generation);
    engine_reload(generation, slow);
    assert_eq!(
        trace_value(generation, "engine_reload")
            .as_ref()
            .and_then(|v| v.as_str()),
        Some("paid_by_take")
    );

    stage(generation, Stage::EngineWait, 0);
    stage(generation, Stage::EngineLoad, 17);
    stage(generation, Stage::Inference, 15_457);
    assert_eq!(
        trace_value(generation, "inference_ms").and_then(|v| v.as_u64()),
        Some(15_457)
    );
    assert_eq!(
        trace_value(generation, "engine_load_ms").and_then(|v| v.as_u64()),
        Some(17)
    );
}

/// A recorder stop that failed to finalise the WAV on a full disk is told
/// apart from a general failure: reason plus the OS error class.
#[test]
fn a_full_disk_stop_error_names_no_space_and_the_recorded_reason() {
    // The classifier reads the number with this platform's own table, so the
    // fixture must use this platform's disk-full code: ENOSPC is 28 on Unix
    // and ERROR_DISK_FULL is 112 on Windows, where 28 means out-of-paper.
    let code = if cfg!(windows) { 112 } else { 28 };
    let error = format!("WAV finalize failed: disk full (os error {code})");
    let class = OsError::in_message(&error);
    assert_eq!(class.map(OsError::as_str), Some("no_space"));
    assert_eq!(
        OsError::in_message("Recorder error: failed to stop within timeout"),
        None
    );

    let generation = 4202;
    let mut guard = new_guard(generation);
    guard.recorder_failed(false, class);
    assert_eq!(guard.facts.outcome, DictationOutcome::Failed);
    assert_eq!(
        trace_value(generation, "failure_reason").and_then(|v| v.as_str().map(str::to_string)),
        Some("recorder_unfinalized".to_string())
    );
    assert_eq!(
        trace_value(generation, "os_error").and_then(|v| v.as_str().map(str::to_string)),
        Some("no_space".to_string())
    );
}

/// Text left on the clipboard is `deferred_to_clipboard`, never "delivered".
#[test]
fn a_deferred_paste_is_its_own_result_with_its_reason() {
    let generation = 4303;
    let mut guard = new_guard(generation);
    guard.delivery(&Delivery::Pasted {
        posted: false,
        ms: 120,
    });
    guard.facts.outcome = DictationOutcome::Delivered;
    guard.settle_trace();
    assert_eq!(
        trace_value(generation, "take_result").and_then(|v| v.as_str().map(str::to_string)),
        Some("deferred_to_clipboard".to_string())
    );
    assert_eq!(
        trace_value(generation, "release_to_delivery_ms").and_then(|v| v.as_u64()),
        Some(0) // measured from a snapshot stop; here only presence matters
    );

    let posted = 4304;
    let mut guard = new_guard(posted);
    guard.delivery(&Delivery::Pasted {
        posted: true,
        ms: 90,
    });
    guard.facts.outcome = DictationOutcome::Delivered;
    guard.settle_trace();
    assert_eq!(
        trace_value(posted, "take_result").and_then(|v| v.as_str().map(str::to_string)),
        Some("paste_posted".to_string())
    );
}

/// A kept take is `kept_for_retry`; a take that could not be kept is `lost`.
#[test]
fn a_kept_take_and_a_lost_take_are_different_results() {
    let kept = 4405;
    let mut guard = new_guard(kept);
    guard.fail(FailureReason::EngineFailed);
    crate::observability::update(kept, "recovery_kind", "engine_failed".into());
    guard.settle_trace();
    assert_eq!(
        trace_value(kept, "take_result").and_then(|v| v.as_str().map(str::to_string)),
        Some("kept_for_retry".to_string())
    );

    let lost = 4406;
    let mut guard = new_guard(lost);
    guard.fail(FailureReason::EngineFailed);
    crate::observability::update(lost, "recovery_kind", "engine_failed".into());
    kept_storage_failed(lost);
    guard.settle_trace();
    assert_eq!(
        trace_value(lost, "take_result").and_then(|v| v.as_str().map(str::to_string)),
        Some("lost".to_string())
    );
}

/// The confirmed value has one producer, the harness, and it can be set.
#[test]
fn the_harness_is_the_only_producer_of_a_confirmed_delivery() {
    let generation = 4551;
    let mut guard = new_guard(generation);
    let _lease = crate::observability::pin(generation);
    guard.confirm_delivered_for_harness();
    drop(guard);
    assert_eq!(
        trace_value(generation, "take_result").and_then(|v| v.as_str().map(str::to_string)),
        Some("delivered_confirmed".to_string())
    );
}

/// A confirmed delivery is only ever the harness's observable value and is
/// never produced by the delivery path itself.
#[test]
fn a_paste_shortcut_is_never_reported_as_confirmed() {
    let generation = 4555;
    let mut guard = new_guard(generation);
    guard.delivery(&Delivery::Pasted {
        posted: true,
        ms: 40,
    });
    guard.facts.outcome = DictationOutcome::Delivered;
    guard.settle_trace();
    assert_ne!(
        trace_value(generation, "take_result").and_then(|v| v.as_str().map(str::to_string)),
        Some("delivered_confirmed".to_string())
    );
}

/// One take reports exactly one result, whatever combination arrives.
#[test]
fn one_take_reports_exactly_one_result() {
    let generation = 4507;
    let mut guard = new_guard(generation);
    guard.delivery(&Delivery::Pasted {
        posted: false,
        ms: 20,
    });
    guard.fail(FailureReason::PasteFailed);
    guard.settle_trace();
    guard.settle_trace();
    let results: Vec<_> = crate::observability::properties(generation)
        .into_iter()
        .filter(|(k, _)| *k == "take_result")
        .collect();
    assert_eq!(results.len(), 1);
    // The delivery step is what the user saw; a later failure does not relabel it.
    assert_eq!(results[0].1.as_str(), Some("deferred_to_clipboard"));
    drop(guard);
    assert!(!crate::observability::claim_completion(generation));
}

#[test]
fn queued_recovery_reports_only_after_the_actual_handoff() {
    for (generation, success, expected) in [
        (4751, Some(true), "kept_for_retry"),
        (4752, Some(false), "lost"),
        (4753, None, "unknown"),
    ] {
        let mut guard = new_guard(generation).awaiting_recovery();
        let _lease = crate::observability::pin(generation);
        guard.fail(FailureReason::EngineNotReady);
        assert_eq!(trace_value(generation, "take_result"), None);
        match success {
            Some(true) => kept(
                generation,
                crate::recording::island::RecoveryKind::ModelMissing,
            ),
            Some(false) => kept_storage_failed(generation),
            None => {}
        }
        drop(guard);
        assert_eq!(
            trace_value(generation, "take_result"),
            Some(expected.into())
        );
    }
}

#[test]
fn invalid_trace_values_fail_closed_before_the_sdk() {
    let _guard = new_guard(4754);
    crate::observability::update(4754, "os_error", "raw error".into());
    assert!(crate::observability::completion_properties(4754).is_none());
    crate::observability::update(4754, "os_error", "none".into());
    crate::observability::update(4754, "inference_ms", 600_001.into());
    assert!(crate::observability::completion_properties(4754).is_none());
    stage(4754, Stage::Inference, 600_001);
    let properties = crate::observability::completion_properties(4754).unwrap();
    assert!(properties.contains(&("inference_ms", 600_000.into())));
    assert!(properties.iter().all(|(key, _)| !key.starts_with('_')));
}

#[test]
fn a_different_or_unopened_stream_is_not_a_fallback() {
    use crate::cloud_stt::CloudProvider::{Deepgram, Soniox};
    let _guard = new_guard(4761);
    assert_eq!(ws_attempt(4761, Soniox, false), None);
    stream_opened(4761, Soniox);
    assert_eq!(ws_attempt(4761, Deepgram, false), None);
    assert_eq!(ws_attempt(4761, Soniox, false), Some(false));
    assert_eq!(ws_attempt(4761, Soniox, true), Some(true));
}

#[test]
fn cancellation_before_dispatch_or_handoff_is_explicit() {
    for generation in [4762, 4763] {
        let mut guard = new_guard(generation);
        if generation == 4762 {
            guard.text_ready("test");
        } else {
            guard = guard.awaiting_recovery();
        }
        crate::recording::queue::abort_task(generation);
        guard.settle_trace();
        assert_eq!(
            trace_value(generation, "take_result"),
            Some("cancelled".into())
        );
    }
}

#[test]
fn interrupted_dispatch_is_unknown_and_a_direct_write_is_not_a_shortcut() {
    let mut guard = new_guard(4725);
    guard.text_ready("test");
    guard.delivery_started();
    guard.settle_trace();
    assert_eq!(trace_value(4725, "take_result"), Some("unknown".into()));
    let mut direct = new_guard(4726);
    direct.delivery(&Delivery::Written { ms: 12 });
    direct.settle_trace();
    assert_eq!(
        trace_value(4726, "take_result"),
        Some("direct_write".into())
    );
    assert!(trace_value(4726, "release_to_delivery_ms").is_some());
}

#[test]
fn history_only_requires_a_completed_save() {
    let mut guard = new_guard(4727);
    guard.delivery(&Delivery::CopyFailed { ms: 1 });
    guard.settle_trace();
    assert_eq!(trace_value(4727, "take_result"), Some("incomplete".into()));
    guard.history_saved(true);
    guard.settle_trace();
    assert_eq!(
        trace_value(4727, "take_result"),
        Some("history_only".into())
    );
}

#[test]
fn every_ending_has_one_explicit_result() {
    use crate::product_analytics::DictationOutcome as Outcome;
    let cases = [
        (Outcome::Cancelled, None, false, TakeResult::Cancelled),
        (
            Outcome::Cancelled,
            Some(TakeResult::Unknown),
            false,
            TakeResult::Unknown,
        ),
        (Outcome::NoSpeech, None, false, TakeResult::NoSpeech),
        // An empty capture is not evidence of silence: it is a take with
        // no text, so it is kept or lost like any other.
        (Outcome::Empty, None, false, TakeResult::Lost),
        (Outcome::Empty, None, true, TakeResult::KeptForRetry),
        // Text was ready but the take ended before delivery.
        (Outcome::Delivered, None, false, TakeResult::Incomplete),
        (
            Outcome::Delivered,
            Some(TakeResult::PastePosted),
            false,
            TakeResult::PastePosted,
        ),
        (
            Outcome::Delivered,
            Some(TakeResult::DeferredToClipboard),
            false,
            TakeResult::DeferredToClipboard,
        ),
        (Outcome::Failed, None, true, TakeResult::KeptForRetry),
        (Outcome::Failed, None, false, TakeResult::Lost),
    ];
    for (outcome, delivered, kept, expected) in cases {
        assert_eq!(
            TakeResult::resolve(outcome, delivered, kept, false),
            expected,
            "{outcome:?} delivered={delivered:?} kept={kept}"
        );
    }
    // A take that could not even be kept is lost, never kept_for_retry.
    assert_eq!(
        TakeResult::resolve(Outcome::Failed, None, true, true),
        TakeResult::Lost
    );
    // A paste shortcut never becomes a delivered value on its own.
    assert_ne!(
        TakeResult::resolve(Outcome::Failed, Some(TakeResult::PastePosted), true, false),
        TakeResult::DeliveredConfirmed
    );
}

/// An empty capture is not proof of silence, and a take that ended with
/// text ready but no delivery says `incomplete`, never `cancelled`.
#[test]
fn a_take_with_no_text_never_claims_silence_and_one_with_text_is_incomplete() {
    let empty = 4701;
    let mut guard = new_guard(empty);
    guard.no_text(DictationOutcome::Empty, FailureReason::TooShort);
    guard.settle_trace();
    assert_eq!(
        trace_value(empty, "take_result").and_then(|v| v.as_str().map(str::to_string)),
        Some("lost".to_string())
    );

    let ready = 4702;
    let mut guard = new_guard(ready);
    guard.text_ready("two words");
    // The task ends without ever reaching a delivery step.
    guard.facts.outcome = DictationOutcome::Cancelled;
    guard.settle_trace();
    assert_eq!(
        trace_value(ready, "take_result").and_then(|v| v.as_str().map(str::to_string)),
        Some("incomplete".to_string())
    );
}

/// A paste whose result the OS would not confirm is unknown even when
/// History has a copy: it may already have reached the cursor.
#[test]
fn an_uncertain_paste_is_unknown_and_history_does_not_relabel_it() {
    let generation = 4729;
    let mut guard = new_guard(generation);
    guard.delivery(&Delivery::PasteUncertain { ms: 40 });
    guard.history_saved(true);
    guard.settle_trace();
    assert_eq!(
        trace_value(generation, "take_result").and_then(|v| v.as_str().map(str::to_string)),
        Some("unknown".to_string())
    );
    assert_eq!(
        trace_value(generation, "failure_reason").and_then(|v| v.as_str().map(str::to_string)),
        Some("paste_failed".to_string())
    );
    assert_eq!(trace_value(generation, "release_to_delivery_ms"), None);
    assert!(trace_value(generation, "insertion_ms").is_some());
}

/// History refused the text, so `history_only` would be a lie.
#[test]
fn a_history_save_that_failed_is_not_history_only() {
    let generation = 4711;
    let mut guard = new_guard(generation);
    guard.delivery(&Delivery::PasteFailed { ms: 40 });
    guard.facts.outcome = DictationOutcome::Failed;
    guard.history_saved(false);
    guard.settle_trace();
    assert_eq!(
        trace_value(generation, "take_result").and_then(|v| v.as_str().map(str::to_string)),
        Some("lost".to_string())
    );
}

/// A cleared take reaches History or nothing at all.
#[test]
fn a_cleared_take_is_history_only_only_after_the_save() {
    for (generation, saved, expected) in [
        (4741u64, Some(true), "history_only"),
        (4742, Some(false), "lost"),
        (4743, None, "incomplete"),
    ] {
        let mut guard = new_guard(generation);
        guard.delivery(&Delivery::NothingToInsert);
        if let Some(saved) = saved {
            guard.history_saved(saved);
        }
        guard.settle_trace();
        assert_eq!(
            trace_value(generation, "take_result"),
            Some(expected.into()),
            "saved={saved:?}"
        );
    }
}

/// Stop-to-delivery is measured only when text actually left the app.
#[test]
fn a_held_take_records_no_release_to_delivery() {
    for (generation, delivery) in [
        (4721u64, Delivery::Held),
        (4722, Delivery::Discarded),
        (4723, Delivery::PasteFailed { ms: 1 }),
        (4724, Delivery::CopyFailed { ms: 2 }),
    ] {
        let mut guard = new_guard(generation);
        guard.delivery(&delivery);
        guard.settle_trace();
        assert_eq!(
            trace_value(generation, "release_to_delivery_ms"),
            None,
            "{delivery:?} recorded a delivery that never happened"
        );
    }
}

/// A recorder stop error keeps its OS class even when the WAV finalized.
#[test]
fn a_stop_error_that_still_finalized_keeps_its_os_class() {
    let generation = 4731;
    let guard = new_guard(generation);
    let code = if cfg!(windows) { 112 } else { 28 };
    guard.stop_os_error(OsError::in_message(&format!(
        "write failed (os error {code})"
    )));
    assert_eq!(
        trace_value(generation, "os_error").and_then(|v| v.as_str().map(str::to_string)),
        Some("no_space".to_string())
    );
}

/// A stale reason never overwrites the root cause a take already has.
#[test]
fn the_first_failure_reason_wins() {
    let generation = 4608;
    let _guard = new_guard(generation);
    failure(generation, FailureReason::EngineTimeout);
    failure(generation, FailureReason::PasteFailed);
    assert_eq!(
        trace_value(generation, "failure_reason").and_then(|v| v.as_str().map(str::to_string)),
        Some("engine_timeout".to_string())
    );
}

/// Release-to-delivery is separate from stop-to-text and bounded.
#[test]
fn release_to_delivery_is_reported_separately_from_stop_to_text() {
    let generation = 4709;
    let mut guard = new_guard(generation);
    guard.facts.stop_to_text_ms = 400;
    guard.delivery(&Delivery::Pasted {
        posted: true,
        ms: 75,
    });
    let saved = crate::observability::properties(generation);
    let value = |key: &str| {
        saved
            .iter()
            .find(|(k, _)| *k == key)
            .and_then(|(_, v)| v.as_u64())
    };
    assert!(value("release_to_delivery_ms").is_some());
    assert_eq!(value("insertion_ms"), Some(75));
    assert_eq!(guard.facts.stop_to_text_ms, 400);
}

/// Disk and memory buckets are closed and monotone.
#[test]
fn resource_buckets_are_closed() {
    let mb = 1024 * 1024;
    assert_eq!(disk_free_bucket(None), "unknown");
    assert_eq!(disk_free_bucket(Some(10 * mb)), "lt_256mb");
    assert_eq!(disk_free_bucket(Some(500 * mb)), "256mb_1gb");
    assert_eq!(disk_free_bucket(Some(3 * 1024 * mb)), "1_5gb");
    assert_eq!(disk_free_bucket(Some(10 * 1024 * mb)), "5_20gb");
    assert_eq!(disk_free_bucket(Some(50 * 1024 * mb)), "gte_20gb");

    assert_eq!(memory_pressure_bucket(0, 0), "unknown");
    assert_eq!(memory_pressure_bucket(8, 16), "normal");
    assert_eq!(memory_pressure_bucket(2, 16), "elevated");
    assert_eq!(memory_pressure_bucket(1, 16), "high");
    assert_eq!(memory_pressure_bucket(0, 16), "critical");
}
