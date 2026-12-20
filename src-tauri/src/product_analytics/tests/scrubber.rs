use super::*;

#[test]
#[serial_test::serial(analytics_runtime)]
fn debug_build_is_inert_even_when_enabled() {
    let _guard = CONSENT_TEST_LOCK.lock();
    assert!(!is_available());
    enable("install-id".to_string());
    assert!(!is_enabled());
    disable();
}

#[test]
#[serial_test::serial(analytics_runtime)]
fn missing_consent_version_requires_acknowledgement_and_blocks_egress() {
    let value = serde_json::json!({
        KEY_ANALYTICS_ENABLED: true,
        KEY_ANALYTICS_INSTALL_ID: "id",
    });
    let consent = consent_from_value(Some(&value));
    assert!(consent.consent_required);
    assert!(!consent.effective_enabled());
}

#[test]
#[serial_test::serial(analytics_runtime)]
fn explicit_opt_out_remains_disabled_after_acknowledgement() {
    let value = serde_json::json!({
        KEY_PRIVACY_CONSENT_VERSION: PRIVACY_CONSENT_VERSION,
        KEY_ANALYTICS_ENABLED: false,
        KEY_ANALYTICS_INSTALL_ID: "id",
    });
    let consent = consent_from_value(Some(&value));
    assert!(!consent.consent_required);
    assert!(!consent.effective_enabled());
}

#[test]
#[serial_test::serial(analytics_runtime)]
fn event_scrubber_rebuilds_properties_and_drops_unknown_fields() {
    let _guard = CONSENT_TEST_LOCK.lock();
    let generation = {
        let mut state = RUNTIME.write();
        state.enabled = true;
        state.generation
    };
    let mut event = event_with_generation("transcription.stage_finished", generation);
    event.insert_prop("stage", "decode").unwrap();
    event.insert_prop("outcome", "succeeded").unwrap();
    event.insert_prop("duration_bucket", "500_1499ms").unwrap();
    event.insert_prop("transcript", "must not leave").unwrap();

    let scrubbed = scrub_event(event).expect("known event accepted");
    assert_eq!(scrubbed.properties().get("transcript"), None);
    assert_eq!(
        scrubbed.properties().get("$process_person_profile"),
        Some(&Value::Bool(false))
    );
    assert_eq!(
        scrubbed.properties().get("$geoip_disable"),
        Some(&Value::Bool(true))
    );
    assert_eq!(
        scrubbed.properties().get("stage").and_then(Value::as_str),
        Some("decode")
    );
}

#[test]
#[serial_test::serial(analytics_runtime)]
fn unknown_event_names_are_rejected() {
    let _guard = CONSENT_TEST_LOCK.lock();
    let generation = {
        let mut state = RUNTIME.write();
        state.enabled = true;
        state.generation
    };
    let event = event_with_generation("frontend.error", generation);
    assert!(scrub_event(event).is_none());
}

#[test]
#[serial_test::serial(analytics_runtime)]
fn stale_generation_is_rejected_after_revocation() {
    let _guard = CONSENT_TEST_LOCK.lock();
    let generation = {
        let mut state = RUNTIME.write();
        state.enabled = true;
        state.generation
    };
    let event = event_with_generation("app_started", generation);
    RUNTIME.write().generation = generation.wrapping_add(1);
    assert!(scrub_event(event).is_none());
}

#[test]
#[serial_test::serial(analytics_runtime)]
fn invalid_stored_install_id_is_never_used() {
    let value = serde_json::json!({
        KEY_PRIVACY_CONSENT_VERSION: PRIVACY_CONSENT_VERSION,
        KEY_ANALYTICS_ENABLED: true,
        KEY_ANALYTICS_INSTALL_ID: "/Users/example/private-transcript.txt",
    });
    let consent = consent_from_value(Some(&value));
    assert_eq!(consent.install_id, None);
    assert!(!consent.effective_enabled());
}

#[test]
#[serial_test::serial(analytics_runtime)]
fn arbitrary_provider_and_model_values_are_bucketed() {
    assert_eq!(safe_provider_id("secret-provider"), "unknown");
    assert_eq!(safe_model_id("unknown", "private-model-name"), "custom");
}

#[test]
#[serial_test::serial(analytics_runtime)]
fn polish_attempts_include_fallbacks_but_not_disabled_events() {
    for (outcome, expected) in [
        (PolishOutcome::Fallback, true),
        (PolishOutcome::Applied, true),
        (PolishOutcome::Unchanged, true),
        (PolishOutcome::Disabled, false),
        (PolishOutcome::Skipped, false),
    ] {
        let mut event = Event::new("polish.finished".to_string(), "install-id".to_string());
        insert_event_properties(
            &mut event,
            ProductEvent::PolishFinished {
                outcome,
                preset: PolishPreset::CleanDictation,
                provider_id: "pi".to_string(),
                model_id: String::new(),
            },
        );
        assert_eq!(
            event.properties().get("attempted").and_then(Value::as_bool),
            Some(expected)
        );
    }
}

#[test]
#[serial_test::serial(analytics_runtime)]
fn duration_values_are_bounded_into_closed_buckets() {
    assert_eq!(duration_bucket(499), "lt_500ms");
    assert_eq!(duration_bucket(500), "500_1499ms");
    assert_eq!(duration_bucket(u64::MAX), "gte_60000ms");
}
