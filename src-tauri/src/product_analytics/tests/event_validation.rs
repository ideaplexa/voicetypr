use super::*;

/// The new failure fields are closed enums and bounded integers; anything
/// else (a path, a word, an out-of-range number) flips the whole event closed.
#[test]
#[serial_test::serial(analytics_runtime)]
fn failure_fields_are_closed_and_bounded() {
    let good = [
        ("take_result", Value::from("deferred_to_clipboard")),
        ("failure_reason", Value::from("recorder_unfinalized")),
        ("os_error", Value::from("no_space")),
        ("paste_block", Value::from("menu_tracking")),
        ("engine_reload", Value::from("paid_by_take")),
        ("engine_fallback", Value::from("model")),
        ("disk_free", Value::from("lt_256mb")),
        ("memory_pressure", Value::from("critical")),
        ("preview_stream_failed", Value::Bool(true)),
        ("kept_storage_failed", Value::Bool(false)),
        ("capture_stop_ms", Value::from(127)),
        ("prepare_ms", Value::from(41)),
        ("engine_wait_ms", Value::from(0)),
        ("engine_load_ms", Value::from(17)),
        ("inference_ms", Value::from(15_457)),
        ("engine_ms", Value::from(15_480)),
        ("formatting_ms", Value::from(3)),
        ("polish_ms", Value::from(210)),
        ("release_to_delivery_ms", Value::from(640)),
        ("insertion_ms", Value::from(88)),
    ];
    let event = event_with_trace_properties(&good);
    let validated = validated_dynamic_properties(&event).expect("closed fields accepted");
    let keys: Vec<&str> = validated.iter().map(|(key, _)| *key).collect();
    assert!(keys.contains(&"take_result"));
    assert!(keys.contains(&"inference_ms"));

    for (key, bad) in [
        ("take_result", Value::from("/Users/alice/take.wav")),
        ("failure_reason", Value::from("the user said hello")),
        ("os_error", Value::from("EDQUOT-ish")),
        ("paste_block", Value::from("Slack")),
        ("engine_reload", Value::from("slow")),
        ("engine_fallback", Value::from("other")),
        ("disk_free", Value::from("plenty")),
        ("memory_pressure", Value::from("fine")),
        ("inference_ms", Value::from(600_001)),
        ("inference_ms", Value::from("15457")),
        ("preview_stream_failed", Value::from("yes")),
    ] {
        let event = event_with_trace_properties(&[(key, bad.clone())]);
        assert!(
            validated_dynamic_properties(&event).is_none(),
            "accepted {key}={bad}"
        );
    }
}

/// With sharing off, a take's failure fields never leave the process: the
/// scrubber drops the event before egress and leaves the trace untouched.
#[test]
#[serial_test::serial(analytics_runtime)]
fn consent_off_sends_no_failure_fields() {
    let _guard = CONSENT_TEST_LOCK.lock();
    let (generation, previous) = {
        let mut state = RUNTIME.write();
        let previous = state.enabled;
        state.enabled = false;
        (state.generation, previous)
    };
    let build = |generation: u64| {
        let mut event = event_with_generation("dictation_completed", generation);
        insert_event_properties(&mut event, build_dictation_completed(dictation_facts()));
        event
            .insert_prop("failure_reason", Value::from("recorder_unfinalized"))
            .unwrap();
        event
            .insert_prop("os_error", Value::from("no_space"))
            .unwrap();
        event
    };
    crate::observability::begin(4811);
    let _off = crate::observability::pin(4811);
    assert!(scrub_event(build(generation)).is_none());
    RUNTIME.write().enabled = true;
    assert!(scrub_event(build(generation)).is_some());
    assert_eq!(crate::observability::take_epoch(4811), None);
    crate::observability::begin(4812);
    let _on = crate::observability::pin(4812);
    assert_eq!(crate::observability::take_epoch(4812), Some(generation));
    RUNTIME.write().generation = generation.wrapping_add(1);
    assert_eq!(crate::observability::take_epoch(4812), None);
    assert!(scrub_event(build(generation)).is_none());
    let mut state = RUNTIME.write();
    state.generation = generation;
    state.enabled = previous;
}

/// A take's payload never carries free text, on any path that ends it.
#[test]
#[serial_test::serial(analytics_runtime)]
fn a_failed_take_payload_carries_no_free_text() {
    for (name, value) in [
        ("/Users/moinul/Library/Logs/take.wav", Value::from("path")),
        ("Hello, this is what I said.", Value::from("words")),
        ("com.apple.Terminal", Value::from("app")),
    ] {
        let mut facts = dictation_facts();
        facts.outcome = DictationOutcome::Failed;
        facts.model = name.to_string();
        let generation = {
            let mut state = RUNTIME.write();
            state.enabled = true;
            state.generation
        };
        let mut event = event_with_generation("dictation_completed", generation);
        insert_event_properties(&mut event, build_dictation_completed(facts));
        let scrubbed = scrub_event(event).expect("closed event accepted");
        let payload = serde_json::to_string(scrubbed.properties()).unwrap();
        assert!(!payload.contains(name), "{value:?} leaked into the payload");
    }
}

#[test]
fn command_completion_only_accepts_a_boolean() {
    let mut event = event_with_generation("command_mode_completed", 1);
    assert!(validated_dynamic_properties(&event).is_none());
    insert_event_properties(
        &mut event,
        ProductEvent::CommandModeCompleted { success: true },
    );
    let _ = event.insert_prop("selection", "private-canary");
    assert_eq!(
        validated_dynamic_properties(&event),
        Some(vec![("success", Value::Bool(true))])
    );
}
#[test]
#[serial_test::serial(analytics_runtime)]
fn dictation_completed_scrubber_keeps_only_closed_properties() {
    let _guard = CONSENT_TEST_LOCK.lock();
    let generation = {
        let mut state = RUNTIME.write();
        state.enabled = true;
        state.generation
    };
    let mut event = event_with_generation("dictation_completed", generation);
    insert_event_properties(&mut event, build_dictation_completed(dictation_facts()));
    let scrubbed = scrub_event(event).expect("closed dictation event accepted");
    assert_eq!(scrubbed.properties()["outcome"], Value::from("delivered"));
    assert!(!scrubbed
        .properties()
        .contains_key(INTERNAL_GENERATION_PROPERTY));
}
