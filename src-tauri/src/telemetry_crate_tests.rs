use super::*;

#[test]
fn crash_file_has_only_relative_location_and_time() {
    let record = local_panic_record(
        Some(("/Users/private/project/src-tauri/src/commands/audio.rs", 42)),
        "2026-10-03T00:00:00Z",
    );
    assert_eq!(
        record,
        "Panic at src/commands/audio.rs:42\nTime: 2026-10-03T00:00:00Z\n"
    );
    assert!(!record.contains("/Users/"));
    assert!(!record.contains("Full info"));
    assert_eq!(
        local_panic_record(Some(("/private/dependency.rs", 1)), "time"),
        "Panic at unknown\nTime: time\n"
    );
}

#[test]
fn crate_location_and_stack_frames_preserve_cloud_stt_workspace_crate() {
    assert_eq!(
        crate_location(
            "/Users/alice/voicetypr/src-tauri/crates/voicetypr-cloud-stt/src/deepgram.rs"
        ),
        Some("crates/voicetypr-cloud-stt/src/deepgram.rs".to_string())
    );
    assert_eq!(
        crate_location("crates\\voicetypr-cloud-stt\\src\\soniox\\transcribe.rs"),
        Some("crates/voicetypr-cloud-stt/src/soniox/transcribe.rs".to_string())
    );
    assert_eq!(
        local_panic_record(
            Some((
                "/Users/private/voicetypr/src-tauri/crates/voicetypr-cloud-stt/src/ws_session.rs",
                88,
            )),
            "2026-12-26T00:00:00Z",
        ),
        "Panic at crates/voicetypr-cloud-stt/src/ws_session.rs:88\nTime: 2026-12-26T00:00:00Z\n"
    );

    let mut event = Event::new("$exception".into(), uuid::Uuid::new_v4().to_string());
    event
        .insert_prop(
            "$exception_list",
            json!([{
                "type": "panic",
                "value": "private payload",
                "stacktrace": {
                    "frames": [{
                        "function": "voicetypr_cloud_stt::soniox::transcribe::flow",
                        "filename": "/Users/alice/build/src-tauri/crates/voicetypr-cloud-stt/src/soniox/transcribe.rs",
                        "lineno": 77,
                        "colno": 5
                    }]
                }
            }]),
        )
        .unwrap();
    let clean = rebuild_exception(
        &event,
        "panic",
        true,
        uuid::Uuid::new_v4().to_string(),
        None,
    );
    let frame = &clean.properties()["$exception_list"][0]["stacktrace"]["frames"][0];
    assert_eq!(
        frame["function"],
        "voicetypr_cloud_stt::soniox::transcribe::flow"
    );
    assert_eq!(
        frame["filename"],
        "crates/voicetypr-cloud-stt/src/soniox/transcribe.rs"
    );
    assert_eq!(frame["in_app"], true);
}
