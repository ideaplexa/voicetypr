use super::*;
use serde_json::json;
use std::ptr;
use voicetypr_core::languages::SUPPORTED_LANGUAGES;
use voicetypr_core::remote_protocol::{
    host_license_refusal_message, AUTH_HEADER, CONTEXT_HEADER, DELIVERY_HEADER,
    DELIVERY_PASTE_AT_CURSOR, DELIVERY_RETURN_TEXT, HOST_LICENSE_REQUIRED, HOST_LICENSE_UNVERIFIED,
    REMOTE_PROTOCOL_VERSION, SPEECH_LANGUAGE_HEADER, TRANSCRIPTION_TASK_HEADER,
};

type JsonEntry = extern "C" fn(*const c_char) -> *mut c_char;

const JSON_ENTRY_POINTS: [(&str, JsonEntry); 8] = [
    ("run_deterministic", voicetypr_core_run_deterministic),
    ("extract_corrections", voicetypr_core_extract_corrections),
    ("parse_remote_status", voicetypr_core_parse_remote_status),
    (
        "parse_remote_transcribe",
        voicetypr_core_parse_remote_transcribe,
    ),
    ("sync_validate_record", voicetypr_core_sync_validate_record),
    ("sync_merge_batch", voicetypr_core_sync_merge_batch),
    ("sync_entity_id", voicetypr_core_sync_entity_id),
    ("sync_hlc_advance", voicetypr_core_sync_hlc_advance),
];

fn call_raw(ptr: *mut c_char) -> String {
    assert!(!ptr.is_null(), "FFI returned a null pointer");
    // SAFETY: non-null pointer returned by this library.
    let raw = unsafe { CStr::from_ptr(ptr) }
        .to_str()
        .expect("FFI output must be UTF-8")
        .to_owned();
    unsafe { voicetypr_core_string_free(ptr) };
    raw
}

fn call_json(ptr: *mut c_char) -> Value {
    serde_json::from_str(&call_raw(ptr)).expect("FFI output must be JSON")
}

fn call_str(input: &str, entry: JsonEntry) -> Value {
    let input = CString::new(input).expect("test input has no NUL");
    call_json(entry(input.as_ptr()))
}

fn call_value(input: Value, entry: JsonEntry) -> Value {
    call_str(&input.to_string(), entry)
}

fn assert_ok_data(reply: &Value, expected: &Value) {
    assert_eq!(reply["ok"], true, "unexpected error reply: {reply}");
    assert_eq!(&reply["data"], expected);
}

fn assert_error(reply: &Value, code: &str) {
    assert_eq!(reply, &json!({ "ok": false, "error": code }));
}

#[test]
fn abi_version_matches_constant_and_header() {
    assert_eq!(VOICETYPR_CORE_ABI_VERSION, 1);
    assert_eq!(voicetypr_core_abi_version(), VOICETYPR_CORE_ABI_VERSION);
    let header = include_str!("../include/voicetypr_core.h");
    assert!(header.contains("#define VOICETYPR_CORE_ABI_VERSION 1u"));
}

#[test]
fn run_deterministic_voice_command() {
    let reply = call_value(
        json!({
            "raw_text": "New line.",
            "voice_commands": true,
        }),
        voicetypr_core_run_deterministic,
    );

    assert_eq!(reply["ok"], true);
    let data = &reply["data"];
    assert_eq!(data["final_text"], "");
    assert_eq!(data["voice_command"], "new_line");
    assert_eq!(data["should_skip_polish"], true);
    assert_eq!(data["operations"], json!([]));
}

#[test]
fn run_deterministic_snippet() {
    let body = "  Me@Example.com  ";
    let reply = call_value(
        json!({
            "raw_text": "my email",
            "transcript_language": "en",
            "snippets": [{
                "trigger": "my email",
                "body": body,
                "preserve_literal": true,
            }],
        }),
        voicetypr_core_run_deterministic,
    );

    assert_eq!(reply["ok"], true);
    let data = &reply["data"];
    assert_eq!(data["final_text"], body);
    assert_eq!(data["matched_snippet"], true);
    assert_eq!(data["operations"][0]["kind"], "snippet");
}

#[test]
fn run_deterministic_spoken_punctuation_replacement_and_format() {
    let reply = call_value(
        json!({
            "raw_text": "hello comma teh world",
            "transcript_language": "en",
            "spoken_punctuation": true,
            "format_text": true,
            "remove_fillers": true,
            "remove_stutters": true,
            "auto_paragraphs": false,
            "replacements": [{
                "from": "teh",
                "to": "the",
                "enabled": true,
            }],
        }),
        voicetypr_core_run_deterministic,
    );

    assert_eq!(reply["ok"], true);
    let data = &reply["data"];
    assert_eq!(data["final_text"], "Hello, the world");
    let kinds: Vec<&str> = data["operations"]
        .as_array()
        .expect("operations array")
        .iter()
        .map(|operation| operation["kind"].as_str().expect("operation kind"))
        .collect();
    assert_eq!(kinds, ["voice_command", "replacement", "format_transcript"]);
}

#[test]
fn run_deterministic_indic_output_and_warning() {
    let native = call_value(
        json!({
            "raw_text": "মোট 7.",
            "transcript_language": "bn",
            "indic_settings": {
                "bn": { "punctuation": "native", "numerals": "native" }
            },
            "format_text": true,
        }),
        voicetypr_core_run_deterministic,
    );
    assert_eq!(native["ok"], true);
    assert_eq!(native["data"]["final_text"], "মোট ৭।");
    assert_eq!(native["data"]["warnings"], json!([]));

    let romanized = call_value(
        json!({
            "raw_text": "মোট ৭।",
            "transcript_language": "bn",
            "indic_settings": {
                "bn": { "script": "romanized" }
            },
            "format_text": false,
        }),
        voicetypr_core_run_deterministic,
    );
    assert_eq!(romanized["ok"], true);
    assert_eq!(romanized["data"]["final_text"], "মোট ৭।");
    let warnings = romanized["data"]["warnings"]
        .as_array()
        .expect("warnings array");
    assert!(warnings
        .iter()
        .any(|warning| warning["code"] == "indic_script_unavailable"));
}

#[test]
fn run_deterministic_skip_decision() {
    let clean = call_value(
        json!({
            "raw_text": "Ready.",
            "transcript_language": "en",
            "preset": "CleanDictation",
            "polish_enabled": true,
            "format_text": false,
        }),
        voicetypr_core_run_deterministic,
    );
    assert_eq!(clean["ok"], true);
    assert_eq!(clean["data"]["should_skip_polish"], true);
    assert!(clean["data"].get("skip_blocker").is_none());

    let filler = call_value(
        json!({
            "raw_text": "Um, hello.",
            "transcript_language": "en",
            "preset": "CleanDictation",
            "polish_enabled": true,
            "format_text": true,
            "remove_fillers": true,
        }),
        voicetypr_core_run_deterministic,
    );
    assert_eq!(filler["ok"], true);
    assert_eq!(filler["data"]["final_text"], "Hello.");
    assert_eq!(filler["data"]["should_skip_polish"], false);
    assert_eq!(filler["data"]["skip_blocker"], "filler_or_hedge_word");
}

#[test]
fn extract_corrections_learns_names_only() {
    let reply = call_value(
        json!({
            "before": "I pushed the fix to voice typer and asked cloud code to review it.",
            "after": "I pushed the fix to Voicetypr and asked Claude Code to review it.",
        }),
        voicetypr_core_extract_corrections,
    );
    assert_ok_data(
        &reply,
        &json!([
            { "heard": "voice typer", "word": "Voicetypr" },
            { "heard": "cloud code", "word": "Claude Code" },
        ]),
    );

    let unchanged = call_value(
        json!({ "before": "same text", "after": "same text" }),
        voicetypr_core_extract_corrections,
    );
    assert_ok_data(&unchanged, &json!([]));
}

#[test]
fn parse_remote_status_flattens_capabilities() {
    let reply = call_value(
        json!({
            "status": "ok",
            "version": "2.1.0",
            "model": "base.en",
            "name": "desk",
            "machine_id": "machine-1",
            "protocol_version": 3,
            "engine": "whisper",
            "tls_fingerprint": "sha256:abcdef",
            "capabilities": {
                "supports_streaming": true,
                "supports_paste_at_cursor": true,
                "max_context_bytes": 900,
            },
        }),
        voicetypr_core_parse_remote_status,
    );
    assert_ok_data(
        &reply,
        &json!({
            "supports_streaming": true,
            "supports_paste_at_cursor": true,
            "protocol_version": 3,
            "engine": "whisper",
            "model": "base.en",
            "machine_id": "machine-1",
            "tls_fingerprint": "sha256:abcdef",
        }),
    );
}

#[test]
fn parse_remote_status_defaults_legacy_capabilities() {
    let reply = call_value(
        json!({
            "status": "ok",
            "version": "1.2.3",
            "model": "tiny",
            "name": "legacy",
            "machine_id": "m1",
        }),
        voicetypr_core_parse_remote_status,
    );
    assert_eq!(reply["ok"], true);
    let data = &reply["data"];
    assert_eq!(data["supports_streaming"], false);
    assert_eq!(data["supports_paste_at_cursor"], false);
    assert_eq!(data["protocol_version"], 0);
    assert_eq!(data["model"], "tiny");
    assert_eq!(data["machine_id"], "m1");
    assert!(data["engine"].is_null());
    assert!(data["tls_fingerprint"].is_null());
}

#[test]
fn parse_remote_transcribe_with_and_without_delivered() {
    let without = call_value(
        json!({
            "text": "hello",
            "duration_ms": 42,
            "model": "base.en",
        }),
        voicetypr_core_parse_remote_transcribe,
    );
    assert_eq!(without["ok"], true);
    assert_eq!(without["data"]["text"], "hello");
    assert_eq!(without["data"]["duration_ms"], 42);
    assert_eq!(without["data"]["model"], "base.en");
    assert!(without["data"].get("transcript_language").is_none());
    assert!(without["data"].get("delivered").is_none());

    let delivered = call_value(
        json!({
            "text": "hello",
            "duration_ms": 42,
            "model": "base.en",
            "transcript_language": "en",
            "delivered": true,
        }),
        voicetypr_core_parse_remote_transcribe,
    );
    assert_eq!(delivered["ok"], true);
    assert_eq!(delivered["data"]["transcript_language"], "en");
    assert_eq!(delivered["data"]["delivered"], true);

    let not_delivered = call_value(
        json!({
            "text": "hello",
            "duration_ms": 0,
            "model": "base.en",
            "delivered": false,
        }),
        voicetypr_core_parse_remote_transcribe,
    );
    assert_eq!(not_delivered["ok"], true);
    assert_eq!(not_delivered["data"]["delivered"], false);
}

#[test]
fn remote_protocol_constants_match_core() {
    let reply = call_json(voicetypr_core_remote_protocol_constants());
    assert_eq!(reply["ok"], true);
    let data = &reply["data"];
    assert_eq!(data["protocol_version"], u64::from(REMOTE_PROTOCOL_VERSION));
    assert_eq!(data["headers"]["auth"], AUTH_HEADER);
    assert_eq!(data["headers"]["context"], CONTEXT_HEADER);
    assert_eq!(data["headers"]["delivery"], DELIVERY_HEADER);
    assert_eq!(data["headers"]["speech_language"], SPEECH_LANGUAGE_HEADER);
    assert_eq!(
        data["headers"]["transcription_task"],
        TRANSCRIPTION_TASK_HEADER
    );
    assert_eq!(data["delivery"]["return_text"], DELIVERY_RETURN_TEXT);
    assert_eq!(
        data["delivery"]["paste_at_cursor"],
        DELIVERY_PASTE_AT_CURSOR
    );
    assert_eq!(
        data["license_refusal_codes"]["required"],
        HOST_LICENSE_REQUIRED
    );
    assert_eq!(
        data["license_refusal_codes"]["unverified"],
        HOST_LICENSE_UNVERIFIED
    );
    assert_eq!(
        data["license_refusal_messages"]["required"],
        host_license_refusal_message(HOST_LICENSE_REQUIRED).unwrap_or("")
    );
    assert_eq!(
        data["license_refusal_messages"]["unverified"],
        host_license_refusal_message(HOST_LICENSE_UNVERIFIED).unwrap_or("")
    );
}

#[test]
fn supported_languages_matches_core_table_sorted_by_code() {
    let reply = call_json(voicetypr_core_supported_languages());
    assert_eq!(reply["ok"], true);
    let rows = reply["data"].as_array().expect("language array");
    assert_eq!(rows.len(), SUPPORTED_LANGUAGES.len());

    let codes: Vec<&str> = rows
        .iter()
        .map(|row| row["code"].as_str().expect("language code"))
        .collect();
    let mut sorted = codes.clone();
    sorted.sort_unstable();
    assert_eq!(codes, sorted);
    assert!(codes.contains(&"en"));
    assert!(codes.contains(&"bn"));
    assert!(codes.contains(&"hi"));

    for row in rows {
        let code = row["code"].as_str().expect("language code");
        let language = SUPPORTED_LANGUAGES.get(code).expect("known core code");
        assert_eq!(row["name"], language.name);
    }
    let english = rows
        .iter()
        .find(|row| row["code"] == "en")
        .expect("English row");
    assert_eq!(english["name"], "English");
}

#[test]
fn null_input_returns_clean_error_for_every_entry_point() {
    for (name, entry) in JSON_ENTRY_POINTS {
        let reply = call_json(entry(ptr::null()));
        assert_eq!(
            reply,
            json!({ "ok": false, "error": "null_input" }),
            "{name}"
        );
    }
}

#[test]
fn invalid_utf8_returns_clean_error_for_every_entry_point() {
    let invalid = CString::new(vec![b'{', 0xff, 0xfe, b'}']).expect("no NUL in test bytes");
    for (name, entry) in JSON_ENTRY_POINTS {
        let reply = call_json(entry(invalid.as_ptr()));
        assert_eq!(
            reply,
            json!({ "ok": false, "error": "invalid_utf8" }),
            "{name}"
        );
    }
}

#[test]
fn malformed_and_empty_json_return_clean_error_for_every_entry_point() {
    for (name, entry) in JSON_ENTRY_POINTS {
        for input in ["{not json", "", "   ", "{"] {
            let reply = call_str(input, entry);
            assert_eq!(
                reply,
                json!({ "ok": false, "error": "invalid_json" }),
                "{name} with {input:?}"
            );
        }
    }

    let bad_deterministic = call_value(json!({ "raw_text": 5 }), voicetypr_core_run_deterministic);
    assert_error(&bad_deterministic, "invalid_json");

    let bad_schema = call_value(
        json!({ "before": 1, "after": "x" }),
        voicetypr_core_extract_corrections,
    );
    assert_error(&bad_schema, "invalid_json");

    let missing_status_fields = call_value(
        json!({ "status": "ok" }),
        voicetypr_core_parse_remote_status,
    );
    assert_error(&missing_status_fields, "invalid_json");

    let missing_text = call_value(
        json!({ "duration_ms": 1, "model": "base.en" }),
        voicetypr_core_parse_remote_transcribe,
    );
    assert_error(&missing_text, "invalid_json");
}

#[test]
fn string_free_accepts_null() {
    unsafe { voicetypr_core_string_free(ptr::null_mut()) };
}

#[test]
fn interior_nul_guard_returns_owned_error_envelope() {
    let ptr = into_c_string("bad\0json".to_string());
    assert!(!ptr.is_null());
    let reply = call_json(ptr);
    assert_eq!(reply, json!({ "ok": false, "error": "internal_error" }));
}

#[test]
fn panic_boundary_returns_fixed_code_without_panic_message() {
    let raw = call_raw(ffi_value(|| panic!("synthetic panic detail")));
    assert!(!raw.contains("synthetic panic detail"));
    let reply: Value = serde_json::from_str(&raw).expect("valid error envelope");
    assert_eq!(reply, json!({ "ok": false, "error": "internal_panic" }));
}

#[test]
fn c_header_declares_every_exported_c_symbol() {
    let source = concat!(include_str!("lib.rs"), include_str!("sync.rs"));
    let marker = "extern \"C\" fn ";
    let mut exported: Vec<String> = Vec::new();
    let mut rest = source;
    while let Some(index) = rest.find(marker) {
        let after = &rest[index + marker.len()..];
        let name: String = after
            .chars()
            .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
            .collect();
        if name.starts_with("voicetypr_core_") {
            exported.push(name);
        }
        rest = after;
    }
    exported.sort();
    exported.dedup();
    assert_eq!(exported.len(), 12, "unexpected export list: {exported:?}");

    let header = include_str!("../include/voicetypr_core.h");
    let mut declared: Vec<String> = Vec::new();
    for line in header.lines() {
        let line = line.trim();
        if line.starts_with('*')
            || line.starts_with("//")
            || line.starts_with("/*")
            || line.starts_with('#')
            || !line.ends_with(';')
            || !line.contains('(')
        {
            continue;
        }
        let before_paren = line.split('(').next().unwrap_or_default();
        if let Some(name) = before_paren
            .split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
            .rfind(|token| token.starts_with("voicetypr_core_"))
        {
            declared.push(name.to_string());
        }
    }
    declared.sort();
    declared.dedup();
    assert_eq!(declared, exported, "header and Rust exports must match");
}

fn stamp(wall_ms: u64, counter: u32, device: &str) -> Value {
    json!({ "wall_ms": wall_ms, "counter": counter, "device_id": device })
}

fn snippet_record(id: &str, wall_ms: u64, device: &str, body: Option<&str>) -> Value {
    let mut record = json!({
        "schema_version": 2,
        "kind": "snippet",
        "id": id,
        "hlc": stamp(wall_ms, 0, device),
        "tombstone": body.is_none(),
    });
    if let Some(body) = body {
        record["payload"] = json!({ "body": body });
    }
    record
}

fn merge_reply(local: Value, incoming: Value) -> Value {
    let reply = call_value(
        json!({ "local": local, "incoming": incoming }),
        voicetypr_core_sync_merge_batch,
    );
    assert_eq!(reply["ok"], true, "{reply}");
    reply["data"].clone()
}

#[test]
fn sync_validate_record_rejects_secret_keys_without_echoing_them() {
    let valid = call_value(
        snippet_record("sn_1", 1, "phone", Some("my password is in the vault")),
        voicetypr_core_sync_validate_record,
    );
    assert_ok_data(&valid, &json!({ "valid": true }));

    let mut poisoned = snippet_record("sn_1", 1, "phone", Some("x"));
    poisoned["payload"] = json!({ "a": [{ "openAIApiKey": "sk-canary-value" }] });
    let input = CString::new(poisoned.to_string()).expect("no NUL");
    let raw = call_raw(voicetypr_core_sync_validate_record(input.as_ptr()));
    assert!(!raw.contains("sk-canary-value") && !raw.to_lowercase().contains("apikey"));
    let reply: Value = serde_json::from_str(&raw).expect("JSON envelope");
    assert_ok_data(
        &reply,
        &json!({ "valid": false, "reason": "forbidden_key" }),
    );

    // Unknown envelope fields are checked too.
    let mut envelope = snippet_record("sn_1", 1, "phone", None);
    envelope["client_secret"] = json!("x");
    assert_ok_data(
        &call_value(envelope, voicetypr_core_sync_validate_record),
        &json!({ "valid": false, "reason": "forbidden_key" }),
    );
}

/// Pinned values computed outside this repository's Rust code (FNV-1a-128 over
/// length-prefixed parts), matching the two vectors frozen in the core.
#[test]
fn sync_entity_ids_match_pinned_vectors() {
    let vectors = [
        (
            json!({ "kind": "enabled_pack", "pack_id": "developer" }),
            "ep_4ea42b56248f4c70bb0aaabf920d2834",
        ),
        (
            json!({ "kind": "writing_setting", "field_key": "speech_language" }),
            "ws_eac5e7ed820a0cd6972069919d795ac4",
        ),
        (
            json!({ "kind": "custom_word", "word": { "phrase": "  Zoe\u{308} ", "language": "en-US" } }),
            "cw_2de7dd50e0eff0a1853f50c86bb676c4",
        ),
        (
            json!({ "kind": "replacement_rule", "rule": { "from": " Git Hub", "to": "GitHub", "language": "de-AT" } }),
            "rr_8035aa427ae488417adbeba48b125b8e",
        ),
        (
            json!({ "kind": "snippet", "snippet": { "trigger": "IŞIK", "body": "x", "language": "tr" } }),
            "sn_63dcf478c8d80a86af96cb697f26ed03",
        ),
        (
            json!({ "kind": "app_rule", "rule": { "app_name": "https://www.ChatGPT.com/c/abc", "preset": "Code" } }),
            "ar_f2e5c37222ca7a10cdc82057298b4755",
        ),
        (
            json!({ "kind": "tone_profile", "app_or_domain": "slack-desktop" }),
            "tp_929a9ec36cf666c31ada5814ee0992a0",
        ),
    ];
    for (input, id) in vectors {
        let reply = call_value(input, voicetypr_core_sync_entity_id);
        assert_ok_data(&reply, &json!({ "id": id }));
    }
    assert_error(
        &call_value(json!({ "kind": "nope" }), voicetypr_core_sync_entity_id),
        "invalid_json",
    );
}

#[test]
fn sync_merge_batch_is_commutative_and_keeps_tombstones() {
    let left = json!([
        snippet_record("sn_b", 10, "a", Some("old")),
        snippet_record("sn_a", 30, "a", Some("mine")),
    ]);
    let right = json!([
        snippet_record("sn_b", 20, "b", None),
        snippet_record("sn_a", 5, "b", Some("stale")),
    ]);
    let forward = merge_reply(left.clone(), right.clone());
    let backward = merge_reply(right.clone(), left.clone());
    let expected = json!([
        snippet_record("sn_a", 30, "a", Some("mine")),
        snippet_record("sn_b", 20, "b", None),
    ]);
    assert_eq!(forward["records"], expected);
    assert_eq!(backward["records"], expected);
    assert_eq!(
        forward["applied"],
        json!([{ "kind": "snippet", "id": "sn_b" }])
    );
    assert_eq!(
        forward["unchanged"],
        json!([{ "kind": "snippet", "id": "sn_a" }])
    );

    // Replaying the old copy must not resurrect the deletion.
    let replay = merge_reply(expected.clone(), left);
    assert_eq!(replay["records"], expected);
    assert_eq!(replay["applied"], json!([]));
}

#[test]
fn sync_merge_batch_reports_rejections_from_both_sides() {
    let mut poisoned = snippet_record("sn_bad", 99, "a", Some("x"));
    poisoned["payload"] = json!({ "api_key": "x" });
    let mut saturating = snippet_record("sn_far", 1, "a", Some("x"));
    saturating["hlc"] = stamp(u64::MAX, 0, "a");
    let good = snippet_record("sn_ok", 1, "a", Some("keep"));

    let data = merge_reply(json!([saturating]), json!([poisoned, good.clone()]));
    assert_eq!(data["records"], json!([good]));
    assert_eq!(
        data["rejected"],
        json!([{ "index": 0, "reason": "forbidden_key" }])
    );
    assert_eq!(
        data["local_rejected"],
        json!([{ "index": 0, "reason": "wall_clock_out_of_range" }])
    );
    assert_eq!(data["unchanged"], json!([]));
}

#[test]
fn sync_hlc_advance_ticks_and_receives() {
    let advance = |input: Value| call_value(input, voicetypr_core_sync_hlc_advance);
    // Stalled wall clock: the counter moves instead.
    assert_ok_data(
        &advance(json!({ "local": stamp(100, 0, "a"), "now_ms": 50, "device_id": "a" })),
        &stamp(100, 1, "a"),
    );
    assert_ok_data(
        &advance(json!({
            "local": stamp(100, 3, "a"), "remote": stamp(500, 2, "b"),
            "now_ms": 50, "device_id": "a",
        })),
        &stamp(500, 3, "a"),
    );
    for bad in [
        json!({ "local": stamp(1, 0, "a"), "remote": stamp(u64::MAX, 0, "b"), "now_ms": 1, "device_id": "a" }),
        json!({ "local": stamp(u64::MAX, 0, "a"), "now_ms": 1, "device_id": "a" }),
        json!({ "local": stamp(1, 0, "a"), "now_ms": 1, "device_id": "  " }),
        json!({ "local": stamp(1, 0, "a"), "now_ms": voicetypr_core::sync_profile::MAX_WALL_MS + 1, "device_id": "a" }),
        json!({ "local": stamp(1, 0, "a"), "now_ms": u64::MAX, "device_id": "a" }),
        json!({ "local": stamp(1, 0, "a"), "remote": stamp(2, 0, "b"), "now_ms": voicetypr_core::sync_profile::MAX_WALL_MS + 1, "device_id": "a" }),
        json!({ "local": stamp(1, 0, "a"), "remote": stamp(2, 0, "b"), "now_ms": u64::MAX, "device_id": "a" }),
    ] {
        assert_error(&advance(bad), "invalid_stamp");
    }
}
