use super::{Observation, SpeechEvidenceClass};
use crate::{audio::tail_shadow::Context, observability, product_analytics::mock_sink::Sink};
use std::path::Path;

fn late_report(start_enabled: bool, change_before_stop: bool, change_after_stop: bool) -> usize {
    let sink = Sink::start();
    if start_enabled {
        sink.opt_in();
    }
    let generation = u64::MAX - 84_000;
    observability::begin(generation);
    let lease = observability::pin(generation).unwrap();
    let start_id = observability::trace_id(generation).unwrap();
    if change_before_stop {
        if start_enabled {
            sink.opt_out();
        }
        sink.opt_in();
    }
    let observation = Observation::new(Path::new(""), generation, false);
    drop(lease);
    for next in 1..=5 {
        observability::begin(generation + next);
    }
    assert!(observability::snapshot(generation).is_none());
    if change_after_stop {
        sink.opt_out();
        sink.opt_in();
    }
    observation.finish(
        SpeechEvidenceClass::Uncertain,
        Context::new(None, None, "whisper"),
    );
    let events = sink.drain();
    for event in &events {
        assert_eq!(event.event_name(), "vad_shadow");
        assert_eq!(event.properties()["dictation_id"], start_id);
        assert!(!event.properties().contains_key("_take_epoch"));
        assert!(!event
            .properties()
            .contains_key("_voicetypr_consent_generation"));
    }
    events.len()
}

#[test]
#[serial_test::serial(analytics_runtime)]
fn started_off_then_enabled_before_stop_is_not_authorized() {
    assert_eq!(late_report(false, true, false), 0);
}

#[test]
#[serial_test::serial(analytics_runtime)]
fn reenabled_before_stop_cannot_inherit_the_previous_take() {
    assert_eq!(late_report(true, true, false), 0);
}

#[test]
#[serial_test::serial(analytics_runtime)]
fn revoked_after_stop_still_rejects_a_late_report() {
    assert_eq!(late_report(true, false, true), 0);
}

#[test]
#[serial_test::serial(analytics_runtime)]
fn unchanged_consent_allows_one_correlated_late_report() {
    assert_eq!(late_report(true, false, false), 1);
}

#[test]
#[serial_test::serial(analytics_runtime)]
fn missing_start_trace_never_uses_the_current_grant() {
    let sink = Sink::start();
    sink.opt_in();
    let generation = u64::MAX - 92_000;
    assert!(observability::snapshot(generation).is_none());
    Observation::new(Path::new(""), generation, false).finish(
        SpeechEvidenceClass::Uncertain,
        Context::new(None, None, "whisper"),
    );
    assert!(sink.drain().is_empty());
}
