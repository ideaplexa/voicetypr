use super::version::{safe_app_version, safe_numeric_version};
use super::{ACTIONS, BLOCKED, ENGINE, FREE_DISK, NATIVE_CODES, RECOVERY, SETTINGS, SOURCE};
use posthog_rs::Event;
use serde_json::Value;

pub(super) type Schema = &'static [(&'static str, &'static [&'static str])];
pub fn schema(name: &str) -> Option<Schema> {
    Some(match name {
        "app_started" => &[
            ("version", &[]),
            ("os_version", &[]),
            ("cpu_class", &["small", "medium", "large", "unknown"]),
            ("engine_ready", &[]),
            ("pill_mode", &["always", "when_recording", "never"]),
        ],
        "app_updated" => &[("from", &[]), ("to", &[])],
        "island_state" => &[(
            "state",
            &[
                "mic_dropped",
                "mic_silent",
                "storage_failed",
                "disk_full",
                "write_failed",
                "translate_failed",
                "model_fallback",
                "gpu_fallback",
                "parakeet_preparing",
                "polish_skipped",
                "recording_too_short",
                "escape_hint",
                "recovery",
                "finishing",
                "polish_on",
                "polish_off",
                "polish_setup",
                "shortcuts_retired",
                "long_silence",
                "silence_stopped",
                "silence_discarded",
                "recording_failed",
                "copy_failed",
                "paste_failed",
                "text_lost",
                "transcription_failed",
                "history_retry",
                "shortcut_throttled",
                "no_speech",
                "nothing_in_history",
                "copy_last_failed",
                "paste_last_failed",
                "paste_last_copied",
                "cancel_failed",
                "polish_toggle_failed",
                "open_dashboard_failed",
            ],
        )],
        "dictation_blocked" => &[("kind", BLOCKED)],
        "disk_full" => &[("stage", &["start", "mid_take"]), ("free_disk", FREE_DISK)],
        "island_action" => &[("action", ACTIONS), ("source", &["island", "tray"])],
        "recovery_resolved" => &[
            ("kind", RECOVERY),
            (
                "resolution",
                &[
                    "retried_ok",
                    "retried_failed",
                    "transcribed_anyway",
                    "discarded",
                    "expired",
                ],
            ),
            ("alt_engine_kind", ENGINE),
            ("latency_ms", &[]),
        ],
        "quick_setting_changed" => &[("setting", SETTINGS), ("source", SOURCE)],
        "island_peek_opened" => &[("count", &[]), ("utc_day", &[])],
        "insights_viewed" => &[("period", &["week", "month", "all"])],
        "share_card_action" => &[("action", &["copy", "save", "post_x"])],
        "settings_opened" => &[
            (
                "pane",
                &[
                    "general",
                    "privacy",
                    "shortcuts",
                    "audio",
                    "advanced",
                    "license",
                    "about",
                    "data",
                    "appearance",
                    "storage",
                    "network",
                    "agent",
                ],
            ),
            ("source", SOURCE),
        ],
        "pill_native_error" => &[("code", NATIVE_CODES)],
        "vad_shadow" => &[
            (
                "status",
                &[
                    "complete",
                    "budget",
                    "busy",
                    "unavailable",
                    "unsupported",
                    "runtime_unsupported",
                    "empty",
                    "too_long",
                    "model_invalid",
                ],
            ),
            (
                "current_gate",
                &[
                    "speech_positive",
                    "high_confidence_no_input",
                    "high_confidence_no_speech",
                    "uncertain",
                ],
            ),
            ("gate_skipped", &[]),
            ("agreement", &["agree", "disagree", "unknown"]),
            ("runtime_ms", &[]),
            ("frames", &[]),
            ("analyzed_ms", &[]),
            ("speech_ms", &[]),
            ("probability_mean_milli", &[]),
            ("probability_max_milli", &[]),
        ],
        _ => return None,
    })
}
pub fn validated(event: &Event) -> Option<Vec<(&'static str, Value)>> {
    let schema = schema(event.event_name())?;
    schema
        .iter()
        .map(|(key, vocabulary)| {
            let value = event.properties().get(*key)?;
            if *key == "engine_ready" {
                value.as_bool()?;
            } else if ["version", "from", "to"].contains(key) {
                if !safe_app_version(value.as_str()?) {
                    return None;
                }
            } else if *key == "os_version" {
                let version = value.as_str()?;
                if version != "unknown" && !safe_numeric_version(version) {
                    return None;
                }
            } else if vocabulary.is_empty() {
                let max = if event.event_name() == "vad_shadow" {
                    match *key {
                        "gate_skipped" => 1,
                        "probability_mean_milli" | "probability_max_milli" => 1000,
                        "frames" => 3750,
                        "analyzed_ms" | "speech_ms" => 120_000,
                        _ => 86_400_000,
                    }
                } else {
                    86_400_000
                };
                value.as_u64().filter(|n| *n <= max)?;
            } else if !vocabulary.contains(&value.as_str()?) {
                return None;
            }
            Some((*key, value.clone()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_catalogue_payload_is_closed() {
        for name in [
            "app_started",
            "app_updated",
            "island_state",
            "dictation_blocked",
            "disk_full",
            "island_action",
            "recovery_resolved",
            "quick_setting_changed",
            "island_peek_opened",
            "insights_viewed",
            "share_card_action",
            "settings_opened",
            "pill_native_error",
            "vad_shadow",
        ] {
            let mut event = Event::new(String::from(name), String::from("id"));
            for (key, vocabulary) in schema(name).unwrap() {
                let value = if *key == "engine_ready" {
                    Value::Bool(true)
                } else if ["version", "from", "to"].contains(key) {
                    Value::from("2.1.0-beta.4")
                } else if *key == "os_version" {
                    Value::from("15.0")
                } else if vocabulary.is_empty() {
                    Value::from(1)
                } else {
                    Value::from(vocabulary[0])
                };
                event.insert_prop(*key, value).unwrap();
            }
            let safe = validated(&event).unwrap();
            let serialized = serde_json::to_string(&safe).unwrap();
            assert!(!serialized.contains("/Users/"));
            for (key, vocabulary) in schema(name).unwrap() {
                if !vocabulary.is_empty() {
                    let mut bad = event.clone();
                    bad.insert_prop(*key, "/Users/private words window title")
                        .unwrap();
                    assert!(validated(&bad).is_none(), "{name}.{key}");
                }
            }
        }
    }

    #[test]
    fn vad_probabilities_are_numbers_and_unknown_fields_are_removed() {
        let mut event = Event::new("vad_shadow".to_string(), "id".to_string());
        for (key, vocabulary) in schema("vad_shadow").unwrap() {
            event
                .insert_prop(
                    *key,
                    if vocabulary.is_empty() {
                        Value::from(1)
                    } else {
                        Value::from(vocabulary[0])
                    },
                )
                .unwrap();
        }
        event.insert_prop("audio", "/private/capture.wav").unwrap();
        let safe = validated(&event).unwrap();
        assert!(!safe.iter().any(|(key, _)| *key == "audio"));
        event.insert_prop("probability_max_milli", 1001).unwrap();
        assert!(validated(&event).is_none());
        event
            .insert_prop("probability_max_milli", "private words")
            .unwrap();
        assert!(validated(&event).is_none());
    }
}
