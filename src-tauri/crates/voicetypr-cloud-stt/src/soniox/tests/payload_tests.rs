use super::super::transcribe::{build_create_payload, parse_soniox_token};
use crate::{SonioxContext, SonioxContextField};

#[test]
fn create_payload_includes_language_and_structured_context() {
    let payload = build_create_payload(
        "stt-async-v6",
        "file_123",
        &[" en ".to_string()],
        Some(SonioxContext {
            general: vec![SonioxContextField {
                key: "domain".to_string(),
                value: "Software".to_string(),
            }],
            terms: vec!["Voicetypr".to_string(), "Tauri".to_string()],
            text: Some(
                "Spoken forms map to canonical spellings: voice typer -> Voicetypr.".to_string(),
            ),
        }),
        false,
    );

    assert_eq!(payload["model"].as_str(), Some("stt-async-v6"));
    assert_eq!(payload["file_id"].as_str(), Some("file_123"));
    assert_eq!(
        payload["language_hints"].as_array().unwrap()[0].as_str(),
        Some("en")
    );
    assert_eq!(
        payload["context"]["terms"].as_array().unwrap()[0].as_str(),
        Some("Voicetypr")
    );
    assert_eq!(
        payload["context"]["text"].as_str(),
        Some("Spoken forms map to canonical spellings: voice typer -> Voicetypr.")
    );
}

#[test]
fn create_payload_omits_empty_optional_fields() {
    let payload = build_create_payload(
        "stt-async-v6",
        "file_123",
        &[" ".to_string()],
        Some(SonioxContext {
            general: Vec::new(),
            terms: Vec::new(),
            text: None,
        }),
        false,
    );

    assert_eq!(payload["model"].as_str(), Some("stt-async-v6"));
    assert!(payload.get("language_hints").is_none());
    assert!(payload.get("context").is_none());
}

#[test]
fn build_create_payload_diarize_flag_sets_field() {
    let payload = build_create_payload("stt-async-v6", "fid", &[], None, true);
    assert_eq!(payload["enable_speaker_diarization"].as_bool(), Some(true));
    let payload_no_diarize = build_create_payload("stt-async-v6", "fid", &[], None, false);
    assert!(payload_no_diarize
        .get("enable_speaker_diarization")
        .is_none());
}

#[test]
fn create_payload_uses_selected_model() {
    let payload = build_create_payload("custom-model", "fid", &[], None, false);
    assert_eq!(payload["model"].as_str(), Some("custom-model"));
}

#[test]
fn language_hints_keep_primary_first_and_strip_region_tags() {
    let spoken = [
        "en".to_string(),
        "zh-CN".to_string(),
        "pt_BR".to_string(),
        "auto".to_string(),
        "xx".to_string(),
        "fr".to_string(),
    ];
    assert_eq!(
        crate::soniox::language_hints(Some("de"), &spoken),
        ["de", "en", "zh", "pt", "fr"]
    );
    assert_eq!(
        crate::soniox::language_hints(Some("auto"), &spoken),
        ["en", "zh", "pt", "fr"]
    );
    assert_eq!(
        crate::soniox::language_hints(None, &spoken),
        ["en", "zh", "pt", "fr"]
    );
}

#[test]
fn create_payload_includes_all_supported_language_hints_deduped() {
    let payload = build_create_payload(
        "stt-async-v6",
        "fid",
        &[
            "EN".to_string(),
            "bn".to_string(),
            "auto".to_string(),
            "en-US".to_string(),
            "bn".to_string(),
            "xx".to_string(),
        ],
        None,
        false,
    );
    assert_eq!(payload["language_hints"], serde_json::json!(["en", "bn"]));
}
#[test]
fn parse_soniox_token_with_speaker_produces_speaker_id() {
    let t = serde_json::json!({
        "text": "Hello",
        "start_ms": 0,
        "end_ms": 500,
        "speaker": 0
    });
    let word = parse_soniox_token(&t).unwrap();
    assert_eq!(word.text, "Hello");
    assert_eq!(word.start_ms, Some(0));
    assert_eq!(word.end_ms, Some(500));
    assert_eq!(word.speaker_id, Some("Speaker 0".to_string()));
    assert!(word.confidence.is_none());
}

#[test]
fn parse_soniox_token_without_speaker_gives_none_speaker_id() {
    let t = serde_json::json!({
        "text": "world",
        "start_ms": 600,
        "end_ms": 900
    });
    let word = parse_soniox_token(&t).unwrap();
    assert_eq!(word.text, "world");
    assert_eq!(word.speaker_id, None);
}

#[test]
fn parse_soniox_token_string_speaker_is_prefixed() {
    let t = serde_json::json!({
        "text": "yes",
        "start_ms": 100,
        "end_ms": 200,
        "speaker": "A"
    });
    let word = parse_soniox_token(&t).unwrap();
    assert_eq!(word.speaker_id, Some("Speaker A".to_string()));
}

#[test]
fn parse_soniox_token_missing_text_returns_none() {
    let t = serde_json::json!({ "start_ms": 0, "end_ms": 100 });
    assert!(parse_soniox_token(&t).is_none());
}
