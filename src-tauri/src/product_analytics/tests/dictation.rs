use super::*;

#[test]
fn terminal_title_never_enters_history_debug_or_analytics() {
    let hint = crate::writing::ContextHint {
        app_name: Some("Terminal".into()),
        window_title: Some("ssh canary.host ~/canary/path --canary-arg".into()),
        polish_destination: Some(crate::writing::PolishDestination::AgentPrompt),
        ..Default::default()
    };
    let mut facts = dictation_facts();
    facts.app_category = crate::writing::classify(&hint);
    let mut event = Event::new("dictation_completed", "install-id");
    insert_event_properties(&mut event, build_dictation_completed(facts));
    let history = serde_json::to_string(&hint).unwrap();
    assert!(history.contains("agent_prompt"));
    for value in [
        history,
        format!("{hint:?}"),
        serde_json::to_string(event.properties()).unwrap(),
    ] {
        assert!(!value.contains("canary"));
    }
    assert_eq!(event.properties()["app_category"], "terminal");
}

#[test]
#[serial_test::serial(analytics_runtime)]
fn dictation_completed_exact_property_set_and_rounding() {
    let event = dictation_event();
    let mut keys: Vec<&str> = event.properties().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "app_category",
            "delivery_outcome",
            "engine",
            "landing_to_posted_ms",
            "live_preview",
            "model",
            "outcome",
            "paste",
            "polish",
            "post_roll_interrupted",
            "post_roll_speech_detected",
            "recording_ms",
            "start_to_first_audio_ms",
            "stop_to_posted_ms",
            "stop_to_text_ms",
            "text_to_landing_ms",
            "transport",
            "words_bucket",
        ]
    );
    assert_eq!(event.properties()["recording_ms"], Value::from(1_230));
    assert_eq!(event.properties()["words_bucket"], Value::from("6_20"));
    assert_eq!(
        event.properties()["delivery_outcome"],
        Value::from("pasted")
    );
    assert!(validated_dynamic_properties(&event).is_some());
    let mut no_first_audio = dictation_facts();
    no_first_audio.start_to_first_audio_ms = None;
    no_first_audio.recording_ms = u64::MAX;
    no_first_audio.stop_to_text_ms = u64::MAX;
    no_first_audio.text_to_landing_ms = Some(u64::MAX);
    no_first_audio.landing_to_posted_ms = Some(u64::MAX);
    no_first_audio.stop_to_posted_ms = Some(u64::MAX);
    let mut event = Event::new("dictation_completed".to_string(), "install-id".to_string());
    insert_event_properties(&mut event, build_dictation_completed(no_first_audio));
    assert!(!event.properties().contains_key("start_to_first_audio_ms"));
    assert_eq!(event.properties()["recording_ms"], Value::from(600_000));
    assert_eq!(event.properties()["stop_to_text_ms"], Value::from(600_000));
    assert_eq!(
        event.properties()["text_to_landing_ms"],
        Value::from(600_000)
    );
    assert_eq!(
        event.properties()["landing_to_posted_ms"],
        Value::from(600_000)
    );
    assert_eq!(
        event.properties()["stop_to_posted_ms"],
        Value::from(600_000)
    );
}

#[test]
#[serial_test::serial(analytics_runtime)]
fn dictation_completed_builder_covers_outcomes_and_privacy() {
    for outcome in [
        DictationOutcome::Delivered,
        DictationOutcome::NoSpeech,
        DictationOutcome::Empty,
        DictationOutcome::Failed,
        DictationOutcome::Cancelled,
    ] {
        let mut facts = dictation_facts();
        facts.outcome = outcome;
        facts.model = "private/custom/model".to_string();
        let mut event = Event::new("dictation_completed".to_string(), "install-id".to_string());
        insert_event_properties(&mut event, build_dictation_completed(facts));
        assert_eq!(event.properties()["outcome"], Value::from(outcome.as_str()));
        assert_eq!(event.properties()["model"], Value::from("other"));
        assert!(validated_dynamic_properties(&event).is_some());
    }
    for (saved, reported) in [
        (" cohere-transcribe-2.0-nano ", "cohere-transcribe-2.0-nano"),
        ("cohere-transcribe-03-2026", "cohere-transcribe-2.0"),
    ] {
        let mut facts = dictation_facts();
        facts.model = saved.to_string();
        let mut event = Event::new("dictation_completed".to_string(), "install-id".to_string());
        insert_event_properties(&mut event, build_dictation_completed(facts));
        assert_eq!(event.properties()["model"], Value::from(reported));
        assert!(validated_dynamic_properties(&event).is_some());
    }
    assert_eq!(words_bucket(0), "0");
    assert_eq!(words_bucket(5), "1_5");
    assert_eq!(words_bucket(20), "6_20");
    assert_eq!(words_bucket(60), "21_60");
    assert_eq!(words_bucket(200), "61_200");
    assert_eq!(words_bucket(201), "gt_200");
}

#[test]
#[serial_test::serial(analytics_runtime)]
fn dictation_completed_payload_has_no_private_content_fields() {
    const FORBIDDEN_KEYS: &[&str] = &[
        "transcript",
        "text",
        "raw_text",
        "final_text",
        "audio",
        "audio_path",
        "clipboard",
        "clipboard_content",
        "app_name",
        "bundle_id",
        "window_title",
        "url",
        "host",
        "domain",
        "site",
        "argv",
        "command_line",
        "file_path",
        "path",
        "key",
        "api_key",
        "prompt",
    ];
    let event = dictation_event();
    for forbidden in FORBIDDEN_KEYS.iter().copied() {
        assert!(
            !event.properties().contains_key(forbidden),
            "payload contains forbidden key {forbidden}"
        );
    }
    let serialized = serde_json::to_value(event.properties()).unwrap();
    for key in serialized.as_object().unwrap().keys() {
        assert!(
            !FORBIDDEN_KEYS.contains(&key.as_str()),
            "serialized payload contains forbidden key {key}"
        );
    }
    for delivery_outcome in [
        DeliveryOutcome::Pasted,
        DeliveryOutcome::Copied,
        DeliveryOutcome::Held,
        DeliveryOutcome::Discarded,
        DeliveryOutcome::Cancelled,
        DeliveryOutcome::Failed,
        DeliveryOutcome::NotAttempted,
    ] {
        let mut facts = dictation_facts();
        facts.delivery_outcome = delivery_outcome;
        facts.model = "/Users/private/secret-model".to_string();
        let mut event = Event::new("dictation_completed".to_string(), "install-id".to_string());
        insert_event_properties(&mut event, build_dictation_completed(facts));
        assert_eq!(event.properties()["model"], Value::from("other"));
        assert_eq!(
            event.properties()["delivery_outcome"],
            Value::from(delivery_outcome.as_str())
        );
        assert!(validated_dynamic_properties(&event).is_some());
    }
}

#[test]
#[serial_test::serial(analytics_runtime)]
fn dictation_completed_validator_drops_bad_values_and_extra_keys() {
    for (key, wrong_type) in [
        ("outcome", serde_json::json!(true)),
        ("engine", serde_json::json!(true)),
        ("model", serde_json::json!(true)),
        ("transport", serde_json::json!(true)),
        ("live_preview", serde_json::json!("true")),
        ("recording_ms", serde_json::json!("1230")),
        ("start_to_first_audio_ms", serde_json::json!("120")),
        ("stop_to_text_ms", serde_json::json!("830")),
        ("post_roll_speech_detected", serde_json::json!("false")),
        ("post_roll_interrupted", serde_json::json!("false")),
        ("words_bucket", serde_json::json!(true)),
        ("polish", serde_json::json!(true)),
        ("paste", serde_json::json!(true)),
        ("delivery_outcome", serde_json::json!(true)),
        ("app_category", serde_json::json!(true)),
    ] {
        let mut missing = dictation_event();
        missing.remove_prop(key);
        if key == "start_to_first_audio_ms" {
            assert!(validated_dynamic_properties(&missing).is_some());
        } else {
            assert!(
                validated_dynamic_properties(&missing).is_none(),
                "accepted missing {key}"
            );
        }
        for value in [serde_json::Value::Null, wrong_type] {
            let mut event = dictation_event();
            event.insert_prop(key, value).unwrap();
            assert!(
                validated_dynamic_properties(&event).is_none(),
                "accepted invalid {key}"
            );
        }
    }
    let bad_values = [
        ("outcome", serde_json::json!("private")),
        ("engine", serde_json::json!("private")),
        ("model", serde_json::json!("private")),
        ("transport", serde_json::json!("private")),
        ("live_preview", serde_json::json!("true")),
        ("recording_ms", serde_json::json!(600_001)),
        ("start_to_first_audio_ms", serde_json::json!(10_001)),
        ("stop_to_text_ms", serde_json::json!(600_001)),
        ("text_to_landing_ms", serde_json::json!(600_001)),
        ("landing_to_posted_ms", serde_json::json!(600_001)),
        ("stop_to_posted_ms", serde_json::json!(600_001)),
        ("post_roll_speech_detected", serde_json::json!(1)),
        ("post_roll_interrupted", serde_json::json!(1)),
        ("words_bucket", serde_json::json!("private")),
        ("polish", serde_json::json!("private")),
        ("paste", serde_json::json!("private")),
        ("delivery_outcome", serde_json::json!("private")),
        ("app_category", serde_json::json!("private")),
    ];
    for (key, value) in bad_values {
        let mut event = dictation_event();
        event.insert_prop(key, value).unwrap();
        assert!(
            validated_dynamic_properties(&event).is_none(),
            "accepted {key}"
        );
    }
    for (key, value) in [
        ("recording_ms", serde_json::json!(-1)),
        ("recording_ms", serde_json::json!(1.5)),
        ("recording_ms", serde_json::json!(11)),
        ("start_to_first_audio_ms", serde_json::json!(-1)),
        ("stop_to_text_ms", serde_json::json!(1.5)),
        ("text_to_landing_ms", serde_json::json!(1.5)),
        ("landing_to_posted_ms", serde_json::json!(-1)),
        ("stop_to_posted_ms", serde_json::json!(1.5)),
    ] {
        let mut event = dictation_event();
        event.insert_prop(key, value).unwrap();
        assert!(
            validated_dynamic_properties(&event).is_none(),
            "accepted {key}"
        );
    }
    let mut event = dictation_event();
    for key in [
        "text_to_landing_ms",
        "landing_to_posted_ms",
        "stop_to_posted_ms",
    ] {
        event.remove_prop(key);
    }
    assert!(validated_dynamic_properties(&event).is_some());
    let mut event = dictation_event();
    event.remove_prop("landing_to_posted_ms");
    event.remove_prop("stop_to_posted_ms");
    assert!(validated_dynamic_properties(&event).is_some());
    for key in [
        "text_to_landing_ms",
        "landing_to_posted_ms",
        "stop_to_posted_ms",
    ] {
        let mut event = dictation_event();
        event.remove_prop(key);
        assert!(
            validated_dynamic_properties(&event).is_none(),
            "accepted incomplete posted-stage chain without {key}"
        );
    }
    let mut event = dictation_event();
    event.insert_prop("stop_to_posted_ms", 829).unwrap();
    assert!(validated_dynamic_properties(&event).is_none());

    let mut event = dictation_event();
    event.insert_prop("parakeet_cold_load_ms", 1_840).unwrap();
    event
        .insert_prop("parakeet_cold_load_after_whisper", true)
        .unwrap();
    let safe = validated_dynamic_properties(&event).expect("a cold load is accepted");
    assert!(safe.contains(&("parakeet_cold_load_ms", Value::from(1_840))));
    assert!(safe.contains(&("parakeet_cold_load_after_whisper", Value::Bool(true))));
    for (key, value) in [
        ("parakeet_cold_load_ms", serde_json::json!(120_001)),
        ("parakeet_cold_load_ms", serde_json::json!(1.5)),
        ("parakeet_cold_load_after_whisper", serde_json::json!("yes")),
    ] {
        let mut bad = event.clone();
        bad.insert_prop(key, value).unwrap();
        assert!(
            validated_dynamic_properties(&bad).is_none(),
            "accepted {key}"
        );
    }
    let mut alone = dictation_event();
    alone.insert_prop("parakeet_cold_load_ms", 1_840).unwrap();
    assert!(validated_dynamic_properties(&alone).is_none());
    let mut flag_alone = dictation_event();
    flag_alone
        .insert_prop("parakeet_cold_load_after_whisper", true)
        .unwrap();
    assert!(validated_dynamic_properties(&flag_alone).is_none());
    let mut event = dictation_event();
    event.insert_prop("transcript", "private").unwrap();
    assert!(validated_dynamic_properties(&event).is_none());
    let mut event = dictation_event();
    event.remove_prop("outcome");
    assert!(validated_dynamic_properties(&event).is_none());
}
