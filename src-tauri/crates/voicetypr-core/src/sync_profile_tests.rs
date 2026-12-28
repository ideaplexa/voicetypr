use serde_json::json;

use super::*;
use crate::app_rules::{AppDeliveryMode, AppFormattingRule};
use crate::library_terms::{CustomWord, TermScope, TermSource, TextReplacementRule};
use crate::preset::EnhancementPreset;
use crate::snippets::Snippet;

fn hlc(wall_ms: u64, counter: u32, device: &str) -> Hlc {
    Hlc {
        wall_ms,
        counter,
        device_id: device.into(),
    }
}

fn record(wall_ms: u64, device: &str, payload: Option<Value>) -> SyncRecord {
    SyncRecord {
        schema_version: SYNC_PROFILE_SCHEMA_VERSION,
        kind: SyncEntityKind::Snippet,
        id: "sn_1".into(),
        tombstone: payload.is_none(),
        payload,
        hlc: hlc(wall_ms, 0, device),
        extra: BTreeMap::new(),
    }
}

fn live(wall_ms: u64, device: &str, body: &str) -> SyncRecord {
    record(wall_ms, device, Some(json!({ "body": body })))
}

fn deleted(wall_ms: u64, device: &str) -> SyncRecord {
    record(wall_ms, device, None)
}

fn merged(records: &[&SyncRecord]) -> SyncRecord {
    let batch: Vec<_> = records.iter().map(|r| (*r).clone()).collect();
    let result = merge_batch(&SyncStore::new(), &batch);
    assert!(result.rejected.is_empty(), "{:?}", result.rejected);
    result.records.into_values().next().expect("one record")
}

fn permutations(records: &[SyncRecord; 3]) -> impl Iterator<Item = [&SyncRecord; 3]> {
    [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ]
    .into_iter()
    .map(|order| order.map(|i| &records[i]))
}

#[test]
fn every_arrival_order_and_grouping_converges_on_the_latest_stamp() {
    let records = [
        live(10, "a", "old"),
        live(30, "b", "newest"),
        deleted(20, "c"),
    ];
    for [a, b, c] in permutations(&records) {
        assert_eq!(merged(&[a, b, c]), records[1]);
        // Grouping: (a ∪ b) ∪ c == a ∪ (b ∪ c), including replays.
        assert_eq!(merged(&[&merged(&[a, b]), c]), records[1]);
        assert_eq!(merged(&[a, &merged(&[b, c])]), records[1]);
        assert_eq!(merged(&[a, b, c, a, b, c]), records[1]);
    }
}

#[test]
fn concurrent_stamps_break_on_counter_then_device() {
    let mut counted = live(10, "a", "counted");
    counted.hlc.counter = 1;
    let other = live(10, "z", "device");
    assert_eq!(merged(&[&counted, &other]), counted);
    assert_eq!(merged(&[&other, &counted]), counted);

    let first = live(10, "a", "a");
    assert_eq!(merged(&[&first, &other]), other);
    assert_eq!(merged(&[&other, &first]), other);
}

#[test]
fn equal_stamps_with_divergent_content_still_converge() {
    // Same stamp can only come from a buggy or restored device.
    let low = live(10, "a", "apple");
    let high = live(10, "a", "banana");
    assert_eq!(merged(&[&low, &high]), high);
    assert_eq!(merged(&[&high, &low]), high);

    let gone = deleted(10, "a");
    assert_eq!(merged(&[&gone, &high]), gone);
    assert_eq!(merged(&[&high, &gone]), gone);

    let mut newer_schema = low.clone();
    newer_schema.schema_version += 1;
    assert_eq!(merged(&[&newer_schema, &high]), newer_schema);
    assert_eq!(merged(&[&high, &newer_schema]), newer_schema);

    let mut extended = high.clone();
    extended.extra.insert("pinned".into(), json!(true));
    assert_eq!(merged(&[&extended, &high]), extended);
    assert_eq!(merged(&[&high, &extended]), extended);
}

#[test]
fn key_order_in_a_payload_does_not_make_a_difference() {
    let left = record(
        1,
        "a",
        Some(serde_json::from_str(r#"{"a":1,"b":2}"#).unwrap()),
    );
    let right = record(
        1,
        "a",
        Some(serde_json::from_str(r#"{"b":2,"a":1}"#).unwrap()),
    );
    assert_eq!(
        merge_record(Some(&left), &right),
        Ok(MergeDecision::Identical)
    );
}

#[test]
fn a_tombstone_is_kept_and_only_a_newer_write_revives_the_entity() {
    let old = live(10, "a", "old");
    let gone = deleted(20, "b");
    let store = merge_batch(&SyncStore::new(), std::slice::from_ref(&gone)).records;
    assert!(store[&gone.key()].tombstone);

    // An offline peer reconnecting with its old copy must not resurrect it.
    let replay = merge_batch(&store, std::slice::from_ref(&old));
    assert!(replay.changed.is_empty());
    assert_eq!(replay.records, store);

    let recreated = live(30, "a", "again");
    let result = merge_batch(&store, std::slice::from_ref(&recreated));
    assert_eq!(result.changed.into_iter().collect::<Vec<_>>(), [gone.key()]);
    assert_eq!(result.records[&gone.key()], recreated);
    assert_eq!(merged(&[&recreated, &gone, &old]), recreated);
}

#[test]
fn the_same_id_under_two_kinds_is_two_entities() {
    let snippet = live(1, "a", "body");
    let mut word = deleted(2, "a");
    word.kind = SyncEntityKind::CustomWord;
    let result = merge_batch(&SyncStore::new(), &[snippet.clone(), word.clone()]);
    assert_eq!(result.records.len(), 2);
    assert_eq!(
        merge_record(Some(&snippet), &word),
        Err(SyncValidationError::KeyMismatch)
    );
}

fn word(scope: TermScope, phrase: &str, language: Option<&str>) -> CustomWord {
    CustomWord {
        scope,
        phrase: phrase.into(),
        language: language.map(Into::into),
        enabled: true,
        ..CustomWord::default()
    }
}

fn app_rule(app_name: &str) -> AppFormattingRule {
    AppFormattingRule {
        app_name: app_name.into(),
        preset: EnhancementPreset::Code,
        style_mode: None,
        enabled: true,
        press_enter: false,
        delivery_mode: AppDeliveryMode::Text,
    }
}

#[test]
fn migrated_entries_collapse_across_spelling_and_mutable_fields() {
    let mac = word(TermScope::Global, "Zoë", Some("en-US"));
    let mut windows = word(TermScope::Global, "  zoe\u{308} ", Some("en"));
    windows.spoken_form = Some("zoey".into());
    windows.source = TermSource::Learned;
    windows.enabled = false;
    assert_eq!(custom_word_id(&mac), custom_word_id(&windows));

    let replacement = |from: &str, to: &str, language: &str| TextReplacementRule {
        from: from.into(),
        to: to.into(),
        language: Some(language.into()),
        enabled: true,
    };
    assert_eq!(
        replacement_rule_id(&replacement("Git Hub", "GitHub", "de-AT")),
        replacement_rule_id(&replacement(" git hub", "Github", "de"))
    );

    let snippet = |trigger: &str, body: &str, language: &str| Snippet {
        trigger: trigger.into(),
        body: body.into(),
        language: Some(language.into()),
        ..Snippet::default()
    };
    assert_eq!(
        snippet_id(&snippet("My Address", "one", "en_GB")),
        snippet_id(&snippet("my address ", "two", "en"))
    );
    // Turkish dotless I: "IŞIK" is "ışık", but not in English.
    assert_eq!(
        snippet_id(&snippet("IŞIK", "x", "tr")),
        snippet_id(&snippet("ışık", "x", "tr"))
    );
    assert_ne!(
        snippet_id(&snippet("I", "x", "en")),
        snippet_id(&snippet("ı", "x", "en"))
    );
}

#[test]
fn scope_and_language_keep_distinct_entries_apart() {
    let ids = [
        word(TermScope::Global, "rust", None),
        word(TermScope::Global, "rust", Some("en")),
        word(TermScope::Global, "rust", Some("de")),
        word(
            TermScope::App {
                app_name: "rust".into(),
            },
            "rust",
            None,
        ),
        word(
            TermScope::Project {
                project_name: "rust".into(),
            },
            "rust",
            None,
        ),
    ]
    .iter()
    .map(custom_word_id)
    .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(ids.len(), 5);
    assert_ne!(
        writing_setting_id("format_text"),
        enabled_pack_id("format_text")
    );
}

#[test]
fn app_and_site_identities_match_across_platforms() {
    for alias in ["code.exe", "Code.EXE", "VS Code", "Visual Studio Code"] {
        assert_eq!(
            app_rule_id(&app_rule(alias)),
            app_rule_id(&app_rule("visual studio code")),
            "{alias}"
        );
        assert_eq!(
            tone_profile_id(alias),
            tone_profile_id("visual-studio-code"),
            "{alias}"
        );
    }
    assert_eq!(
        app_rule_id(&app_rule("https://www.ChatGPT.com/c/abc")),
        app_rule_id(&app_rule("chatgpt.com"))
    );
    assert_ne!(
        app_rule_id(&app_rule("chatgpt.com")),
        app_rule_id(&app_rule("chatgpt"))
    );
    assert_eq!(tone_profile_id("slack-desktop"), tone_profile_id("Slack"));
    assert_eq!(
        tone_profile_id("google-chrome"),
        tone_profile_id("chrome.exe")
    );
    let scoped = |app: &str| {
        custom_word_id(&word(
            TermScope::App {
                app_name: app.into(),
            },
            "tauri",
            None,
        ))
    };
    assert_eq!(scoped("code.exe"), scoped("Visual Studio Code"));
}

/// Pinned values: other clients mirror this encoding, and a change here would
/// duplicate every migrated entry. Computed independently of this crate.
#[test]
fn id_encoding_is_frozen() {
    assert_eq!(
        enabled_pack_id("developer"),
        "ep_4ea42b56248f4c70bb0aaabf920d2834"
    );
    assert_eq!(
        writing_setting_id("speech_language"),
        "ws_eac5e7ed820a0cd6972069919d795ac4"
    );
}

#[test]
fn unknown_kinds_and_future_fields_survive_a_round_trip() {
    let wire = json!({
        "schema_version": 9,
        "kind": "voice_profile",
        "id": "vp_1",
        "payload": { "speed": 2, "nested": { "added_later": [1, 2] } },
        "hlc": { "wall_ms": 5, "counter": 0, "device_id": "phone" },
        "tombstone": false,
        "origin": { "platform": "ios" }
    });
    let parsed: SyncRecord = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(parsed.kind, SyncEntityKind::Unknown("voice_profile".into()));
    let stored = merged(&[&parsed]);
    assert_eq!(serde_json::to_value(&stored).unwrap(), wire);

    assert_eq!(
        serde_json::to_value(SyncEntityKind::AppRule).unwrap(),
        "app_rule"
    );
    let tombstone = serde_json::to_value(deleted(1, "a")).unwrap();
    assert!(tombstone.get("payload").is_none());
}

#[test]
fn forbidden_keys_are_rejected_at_any_depth() {
    for key in [
        "api_key",
        "apiKey",
        "APIKey",
        "API-Key",
        "openai_api_key",
        "client_secret",
        "password",
        "token",
        "access_token",
        "refreshToken",
        "auth",
        "Authorization",
        "credential",
        "private_key",
        "license_key",
        "transcript",
        "audio",
        "clipboard",
        "apiKey1",
        "api_key2",
        "openai_api_key2",
        "token1",
        "oauth2Token",
        "v2Secret",
        "secret2",
        "password2",
        "audio1",
        "OpenAIAPIKey",
        "AWSAPIKey",
        "S3APIKey",
        "XAPIKey",
        "openaiapikey",
        "access_key",
        "accesskey",
        "AWSAccessKey",
        "aws_access_key_id",
    ] {
        for payload in [json!({ key: "x" }), json!({ "a": [{ "b": { key: "x" } }] })] {
            assert!(
                matches!(
                    validate_record(&record(1, "a", Some(payload))),
                    Err(SyncValidationError::ForbiddenKey { .. })
                ),
                "{key}"
            );
        }
        let mut envelope = deleted(1, "a");
        envelope.extra.insert(key.into(), json!("x"));
        assert!(validate_record(&envelope).is_err(), "{key}");
    }
}

#[test]
fn ordinary_keys_and_values_that_mention_secrets_are_accepted() {
    let payload = json!({
        "author": "x",
        "delivery_mode": "audio_clip",
        "body": "my password is in the vault",
        "max_tokens": 4,
        "keyboard": true,
        "api_keyboard": true,
        "utf8_body": "x",
    });
    assert_eq!(validate_record(&record(1, "a", Some(payload))), Ok(()));
}

#[test]
fn real_entity_payloads_pass_the_key_canary() {
    for payload in [
        serde_json::to_value(word(TermScope::Global, "Tauri", Some("en"))),
        serde_json::to_value(app_rule("chatgpt.com")),
        serde_json::to_value(TextReplacementRule::default()),
        serde_json::to_value(Snippet::default()),
        serde_json::to_value(crate::indic::IndicOutputSettings::default()),
        serde_json::to_value(transcript_text::tone::AppToneProfile::default()),
    ] {
        let payload = payload.unwrap();
        assert_eq!(validate_record(&record(1, "a", Some(payload))), Ok(()));
    }
}

#[test]
fn malformed_records_are_rejected_with_a_typed_error() {
    use SyncValidationError as Error;
    let check = |change: fn(&mut SyncRecord), expected: Error| {
        let mut bad = live(1, "a", "x");
        change(&mut bad);
        assert_eq!(validate_record(&bad), Err(expected));
    };
    check(|r| r.schema_version = 0, Error::ZeroSchemaVersion);
    check(|r| r.id = "  ".into(), Error::InvalidEntityId);
    check(|r| r.id = "x".repeat(257), Error::InvalidEntityId);
    check(|r| r.hlc.device_id.clear(), Error::InvalidDeviceId);
    check(|r| r.hlc.wall_ms = u64::MAX, Error::WallClockOutOfRange);
    check(|r| r.tombstone = true, Error::TombstoneWithPayload);
    check(|r| r.payload = None, Error::MissingPayload);
    check(|r| r.payload = Some(Value::Null), Error::MissingPayload);
    check(
        |r| r.kind = SyncEntityKind::Unknown("snippet".into()),
        Error::InvalidKind,
    );
    check(
        |r| r.payload = Some(json!("x".repeat(MAX_PAYLOAD_BYTES))),
        Error::PayloadTooLarge,
    );
    check(
        |r| {
            r.extra
                .insert("future".into(), json!("x".repeat(MAX_PAYLOAD_BYTES)));
        },
        Error::PayloadTooLarge,
    );
    check(
        |r| r.payload = Some((0..40).fold(json!(1), |inner, _| json!([inner]))),
        Error::PayloadTooDeep,
    );
    // Exactly at the limit (two bytes of quotes) is fine.
    let fits = json!("x".repeat(MAX_PAYLOAD_BYTES - 2));
    assert_eq!(validate_record(&record(1, "a", Some(fits))), Ok(()));
}

#[test]
fn size_counting_matches_canonical_json_and_stops_at_the_limit() {
    // Nesting, separators and escapes all count, exactly to the byte.
    let sized =
        |filler: usize| json!({ "a": [1, true, null, "q\"\n"], "b": {}, "c": "x".repeat(filler) });
    let overhead = serde_json::to_string(&sized(0)).unwrap().len();
    let at_limit = sized(MAX_PAYLOAD_BYTES - overhead);
    assert_eq!(validate_record(&record(1, "a", Some(at_limit))), Ok(()));

    for payload in [
        sized(MAX_PAYLOAD_BYTES - overhead + 1),
        json!("x".repeat(MAX_PAYLOAD_BYTES * 4)),
        json!(vec![1; MAX_PAYLOAD_BYTES]),
        // The walk ends at the limit, before it reaches the forbidden key.
        json!(["x".repeat(MAX_PAYLOAD_BYTES), { "api_key": 1 }]),
    ] {
        assert_eq!(
            validate_record(&record(1, "a", Some(payload))),
            Err(SyncValidationError::PayloadTooLarge)
        );
    }
}

#[test]
fn the_clock_saturates_instead_of_overflowing_or_rewinding() {
    let top = hlc(MAX_WALL_MS, u32::MAX, "a");
    assert_eq!(Hlc::after(MAX_WALL_MS, Some(u32::MAX), "a"), top);
    assert_eq!(
        Hlc::after(MAX_WALL_MS - 1, Some(u32::MAX), "a"),
        hlc(MAX_WALL_MS, 0, "a")
    );
    assert_eq!(top.tick(u64::MAX, "a"), top);
    assert_eq!(top.receive(&hlc(1, 0, "b"), 1, "a"), top);
    // Out-of-range input clamps to the top, never back to counter zero.
    let beyond = hlc(u64::MAX, 7, "b");
    assert_eq!(beyond.tick(1, "a"), top);
    assert_eq!(hlc(1, 0, "a").receive(&beyond, 1, "a"), top);
}

#[test]
fn a_saturated_stamp_is_not_accepted_from_a_peer() {
    let mut stamped = live(MAX_WALL_MS, "a", "x");
    stamped.hlc.counter = u32::MAX;
    assert_eq!(
        validate_record(&stamped),
        Err(SyncValidationError::WallClockOutOfRange)
    );
    stamped.hlc.counter -= 1;
    assert_eq!(validate_record(&stamped), Ok(()));
}

#[test]
fn a_rejected_record_does_not_block_or_overwrite_the_rest() {
    let good = live(1, "a", "keep");
    let store = merge_batch(&SyncStore::new(), std::slice::from_ref(&good)).records;
    let poisoned = record(99, "a", Some(json!({ "api_key": "x" })));
    let mut other = live(2, "a", "other");
    other.id = "sn_2".into();

    let result = merge_batch(&store, &[poisoned, other.clone()]);
    assert_eq!(result.records[&good.key()], good);
    assert_eq!(result.records[&other.key()], other);
    assert_eq!(result.rejected.len(), 1);
    assert_eq!(result.rejected[0].index, 0);
    assert_eq!(
        result.rejected[0].error,
        SyncValidationError::ForbiddenKey { term: "apikey" }
    );
}

#[test]
fn local_ticks_stay_monotonic_when_the_wall_clock_stalls_or_rewinds() {
    let start = hlc(100, 0, "a");
    assert_eq!(start.tick(200, "a"), hlc(200, 0, "a"));
    let stalled = start.tick(100, "a");
    assert_eq!(stalled, hlc(100, 1, "a"));
    assert_eq!(stalled.tick(5, "a"), hlc(100, 2, "a"));
    assert_eq!(hlc(100, u32::MAX, "a").tick(1, "a"), hlc(101, 0, "a"));
}

#[test]
fn receiving_orders_the_local_clock_after_both_stamps() {
    let local = hlc(100, 3, "a");
    for (remote, now, expected) in [
        (hlc(100, 7, "b"), 50, hlc(100, 8, "a")),
        (hlc(500, 2, "b"), 50, hlc(500, 3, "a")),
        (hlc(90, 9, "b"), 50, hlc(100, 4, "a")),
        (hlc(90, 9, "b"), 900, hlc(900, 0, "a")),
    ] {
        let next = local.receive(&remote, now, "a");
        assert_eq!(next, expected);
        assert!(next > local && next > remote);
    }
}
