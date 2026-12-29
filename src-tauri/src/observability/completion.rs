use super::schema::Schema;
use super::trace::properties;
use super::{FAILURE_REASONS, RECOVERY};
use serde_json::Value;

pub const COMPLETION_SCHEMA: Schema = &[
    (
        "start_source",
        &["hotkey", "command_hotkey", "pointer", "tray", "cli"],
    ),
    ("mode", &["hold", "toggle", "hybrid"]),
    ("start_card_shown", &[]),
    ("island_start_details", &["always", "changed", "never"]),
    (
        "language",
        &[
            "auto", "en", "zh", "de", "es", "ru", "ko", "fr", "ja", "pt", "tr", "pl", "ca", "nl",
            "ar", "sv", "it", "id", "hi", "fi", "vi", "he", "uk", "el", "ms", "cs", "ro", "da",
            "hu", "ta", "no", "th", "ur", "hr", "bg", "lt", "la", "mi", "ml", "cy", "sk", "te",
            "fa", "lv", "bn", "sr", "az", "sl", "kn", "et", "mk", "br", "eu", "is", "hy", "ne",
            "mn", "bs", "kk", "sq", "sw", "gl", "mr", "pa", "si", "km", "sn", "yo", "so", "af",
            "oc", "ka", "be", "tg", "sd", "gu", "am", "yi", "lo", "uz", "fo", "ht", "ps", "tk",
            "nn", "mt", "sa", "lb", "my", "bo", "tl", "mg", "as", "tt", "haw", "ln", "ha", "ba",
            "jw", "su", "yue", "other",
        ],
    ),
    ("polish_skip_used", &[]),
    (
        "polish_guard_reason",
        &[
            "meta_reply",
            "answered",
            "changed_number",
            "changed_negation",
            "changed_language",
            "changed_content",
            "changed_sentences",
            "long_unpunctuated",
            "none",
        ],
    ),
    ("polish_keep_words", &[]),
    (
        "polish_style",
        &["off", "clean", "writing", "notes", "message", "code"],
    ),
    ("recovery_kind", RECOVERY),
    (
        "recovery_resolution",
        &[
            "none",
            "retried_ok",
            "retried_failed",
            "transcribed_anyway",
            "discarded",
            "expired",
        ],
    ),
    ("focus_safe", &[]),
    (
        "take_result",
        &[
            "unknown",
            "paste_posted",
            "direct_write",
            "delivered_confirmed",
            "incomplete",
            "copied",
            "deferred_to_clipboard",
            "held",
            "history_only",
            "kept_for_retry",
            "no_speech",
            "cancelled",
            "lost",
            "command",
        ],
    ),
    ("failure_reason", FAILURE_REASONS),
    (
        "os_error",
        &[
            "none",
            "no_space",
            "quota",
            "read_only",
            "permission_denied",
            "not_found",
            "timed_out",
            "other",
        ],
    ),
    (
        "paste_block",
        &[
            "none",
            "secure_input",
            "no_app",
            "ui_dispatch_failed",
            "ui_timeout",
            "menu_tracking",
            "no_run_loop_mode",
            "active_without_key_window",
            "accessibility_off",
        ],
    ),
    ("engine_reload", &["none", "waited_on_warm", "paid_by_take"]),
    (
        "engine_fallback",
        &["none", "model", "gpu_to_cpu", "ws_to_rest"],
    ),
    (
        "disk_free",
        &[
            "unknown",
            "lt_256mb",
            "256mb_1gb",
            "1_5gb",
            "5_20gb",
            "gte_20gb",
        ],
    ),
    (
        "memory_pressure",
        &["unknown", "normal", "elevated", "high", "critical"],
    ),
    ("preview_stream_failed", &[]),
    ("kept_storage_failed", &[]),
];
/// Bounded per-stage wall times (ms) on `dictation_completed`; absent when the
/// stage did not run for that take.
pub const COMPLETION_STAGES: &[&str] = &[
    "capture_stop_ms",
    "prepare_ms",
    "engine_wait_ms",
    "engine_load_ms",
    "inference_ms",
    "engine_ms",
    "formatting_ms",
    "polish_ms",
    "release_to_delivery_ms",
    "insertion_ms",
];
pub const STAGE_MAX_MS: u64 = 600_000;
/// The longest Parakeet cold load a completion reports.
pub const PARAKEET_COLD_LOAD_MAX_MS: u64 = 120_000;
pub fn completion_properties(generation: u64) -> Option<Vec<(&'static str, Value)>> {
    let saved = properties(generation);
    let saved_value = |key: &str| saved.iter().find(|(k, _)| *k == key).map(|(_, v)| v);
    // Only a take that waited for a Parakeet load carries the load and its flag.
    let cold_load = saved_value("parakeet_cold_load_ms")
        .and_then(Value::as_u64)
        .map(|ms| {
            let after_whisper = saved_value("parakeet_cold_load_after_whisper")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            [
                (
                    "parakeet_cold_load_ms",
                    Value::from(ms.min(PARAKEET_COLD_LOAD_MAX_MS)),
                ),
                (
                    "parakeet_cold_load_after_whisper",
                    Value::Bool(after_whisper),
                ),
            ]
        });
    let mut properties = COMPLETION_SCHEMA
        .iter()
        .map(|(key, values)| {
            let default = match *key {
                "mode" => Value::from("toggle"),
                "island_start_details" => Value::from("changed"),
                "language" => Value::from("auto"),
                "polish_guard_reason" | "recovery_kind" | "recovery_resolution" => {
                    Value::from("none")
                }
                "polish_style" => Value::from("off"),
                "focus_safe" => Value::Bool(crate::commands::pill_feedback::pill_focus_safe()),
                _ if values.is_empty() => Value::Bool(false),
                _ => Value::from(values[0]),
            };
            let value = saved
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.clone())
                .unwrap_or(default.clone());
            let valid = if values.is_empty() {
                value.is_boolean()
            } else {
                value.as_str().is_some_and(|v| values.contains(&v))
            };
            if valid {
                Some((*key, value))
            } else if *key == "language" {
                Some((*key, Value::from("other")))
            } else {
                None
            }
        })
        .collect::<Option<Vec<_>>>()?;
    for key in COMPLETION_STAGES {
        if let Some((_, value)) = saved.iter().find(|(k, _)| k == key) {
            value.as_u64().filter(|ms| *ms <= STAGE_MAX_MS)?;
            properties.push((*key, value.clone()));
        }
    }
    properties.extend(cold_load.into_iter().flatten());
    Some(properties)
}

#[cfg(test)]
mod completion_contract_tests {
    use super::*;
    use crate::observability::trace::{begin, pin, update};
    #[test]
    fn completion_defaults_and_values_are_closed() {
        let properties = completion_properties(0).unwrap();
        for (key, values) in COMPLETION_SCHEMA {
            let value = &properties.iter().find(|(k, _)| k == key).unwrap().1;
            if values.is_empty() {
                assert!(value.is_boolean());
            } else {
                assert!(values.contains(&value.as_str().unwrap()));
            }
        }
        assert_eq!(
            properties
                .iter()
                .find(|(k, _)| *k == "polish_guard_reason")
                .unwrap()
                .1,
            "none"
        );
        assert_eq!(
            properties
                .iter()
                .find(|(k, _)| *k == "recovery_kind")
                .unwrap()
                .1,
            "none"
        );
        assert!(!serde_json::to_string(&properties)
            .unwrap()
            .contains("/Users/"));
    }

    #[test]
    fn a_parakeet_cold_load_is_reported_only_by_the_take_that_paid_it() {
        let paid = 9_100_001;
        let warm = 9_100_002;
        begin(paid);
        let _paid = pin(paid);
        update(paid, "parakeet_cold_load_ms", Value::from(250_000));
        update(paid, "parakeet_cold_load_after_whisper", Value::Bool(true));
        let reported = completion_properties(paid).unwrap();
        let value = |key| {
            reported
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.clone())
        };
        assert_eq!(
            value("parakeet_cold_load_ms"),
            Some(Value::from(PARAKEET_COLD_LOAD_MAX_MS))
        );
        assert_eq!(
            value("parakeet_cold_load_after_whisper"),
            Some(Value::Bool(true))
        );
        assert!(completion_properties(warm)
            .unwrap()
            .iter()
            .all(|(k, _)| !k.starts_with("parakeet_cold_load")));
    }

    #[test]
    fn language_catalogue_is_closed_and_complete() {
        let languages = COMPLETION_SCHEMA
            .iter()
            .find(|(k, _)| *k == "language")
            .unwrap()
            .1;
        for code in crate::whisper::languages::SUPPORTED_LANGUAGES.keys() {
            assert!(languages.contains(code));
        }
    }
}
