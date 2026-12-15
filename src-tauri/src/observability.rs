//! Closed payload schemas and bounded, content-free dictation correlation.
use parking_lot::Mutex;
use posthog_rs::Event;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::sync::LazyLock;

#[derive(Clone, Default)]
pub struct Trace {
    pub generation: u64,
    pub id: String,
    pub properties: Vec<(&'static str, Value)>,
}
impl Trace {
    pub(crate) fn consent_epoch(&self) -> Option<u64> {
        self.properties
            .iter()
            .find(|(key, _)| *key == "_take_epoch")
            .and_then(|(_, value)| value.as_u64())
    }
}
#[derive(Default)]
struct TraceRegistry {
    ring: VecDeque<Trace>,
    outstanding: HashMap<u64, (Trace, usize)>,
}
impl TraceRegistry {
    fn get(&self, generation: u64) -> Option<Trace> {
        self.outstanding
            .get(&generation)
            .map(|(trace, _)| trace.clone())
            .or_else(|| {
                self.ring
                    .iter()
                    .find(|t| t.generation == generation)
                    .cloned()
            })
    }
    fn pin(&mut self, generation: u64) -> bool {
        let Some(trace) = self.get(generation) else {
            return false;
        };
        self.outstanding.entry(generation).or_insert((trace, 0)).1 += 1;
        true
    }
    fn release(&mut self, generation: u64) {
        if let Some((_, count)) = self.outstanding.get_mut(&generation) {
            *count -= 1;
            if *count == 0 {
                self.outstanding.remove(&generation);
            }
        }
    }
}
static TRACES: LazyLock<Mutex<TraceRegistry>> =
    LazyLock::new(|| Mutex::new(TraceRegistry::default()));
/// Pins only outstanding work, independently of the five-entry support ring.
pub struct TraceLease(u64);
impl Drop for TraceLease {
    fn drop(&mut self) {
        TRACES.lock().release(self.0);
    }
}
pub fn pin(generation: u64) -> Option<TraceLease> {
    let pinned = TRACES.lock().pin(generation);
    if pinned {
        Some(TraceLease(generation))
    } else {
        None
    }
}
pub fn begin(generation: u64) {
    let epoch = crate::product_analytics::consent_epoch();
    push_trace(
        &mut TRACES.lock().ring,
        Trace {
            generation,
            id: uuid::Uuid::new_v4().to_string(),
            properties: epoch
                .map(|value| ("_take_epoch", Value::from(value)))
                .into_iter()
                .collect(),
        },
    );
}
pub(crate) fn take_epoch(generation: u64) -> Option<u64> {
    properties(generation)
        .into_iter()
        .find(|(key, _)| *key == "_take_epoch")
        .and_then(|(_, value)| value.as_u64())
        .filter(|epoch| Some(*epoch) == crate::product_analytics::consent_epoch())
}
pub(crate) fn claim_completion(generation: u64) -> bool {
    let mut traces = TRACES.lock();
    let Some(trace) = traces.get(generation) else {
        return false;
    };
    if trace.properties.iter().any(|(key, _)| *key == "_settled") {
        return false;
    }
    if let Some((t, _)) = traces.outstanding.get_mut(&generation) {
        t.properties.push(("_settled", true.into()));
    }
    if let Some(t) = traces.ring.iter_mut().find(|t| t.generation == generation) {
        t.properties.push(("_settled", true.into()));
    }
    true
}
fn push_trace(traces: &mut VecDeque<Trace>, trace: Trace) {
    traces.push_back(trace);
    while traces.len() > 5 {
        traces.pop_front();
    }
}
pub fn snapshot(generation: u64) -> Option<Trace> {
    TRACES.lock().get(generation)
}
pub fn trace_id(generation: u64) -> Option<String> {
    snapshot(generation).map(|t| t.id)
}
pub fn last_ids() -> Vec<String> {
    TRACES.lock().ring.iter().map(|t| t.id.clone()).collect()
}
pub fn update(generation: u64, key: &'static str, value: Value) {
    let mut traces = TRACES.lock();
    let update = |t: &mut Trace| {
        if key == "failure_reason" && t.properties.iter().any(|(k, v)| *k == key && v != "none") {
            return;
        }
        t.properties.retain(|(k, _)| *k != key);
        t.properties.push((key, value.clone()));
    };
    if let Some((t, _)) = traces.outstanding.get_mut(&generation) {
        update(t);
    }
    if let Some(t) = traces.ring.iter_mut().find(|t| t.generation == generation) {
        update(t);
    }
}
pub fn properties(generation: u64) -> Vec<(&'static str, Value)> {
    snapshot(generation)
        .map(|t| t.properties)
        .unwrap_or_default()
}
pub fn inherit(from: u64, to: u64, fallback: Option<Trace>) {
    let mut traces = TRACES.lock();
    let original = traces.get(from).or(fallback);
    inherit_trace(&mut traces.ring, from, to, original);
}
fn inherit_trace(traces: &mut VecDeque<Trace>, from: u64, to: u64, fallback: Option<Trace>) {
    let original = traces
        .iter()
        .find(|t| t.generation == from)
        .cloned()
        .or(fallback);
    if let Some(mut trace) = original {
        // A retry is an alias; original completions must still find their UUID.
        traces.retain(|t| t.generation != to);
        trace.generation = to;
        push_trace(traces, trace);
    }
}

pub const BLOCKED: &[&str] = &[
    "license_check_failed",
    "license_verify_required",
    "trial_ended",
    "trial_not_started",
    "no_engine",
    "cloud_key_missing",
    "cloud_key_rejected",
    "soniox_storage_full",
    "disk_full",
    "mic_permission_denied",
    "mic_missing",
    "mic_busy",
    "accessibility_off",
    "starting_up",
];
pub const ACTIONS: &[&str] = &[
    "open_settings",
    "recheck_license",
    "open_license",
    "open_models",
    "open_cloud_keys",
    "open_storage",
    "open_mic_settings",
    "choose_mic",
    "open_accessibility",
    "open_agent_note",
    "dictate",
    "stop",
    "cancel",
    "retry",
    "discard",
    "copy",
    "paste",
];
pub const RECOVERY: &[&str] = &[
    "unknown",
    "cloud_failed",
    "network_offline",
    "model_missing",
    "remote_offline",
    "no_speech",
    "integrity",
    "mic_dropped_empty",
    "engine_timed_out",
    "engine_failed",
    "key_rejected",
    "incomplete",
    "none",
];
pub const SOURCE: &[&str] = &["island", "tray", "app"];
pub const FREE_DISK: &[&str] = &["under_16mb", "16_32mb", "32_67mb", "over_67mb", "unknown"];
pub const ENGINE: &[&str] = &["whisper", "parakeet", "cloud", "remote", "none"];
pub const SETTINGS: &[&str] = &[
    "polish",
    "engine",
    "mic",
    "language",
    "mode",
    "live_preview",
];
pub const NATIVE_CODES: &[&str] = &["panel_conversion", "positioning", "show", "hit_testing"];
type Schema = &'static [(&'static str, &'static [&'static str])];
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
pub fn emit(name: &'static str, properties: Vec<(&'static str, Value)>, generation: Option<u64>) {
    emit_with_trace(name, properties, generation, None);
}
pub fn emit_with_trace(
    name: &'static str,
    properties: Vec<(&'static str, Value)>,
    generation: Option<u64>,
    trace: Option<&Trace>,
) {
    let mut event = Event::new(String::from(name), String::from("schema-check"));
    for (key, value) in &properties {
        let _ = event.insert_prop(*key, value);
    }
    let Some(properties) = validated(&event) else {
        return;
    };
    crate::product_analytics::capture_with_trace(
        crate::product_analytics::ProductEvent::Observability { name, properties },
        generation.unwrap_or(0),
        None,
        trace.map(|trace| trace.id.clone()),
    );
}
pub fn action(action: &str, source: &str) {
    emit(
        "island_action",
        vec![("action", action.into()), ("source", source.into())],
        Some(crate::commands::audio::current_recording_generation()),
    );
}
pub fn quick(setting: &str, source: &str) {
    emit(
        "quick_setting_changed",
        vec![("setting", setting.into()), ("source", source.into())],
        None,
    );
}
#[derive(Default)]
struct PeekCounter {
    day: i64,
    count: u64,
    epoch: Option<u64>,
}
impl PeekCounter {
    fn increment(
        &mut self,
        day: i64,
        accepted: u64,
        current: Option<u64>,
    ) -> Option<(i64, u64, u64)> {
        if current != Some(accepted) {
            return None;
        }
        let previous = self.take(current).filter(|(old_day, _, _)| *old_day != day);
        // Same-day counts continue only within the accepted consent epoch.
        if self.day != day || self.epoch != current {
            self.count = 0;
        }
        self.day = day;
        self.epoch = current;
        self.count = self.count.saturating_add(1).min(86_400_000);
        previous
    }
    fn take(&mut self, current: Option<u64>) -> Option<(i64, u64, u64)> {
        if self.epoch != current || current.is_none() {
            self.count = 0;
            return None;
        }
        (self.count > 0).then(|| (self.day, self.count, self.epoch.unwrap()))
    }
    fn flush(&mut self, current: Option<u64>) -> Option<(i64, u64, u64)> {
        let count = self.take(current);
        self.count = 0;
        count
    }
}
static PEEKS: LazyLock<Mutex<PeekCounter>> = LazyLock::new(|| Mutex::new(PeekCounter::default()));
fn emit_peeks((day, count, epoch): (i64, u64, u64)) {
    crate::product_analytics::capture_at_epoch(
        crate::product_analytics::ProductEvent::Observability {
            name: "island_peek_opened",
            properties: vec![("count", count.into()), ("utc_day", (day as u64).into())],
        },
        0,
        Some(epoch),
    );
}
pub fn peek() {
    let Some(epoch) = crate::product_analytics::consent_epoch() else {
        return;
    };
    let day = chrono::Utc::now().timestamp() / 86400;
    let previous = PEEKS
        .lock()
        .increment(day, epoch, crate::product_analytics::consent_epoch());
    if let Some(previous) = previous {
        emit_peeks(previous);
    }
}
pub fn clear_peeks() {
    *PEEKS.lock() = PeekCounter::default();
}
pub fn flush_peeks() {
    let previous = PEEKS
        .lock()
        .flush(crate::product_analytics::consent_epoch());
    if let Some(previous) = previous {
        emit_peeks(previous);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn outstanding_trace_survives_ring_eviction_and_retry_alias() {
        let mut registry = TraceRegistry::default();
        let original = Trace {
            generation: 1,
            id: uuid::Uuid::new_v4().to_string(),
            properties: vec![],
        };
        push_trace(&mut registry.ring, original.clone());
        assert!(registry.pin(1));
        let fallback = registry.get(1);
        inherit_trace(&mut registry.ring, 1, 2, fallback);
        assert!(registry.pin(2));
        assert_eq!(registry.get(1).unwrap().id, original.id);
        for generation in 3..12 {
            push_trace(
                &mut registry.ring,
                Trace {
                    generation,
                    id: uuid::Uuid::new_v4().to_string(),
                    properties: vec![],
                },
            );
        }
        assert_eq!(registry.ring.len(), 5);
        assert_eq!(registry.get(1).unwrap().id, original.id);
        assert_eq!(registry.get(2).unwrap().id, original.id);
        registry.release(2);
        assert!(registry.get(2).is_none());
        assert_eq!(registry.get(1).unwrap().id, original.id);
        registry.release(1);
        assert!(registry.outstanding.is_empty());
    }
    #[test]
    fn peek_counter_rejects_revocation_races_on_increment_and_flush() {
        let mut peeks = PeekCounter::default();
        peeks.increment(10, 1, Some(1));
        peeks.increment(10, 1, Some(1));
        assert_eq!(peeks.count, 2);
        assert_eq!(peeks.increment(10, 1, Some(2)), None);
        assert_eq!(peeks.flush(Some(2)), None);
        assert_eq!(peeks.count, 0);
        peeks.increment(10, 2, Some(2));
        assert_eq!(peeks.flush(None), None);
        peeks.increment(10, 3, Some(3));
        assert_eq!(peeks.increment(11, 3, Some(3)), Some((10, 1, 3)));
        assert_eq!(peeks.flush(Some(3)), Some((11, 1, 3)));
    }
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

    #[test]
    fn trace_is_random_and_threads_by_generation() {
        let mut traces = VecDeque::new();
        let original = Trace {
            generation: 901,
            id: uuid::Uuid::new_v4().to_string(),
            properties: vec![],
        };
        push_trace(&mut traces, original.clone());
        assert_eq!(
            uuid::Uuid::parse_str(&original.id)
                .unwrap()
                .get_version_num(),
            4
        );
        inherit_trace(&mut traces, 901, 902, None);
        assert_eq!(traces[0].id, original.id);
        assert!(traces.iter().any(|trace| trace.generation == 901));
        for generation in 903..910 {
            push_trace(
                &mut traces,
                Trace {
                    generation,
                    id: uuid::Uuid::new_v4().to_string(),
                    properties: vec![],
                },
            );
        }
        assert_eq!(traces.len(), 5);
        // A kept clip retains its content-free snapshot after the report ring rolls.
        inherit_trace(&mut traces, 902, 910, Some(original.clone()));
        assert_eq!(traces.back().unwrap().id, original.id);
        assert_eq!(traces.back().unwrap().generation, 910);
    }
}

pub const COMPLETION_SCHEMA: Schema = &[
    (
        "start_source",
        &["hotkey", "command_hotkey", "pointer", "tray", "cli"],
    ),
    ("mode", &["hold", "toggle"]),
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
/// Why a take produced no delivered text; `none` when nothing went wrong.
pub const FAILURE_REASONS: &[&str] = &[
    "none",
    "recorder_unfinalized",
    "recorder_integrity",
    "no_audio",
    "config_unavailable",
    "engine_not_ready",
    "cloud_key_missing",
    "remote_offline",
    "prepare_failed",
    "too_short",
    "engine_load_failed",
    "engine_timeout",
    "engine_failed",
    "sidecar_died",
    "model_unavailable",
    "cloud_auth",
    "cloud_transport",
    "cloud_storage_limit",
    "remote_auth",
    "remote_timeout",
    "remote_connect",
    "remote_http",
    "remote_response",
    "remote_internal",
    "not_delivered",
    "paste_failed",
    "copy_failed",
    "no_speech_gate",
    "silent_input",
    "no_speech_engine",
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

static STARTUP: LazyLock<Mutex<Vec<(&'static str, Value)>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));
pub fn startup_properties() -> Vec<(&'static str, Value)> {
    STARTUP.lock().clone()
}
pub async fn startup(app: tauri::AppHandle) {
    use tauri_plugin_store::StoreExt;
    let ready = crate::recognition::recognition_availability_snapshot(&app)
        .await
        .any_available();
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(0);
    let cpu = match cores {
        0 => "unknown",
        1..=4 => "small",
        5..=8 => "medium",
        _ => "large",
    };
    let os_version = sysinfo::System::os_version()
        .filter(|v| safe_numeric_version(v))
        .unwrap_or_else(|| "unknown".into());
    let version = env!("CARGO_PKG_VERSION");
    let properties = vec![
        ("version", version.into()),
        ("os_version", os_version.into()),
        ("cpu_class", cpu.into()),
        ("engine_ready", ready.into()),
        (
            "pill_mode",
            crate::commands::pill_feedback::pill_mode(&app).into(),
        ),
    ];
    *STARTUP.lock() = properties;
    crate::product_analytics::capture_at(crate::product_analytics::ProductEvent::AppStarted, 0);
    if let Ok(store) = app.store("settings") {
        if let Some(from) = store
            .get("observability_last_version")
            .and_then(|v| v.as_str().map(str::to_owned))
        {
            if from != version && safe_app_version(&from) {
                emit(
                    "app_updated",
                    vec![("from", from.into()), ("to", version.into())],
                    None,
                );
            }
        }
        store.set("observability_last_version", serde_json::json!(version));
        let _ = store.save();
    }
}
fn safe_numeric_version(value: &str) -> bool {
    value.len() <= 32
        && !value.is_empty()
        && value
            .split('.')
            .all(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
}
fn safe_app_version(value: &str) -> bool {
    if value.len() > 48 {
        return false;
    }
    let (base, suffix) = value.split_once('-').unwrap_or((value, ""));
    base.split('.').count() == 3
        && safe_numeric_version(base)
        && (suffix.is_empty()
            || ["beta", "rc", "alpha", "dev"].iter().any(|channel| {
                suffix == *channel
                    || suffix
                        .strip_prefix(*channel)
                        .and_then(|rest| rest.strip_prefix('.'))
                        .is_some_and(safe_numeric_version)
            }))
}

#[cfg(test)]
mod completion_contract_tests {
    use super::*;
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
    #[test]
    fn lifecycle_versions_reject_free_text() {
        for version in [
            "/Users/alice",
            "My App",
            "2.1.0-private words",
            "2.1.0-private",
            "https://private",
        ] {
            assert!(!safe_app_version(version));
            assert!(!safe_numeric_version(version));
        }
        assert!(safe_app_version("2.1.0-beta.4"));
    }
}
