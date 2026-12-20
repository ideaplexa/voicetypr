//! Consent-gated analytics and Error Tracking through one PostHog EU client.
mod capture;
mod events;
mod exceptions;
#[cfg(test)]
pub(crate) mod mock_sink;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use parking_lot::RwLock;

use posthog_rs::{ClientOptionsBuilder, Event};
use serde_json::Value;

use crate::release_channel::RELEASE_CHANNEL;

use events::{safe_dictation_model, safe_model_id, safe_provider_id};

pub use capture::{capture, capture_at};
pub use events::{
    build_dictation_completed, DeliveryOutcome, DictationFacts, DictationOutcome, DictationPaste,
    DictationTransport, EngineKind, JourneyOutcome, JourneyStage, PolishOutcome, ProductEvent,
};

#[cfg(test)]
pub(crate) use capture::take_test_captures;
pub(crate) use capture::{capture_at_epoch, capture_with_trace};
pub(crate) use exceptions::{exception_allowed, exception_options};

const SETTINGS_STORE_FILE: &str = "settings";
pub const KEY_ANALYTICS_ENABLED: &str = "analytics_enabled";
pub const KEY_ANALYTICS_INSTALL_ID: &str = "analytics_install_id";
pub const KEY_PRIVACY_CONSENT_VERSION: &str = "privacy_consent_version";
pub const PRIVACY_CONSENT_VERSION: u64 = 2;
pub const ANALYTICS_DEFAULT_ENABLED: bool = true;

const POSTHOG_HOST: &str = "https://eu.i.posthog.com";
const INTERNAL_GENERATION_PROPERTY: &str = "_voicetypr_consent_generation";

#[cfg(debug_assertions)]
const POSTHOG_PROJECT_TOKEN: Option<&str> = None;
#[cfg(not(debug_assertions))]
const POSTHOG_PROJECT_TOKEN: Option<&str> = option_env!("POSTHOG_PROJECT_TOKEN");

#[derive(Debug)]
struct RuntimeState {
    enabled: bool,
    generation: u64,
    install_id: Option<String>,
}

static RUNTIME: LazyLock<RwLock<RuntimeState>> = LazyLock::new(|| {
    RwLock::new(RuntimeState {
        enabled: false,
        generation: 1,
        install_id: None,
    })
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredAnalyticsConsent {
    pub enabled: bool,
    pub install_id: Option<String>,
    pub consent_required: bool,
}

impl StoredAnalyticsConsent {
    pub fn effective_enabled(&self) -> bool {
        self.enabled && !self.consent_required && self.install_id.is_some()
    }
}

pub fn read_consent(identifier: &str) -> StoredAnalyticsConsent {
    match settings_store_path(identifier) {
        Some(path) => read_consent_from_path(&path),
        None => StoredAnalyticsConsent {
            enabled: ANALYTICS_DEFAULT_ENABLED,
            install_id: None,
            consent_required: true,
        },
    }
}

fn settings_store_path(identifier: &str) -> Option<PathBuf> {
    dirs::data_dir().map(|dir| dir.join(identifier).join(SETTINGS_STORE_FILE))
}

pub fn read_consent_from_path(path: &Path) -> StoredAnalyticsConsent {
    let value = std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    consent_from_value(value.as_ref())
}

pub(crate) fn consent_from_value(value: Option<&Value>) -> StoredAnalyticsConsent {
    let version = value
        .and_then(|root| root.get(KEY_PRIVACY_CONSENT_VERSION))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let consent_required = version < PRIVACY_CONSENT_VERSION;
    let enabled = crate::telemetry::migrated_consent(value);
    let install_id = value
        .and_then(|root| {
            root.get(KEY_ANALYTICS_INSTALL_ID)
                .or_else(|| root.get(crate::telemetry::KEY_TELEMETRY_INSTALL_ID))
        })
        .and_then(Value::as_str)
        .and_then(|value| uuid::Uuid::parse_str(value).ok())
        .map(|value| value.to_string());

    StoredAnalyticsConsent {
        enabled,
        install_id,
        consent_required,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolishPreset {
    PersonalDictation,
    CleanDictation,
    Writing,
    Notes,
    Message,
    Code,
}

impl PolishPreset {
    const fn as_str(self) -> &'static str {
        match self {
            Self::PersonalDictation => "personal_dictation",
            Self::CleanDictation => "clean_dictation",
            Self::Writing => "writing",
            Self::Notes => "notes",
            Self::Message => "message",
            Self::Code => "code",
        }
    }
}

impl From<crate::ai::prompts::EnhancementPreset> for PolishPreset {
    fn from(preset: crate::ai::prompts::EnhancementPreset) -> Self {
        match preset {
            crate::ai::prompts::EnhancementPreset::PersonalDictation => Self::PersonalDictation,
            crate::ai::prompts::EnhancementPreset::CleanDictation => Self::CleanDictation,
            crate::ai::prompts::EnhancementPreset::Writing => Self::Writing,
            crate::ai::prompts::EnhancementPreset::Notes => Self::Notes,
            crate::ai::prompts::EnhancementPreset::Message => Self::Message,
            crate::ai::prompts::EnhancementPreset::Code => Self::Code,
        }
    }
}

pub fn is_available() -> bool {
    POSTHOG_PROJECT_TOKEN.is_some_and(|token| !token.trim().is_empty())
}

pub fn is_enabled() -> bool {
    RUNTIME.read().enabled
}

/// Initializes the release-only PostHog client. The client exists while opted
/// out so a later opt-in is immediately effective, but every event still passes
/// through the generation-aware consent gate and strict allowlist.
pub fn init(consent: StoredAnalyticsConsent) {
    configure_runtime(
        consent.effective_enabled() && is_available(),
        consent.install_id,
    );

    let Some(token) = POSTHOG_PROJECT_TOKEN.filter(|token| !token.trim().is_empty()) else {
        return;
    };

    let mut options = ClientOptionsBuilder::default();
    options
        .api_key(token.to_string())
        .host(POSTHOG_HOST)
        .is_server(false)
        .request_timeout_seconds(5)
        // A serialized retry body cannot be rechecked after consent revocation.
        // One attempt leaves only an HTTP request that already started.
        .max_capture_attempts(1)
        .flush_at(20)
        .max_batch_size(20)
        .max_queue_size(256)
        .flush_interval_ms(5_000)
        .shutdown_timeout_ms(2_000)
        .error_tracking(
            posthog_rs::ErrorTrackingOptionsBuilder::default()
                .capture_panics(true)
                .in_app_exclude_paths(vec!["/.cargo/".into(), "/rustc/".into(), "registry".into()])
                .build()
                .expect("static error tracking options"),
        )
        .before_send(scrub_event);
    let Ok(options) = options.build() else {
        log::warn!("Product analytics client configuration was rejected");
        return;
    };
    // Default Rust panic printing can include arbitrary payload text. Preserve
    // only a fixed local notice, then install SDK capture plus our coded bridge.
    std::panic::set_hook(Box::new(|_| eprintln!("Application panic")));
    if posthog_rs::init_global(options).is_ok() {
        crate::telemetry::install_coded_panic_hook();
    }
}

/// Enables analytics with a persisted anonymous installation id. Call only
/// after the store write succeeds.
pub fn enable(install_id: String) {
    let mut state = RUNTIME.write();
    state.install_id = Some(install_id);
    state.enabled = is_available();
}

/// Stops new egress, invalidates queued events, and forgets the in-memory id.
/// The store command deletes the persisted id separately.
pub fn disable() {
    revoke_with_flush(posthog_rs::flush);
}

fn revoke_with_flush(flush: impl FnOnce()) {
    let mut state = RUNTIME.write();
    state.enabled = false;
    state.generation = state.generation.wrapping_add(1);
    state.install_id = None;
    drop(state);
    crate::observability::clear_peeks();
    // The SDK has no pre-HTTP hook. Drain synchronously while the gate is off:
    // buffered events are rejected by before_send; a batch already prepared
    // by the worker can finish its single attempt (bounded by request timeout).
    flush();
}

pub(crate) fn consent_epoch() -> Option<u64> {
    let state = RUNTIME.read();
    state.enabled.then_some(state.generation)
}

fn configure_runtime(enabled: bool, install_id: Option<String>) {
    let mut state = RUNTIME.write();
    state.enabled = enabled && install_id.is_some();
    state.install_id = if state.enabled { install_id } else { None };
}

pub fn shutdown() {
    crate::observability::flush_peeks();
    posthog_rs::shutdown();
}

const SDK_ENRICHMENT_KEYS: &[&str] = &[
    "$os",
    "$os_version",
    "$lib",
    "$lib_version",
    "$lib_version__major",
    "$lib_version__minor",
    "$lib_version__patch",
];

fn scrub_event(mut event: Event) -> Option<Event> {
    // Exactly the enrichment applied by pinned posthog-rs 0.22 V0 pipeline.
    // Never accept an arbitrary dollar-prefixed property.
    for key in SDK_ENRICHMENT_KEYS {
        event.remove_prop(key);
    }
    if event.event_name() == "$exception" {
        return crate::telemetry::scrub_exception_event(event);
    }
    let generation = event
        .properties()
        .get(INTERNAL_GENERATION_PROPERTY)
        .and_then(Value::as_u64)?;
    let state = RUNTIME.read();
    if !state.enabled || generation != state.generation {
        return None;
    }
    drop(state);
    event.remove_prop(INTERNAL_GENERATION_PROPERTY);

    let trace_id = event
        .properties()
        .get("dictation_id")
        .and_then(Value::as_str)
        .and_then(|id| uuid::Uuid::parse_str(id).ok())
        .filter(|id| id.get_version_num() == 4);
    event.remove_prop("dictation_id");
    let dynamic = validated_dynamic_properties(&event)?;
    let keys: Vec<String> = event.properties().keys().cloned().collect();
    for key in keys {
        event.remove_prop(&key);
    }

    let _ = event.insert_prop("$process_person_profile", false);
    let _ = event.insert_prop("$geoip_disable", true);
    let _ = event.insert_prop("app_version", env!("CARGO_PKG_VERSION"));
    let _ = event.insert_prop("release_channel", RELEASE_CHANNEL);
    let _ = event.insert_prop("os", std::env::consts::OS);
    let _ = event.insert_prop("arch", std::env::consts::ARCH);
    if let Some(id) = trace_id {
        let _ = event.insert_prop("dictation_id", id.to_string());
    }
    for (key, value) in dynamic {
        let _ = event.insert_prop(key, value);
    }
    Some(event)
}

fn validated_dynamic_properties(event: &Event) -> Option<Vec<(&'static str, Value)>> {
    if crate::observability::schema(event.event_name()).is_some() {
        return crate::observability::validated(event);
    }
    let properties = event.properties();
    let string = |key: &str| properties.get(key).and_then(Value::as_str);
    let allowed = |value: &str, values: &[&str]| values.contains(&value);

    match event.event_name() {
        "app_started" | "onboarding.completed" | "recording.started" => Some(Vec::new()),
        "recording.stopped" => match string("duration_bucket") {
            Some(value) if allowed(value, DURATION_BUCKETS) => {
                Some(vec![("duration_bucket", Value::String(value.to_string()))])
            }
            None => Some(Vec::new()),
            _ => None,
        },
        "transcription.stage_finished" => {
            let stage = string("stage")?;
            let outcome = string("outcome")?;
            let duration = string("duration_bucket")?;
            if !allowed(stage, &["decode", "formatting", "delivery"])
                || !allowed(outcome, &["succeeded", "failed", "cancelled"])
                || !allowed(duration, DURATION_BUCKETS)
            {
                return None;
            }
            let mut safe = vec![
                ("stage", Value::String(stage.to_string())),
                ("outcome", Value::String(outcome.to_string())),
                ("duration_bucket", Value::String(duration.to_string())),
            ];
            if let Some(engine) = string("engine") {
                if !allowed(engine, &["whisper", "parakeet", "cloud", "remote"]) {
                    return None;
                }
                safe.push(("engine", Value::String(engine.to_string())));
            }
            Some(safe)
        }
        "polish.finished" => {
            let outcome = string("outcome")?;
            let preset = string("preset")?;
            let provider = string("provider")?;
            let model = string("model")?;
            let attempted = event.properties().get("attempted")?.as_bool()?;
            let expected_attempted = matches!(outcome, "applied" | "unchanged" | "fallback");
            if !allowed(
                outcome,
                &["disabled", "skipped", "applied", "unchanged", "fallback"],
            ) || !allowed(
                preset,
                &[
                    "personal_dictation",
                    "clean_dictation",
                    "writing",
                    "notes",
                    "message",
                    "code",
                ],
            ) || attempted != expected_attempted
                || safe_provider_id(provider) != provider
                || safe_model_id(provider, model) != model
            {
                return None;
            }
            Some(vec![
                ("outcome", Value::String(outcome.to_string())),
                ("attempted", Value::Bool(attempted)),
                ("preset", Value::String(preset.to_string())),
                ("provider", Value::String(provider.to_string())),
                ("model", Value::String(model.to_string())),
            ])
        }
        "command_mode_completed" => Some(vec![(
            "success",
            Value::Bool(properties.get("success")?.as_bool()?),
        )]),
        "dictation_completed" => {
            const DYNAMIC_KEYS: &[&str] = &[
                "start_source",
                "mode",
                "start_card_shown",
                "island_start_details",
                "language",
                "polish_skip_used",
                "polish_guard_reason",
                "polish_keep_words",
                "polish_style",
                "recovery_kind",
                "recovery_resolution",
                "focus_safe",
                "outcome",
                "engine",
                "model",
                "transport",
                "live_preview",
                "recording_ms",
                "start_to_first_audio_ms",
                "stop_to_text_ms",
                "text_to_landing_ms",
                "landing_to_posted_ms",
                "stop_to_posted_ms",
                "delivery_outcome",
                "parakeet_cold_load_ms",
                "parakeet_cold_load_after_whisper",
                "post_roll_speech_detected",
                "post_roll_interrupted",
                "words_bucket",
                "polish",
                "paste",
                "app_category",
            ];
            const BASE_KEYS: &[&str] = &[
                "$process_person_profile",
                "$geoip_disable",
                "app_version",
                "release_channel",
                "os",
                "arch",
                INTERNAL_GENERATION_PROPERTY,
            ];
            let trace_key = |key: &str| {
                crate::observability::COMPLETION_SCHEMA
                    .iter()
                    .any(|(known, _)| *known == key)
                    || crate::observability::COMPLETION_STAGES.contains(&key)
            };
            if properties.keys().any(|key| {
                !DYNAMIC_KEYS.contains(&key.as_str())
                    && !BASE_KEYS.contains(&key.as_str())
                    && !trace_key(key)
            }) {
                return None;
            }
            let outcome = string("outcome")?;
            let engine = string("engine")?;
            let model = string("model")?;
            let transport = string("transport")?;
            let words_bucket = string("words_bucket")?;
            let polish = string("polish")?;
            let paste = string("paste")?;
            let delivery_outcome = string("delivery_outcome")?;
            let app_category = string("app_category")?;
            let engine_kind = match engine {
                "whisper" => EngineKind::Whisper,
                "parakeet" => EngineKind::Parakeet,
                "cloud" => EngineKind::Cloud,
                "remote" => EngineKind::Remote,
                _ => return None,
            };
            if !allowed(
                outcome,
                &["delivered", "no_speech", "empty", "failed", "cancelled"],
            ) || safe_dictation_model(engine_kind, model) != model
                || !allowed(
                    transport,
                    &["local", "ws", "rest", "rest_fallback", "remote"],
                )
                || !allowed(
                    words_bucket,
                    &["0", "1_5", "6_20", "21_60", "61_200", "gt_200"],
                )
                || !allowed(
                    polish,
                    &["disabled", "skipped", "applied", "unchanged", "fallback"],
                )
                || !allowed(paste, &["succeeded", "failed", "skipped"])
                || !allowed(
                    delivery_outcome,
                    &[
                        "pasted",
                        "copied",
                        "held",
                        "discarded",
                        "cancelled",
                        "failed",
                        "not_attempted",
                    ],
                )
                || !allowed(
                    app_category,
                    &[
                        "ai_apps", "chat", "email", "docs", "code", "terminal", "social", "notes",
                        "browser", "other",
                    ],
                )
            {
                return None;
            }
            let boolean = |key: &str| properties.get(key)?.as_bool();
            let integer =
                |key: &str, max: u64| properties.get(key)?.as_u64().filter(|value| *value <= max);
            let live_preview = boolean("live_preview")?;
            let recording_ms = integer("recording_ms", 600_000)?;
            if recording_ms % 10 != 0 {
                return None;
            }
            let stop_to_text_ms = integer("stop_to_text_ms", 600_000)?;
            let optional_ms = |key: &str| -> Option<Option<u64>> {
                if properties.contains_key(key) {
                    integer(key, 600_000).map(Some)
                } else {
                    Some(None)
                }
            };
            let text_to_landing_ms = optional_ms("text_to_landing_ms")?;
            let landing_to_posted_ms = optional_ms("landing_to_posted_ms")?;
            let stop_to_posted_ms = optional_ms("stop_to_posted_ms")?;
            if matches!(stop_to_posted_ms, Some(posted) if posted < stop_to_text_ms)
                || (landing_to_posted_ms.is_some()
                    && (text_to_landing_ms.is_none() || stop_to_posted_ms.is_none()))
                || (stop_to_posted_ms.is_some()
                    && (text_to_landing_ms.is_none() || landing_to_posted_ms.is_none()))
            {
                return None;
            }
            let speech_detected = boolean("post_roll_speech_detected")?;
            let interrupted = boolean("post_roll_interrupted")?;
            let mut safe = vec![
                ("outcome", Value::String(outcome.to_string())),
                ("engine", Value::String(engine.to_string())),
                ("model", Value::String(model.to_string())),
                ("transport", Value::String(transport.to_string())),
                ("live_preview", Value::Bool(live_preview)),
                ("recording_ms", Value::from(recording_ms)),
                ("stop_to_text_ms", Value::from(stop_to_text_ms)),
                ("post_roll_speech_detected", Value::Bool(speech_detected)),
                ("post_roll_interrupted", Value::Bool(interrupted)),
                ("words_bucket", Value::String(words_bucket.to_string())),
                ("polish", Value::String(polish.to_string())),
                ("paste", Value::String(paste.to_string())),
                (
                    "delivery_outcome",
                    Value::String(delivery_outcome.to_string()),
                ),
                ("app_category", Value::String(app_category.to_string())),
            ];
            for (key, value) in [
                ("text_to_landing_ms", text_to_landing_ms),
                ("landing_to_posted_ms", landing_to_posted_ms),
                ("stop_to_posted_ms", stop_to_posted_ms),
            ] {
                if let Some(value) = value {
                    safe.push((key, Value::from(value)));
                }
            }
            if properties.contains_key("start_to_first_audio_ms") {
                safe.push((
                    "start_to_first_audio_ms",
                    Value::from(integer("start_to_first_audio_ms", 10_000)?),
                ));
            }
            match (
                properties.contains_key("parakeet_cold_load_ms"),
                properties.contains_key("parakeet_cold_load_after_whisper"),
            ) {
                (true, true) => safe.extend([
                    (
                        "parakeet_cold_load_ms",
                        Value::from(integer(
                            "parakeet_cold_load_ms",
                            crate::observability::PARAKEET_COLD_LOAD_MAX_MS,
                        )?),
                    ),
                    (
                        "parakeet_cold_load_after_whisper",
                        Value::Bool(boolean("parakeet_cold_load_after_whisper")?),
                    ),
                ]),
                (false, false) => {}
                _ => return None,
            }
            for (key, vocabulary) in crate::observability::COMPLETION_SCHEMA {
                if let Some(value) = properties.get(*key) {
                    if vocabulary.is_empty() {
                        value.as_bool()?;
                    } else if !vocabulary.contains(&value.as_str()?) {
                        return None;
                    }
                    safe.push((*key, value.clone()));
                }
            }
            for key in crate::observability::COMPLETION_STAGES {
                if properties.contains_key(*key) {
                    safe.push((
                        *key,
                        Value::from(integer(key, crate::observability::STAGE_MAX_MS)?),
                    ));
                }
            }
            Some(safe)
        }
        _ => None,
    }
}

const DURATION_BUCKETS: &[&str] = &[
    "lt_500ms",
    "500_1499ms",
    "1500_4999ms",
    "5000_14999ms",
    "15000_59999ms",
    "gte_60000ms",
];

pub fn install_id() -> Option<String> {
    let state = RUNTIME.read();
    if state.enabled {
        state.install_id.clone()
    } else {
        None
    }
}
