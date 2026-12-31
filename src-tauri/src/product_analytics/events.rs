use posthog_rs::Event;

use super::PolishPreset;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JourneyStage {
    Decode,
    Formatting,
    Delivery,
}

impl JourneyStage {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Decode => "decode",
            Self::Formatting => "formatting",
            Self::Delivery => "delivery",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JourneyOutcome {
    Succeeded,
    Failed,
    Cancelled,
}

impl JourneyOutcome {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineKind {
    TinyAsr,
    Whisper,
    Parakeet,
    Cloud,
    Remote,
}

impl EngineKind {
    pub(super) fn parse(value: &str) -> Option<Self> {
        [
            Self::TinyAsr,
            Self::Whisper,
            Self::Parakeet,
            Self::Cloud,
            Self::Remote,
        ]
        .into_iter()
        .find(|e| e.as_str() == value)
    }
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::TinyAsr => "tinyasr",
            Self::Whisper => "whisper",
            Self::Parakeet => "parakeet",
            Self::Cloud => "cloud",
            Self::Remote => "remote",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolishOutcome {
    Disabled,
    Skipped,
    Applied,
    Unchanged,
    Fallback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DictationOutcome {
    Delivered,
    NoSpeech,
    Empty,
    Failed,
    Cancelled,
}

impl DictationOutcome {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Delivered => "delivered",
            Self::NoSpeech => "no_speech",
            Self::Empty => "empty",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DictationTransport {
    Local,
    Ws,
    Rest,
    RestFallback,
    Remote,
}

impl DictationTransport {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Ws => "ws",
            Self::Rest => "rest",
            Self::RestFallback => "rest_fallback",
            Self::Remote => "remote",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DictationPaste {
    Succeeded,
    Failed,
    Skipped,
}

impl DictationPaste {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryOutcome {
    Pasted,
    Copied,
    Held,
    Discarded,
    Cancelled,
    Failed,
    NotAttempted,
}

impl DeliveryOutcome {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Pasted => "pasted",
            Self::Copied => "copied",
            Self::Held => "held",
            Self::Discarded => "discarded",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
            Self::NotAttempted => "not_attempted",
        }
    }
}

/// Only typed, content-free facts may cross into the event builder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DictationFacts {
    pub outcome: DictationOutcome,
    pub engine: EngineKind,
    pub model: String,
    pub transport: DictationTransport,
    pub live_preview: bool,
    pub recording_ms: u64,
    pub start_to_first_audio_ms: Option<u64>,
    pub stop_to_text_ms: u64,
    pub text_to_landing_ms: Option<u64>,
    pub landing_to_posted_ms: Option<u64>,
    pub stop_to_posted_ms: Option<u64>,
    pub delivery_outcome: DeliveryOutcome,
    pub post_roll_speech_detected: bool,
    pub post_roll_interrupted: bool,
    pub words: usize,
    pub polish: PolishOutcome,
    pub paste: DictationPaste,
    pub app_category: crate::writing::AppCategory,
}

pub fn build_dictation_completed(facts: DictationFacts) -> ProductEvent {
    ProductEvent::DictationCompleted {
        outcome: facts.outcome,
        engine: facts.engine,
        model: safe_dictation_model(facts.engine, &facts.model),
        transport: facts.transport,
        live_preview: facts.live_preview,
        recording_ms: ((facts.recording_ms.min(600_000) + 5) / 10 * 10).min(600_000),
        start_to_first_audio_ms: facts.start_to_first_audio_ms.map(|ms| ms.min(10_000)),
        stop_to_text_ms: facts.stop_to_text_ms.min(600_000),
        text_to_landing_ms: facts.text_to_landing_ms.map(|ms| ms.min(600_000)),
        landing_to_posted_ms: facts.landing_to_posted_ms.map(|ms| ms.min(600_000)),
        stop_to_posted_ms: facts.stop_to_posted_ms.map(|ms| ms.min(600_000)),
        delivery_outcome: facts.delivery_outcome,
        post_roll_speech_detected: facts.post_roll_speech_detected,
        post_roll_interrupted: facts.post_roll_interrupted,
        words_bucket: words_bucket(facts.words),
        polish: facts.polish,
        paste: facts.paste,
        app_category: facts.app_category,
    }
}

pub(super) fn words_bucket(words: usize) -> &'static str {
    match words {
        0 => "0",
        1..=5 => "1_5",
        6..=20 => "6_20",
        21..=60 => "21_60",
        61..=200 => "61_200",
        _ => "gt_200",
    }
}

pub(super) fn safe_dictation_model(engine: EngineKind, model: &str) -> String {
    let known = match engine {
        EngineKind::TinyAsr => (model == "tinyasr").then_some("tinyasr"),
        EngineKind::Whisper => matches!(
            model,
            "base.en" | "small.en" | "large-v3" | "large-v3-turbo"
        )
        .then_some(model),
        EngineKind::Parakeet => crate::parakeet::models::AVAILABLE_MODELS
            .iter()
            .any(|entry| entry.id == model)
            .then_some(model),
        EngineKind::Cloud => crate::cloud_stt::CloudProvider::ALL
            .iter()
            .find_map(|provider| provider.model_by_id(model))
            .map(|entry| entry.id),
        EngineKind::Remote => None,
    };
    known.unwrap_or("other").to_string()
}

impl PolishOutcome {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Skipped => "skipped",
            Self::Applied => "applied",
            Self::Unchanged => "unchanged",
            Self::Fallback => "fallback",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProductEvent {
    CommandModeCompleted {
        success: bool,
    },
    AppStarted,
    Observability {
        name: &'static str,
        properties: Vec<(&'static str, Value)>,
    },
    OnboardingCompleted,
    RecordingStarted,
    RecordingStopped {
        duration_ms: Option<u64>,
    },
    StageFinished {
        stage: JourneyStage,
        outcome: JourneyOutcome,
        duration_ms: u64,
        engine: Option<EngineKind>,
    },
    PolishFinished {
        outcome: PolishOutcome,
        preset: PolishPreset,
        provider_id: String,
        model_id: String,
    },
    DictationCompleted {
        outcome: DictationOutcome,
        engine: EngineKind,
        model: String,
        transport: DictationTransport,
        live_preview: bool,
        recording_ms: u64,
        start_to_first_audio_ms: Option<u64>,
        stop_to_text_ms: u64,
        text_to_landing_ms: Option<u64>,
        landing_to_posted_ms: Option<u64>,
        stop_to_posted_ms: Option<u64>,
        delivery_outcome: DeliveryOutcome,
        post_roll_speech_detected: bool,
        post_roll_interrupted: bool,
        words_bucket: &'static str,
        polish: PolishOutcome,
        paste: DictationPaste,
        app_category: crate::writing::AppCategory,
    },
}

impl ProductEvent {
    pub(super) const fn name(&self) -> &'static str {
        match self {
            Self::CommandModeCompleted { .. } => "command_mode_completed",
            Self::AppStarted => "app_started",
            Self::Observability { name, .. } => name,
            Self::OnboardingCompleted => "onboarding.completed",
            Self::RecordingStarted => "recording.started",
            Self::RecordingStopped { .. } => "recording.stopped",
            Self::StageFinished { .. } => "transcription.stage_finished",
            Self::PolishFinished { .. } => "polish.finished",
            Self::DictationCompleted { .. } => "dictation_completed",
        }
    }
}

pub(super) fn insert_event_properties(event: &mut Event, product_event: ProductEvent) {
    match product_event {
        ProductEvent::Observability { properties, .. } => {
            for (key, value) in properties {
                let _ = event.insert_prop(key, value);
            }
        }
        ProductEvent::CommandModeCompleted { success } => {
            let _ = event.insert_prop("success", success);
        }
        ProductEvent::AppStarted => {
            for (key, value) in crate::observability::startup_properties() {
                let _ = event.insert_prop(key, value);
            }
        }
        ProductEvent::OnboardingCompleted | ProductEvent::RecordingStarted => {}
        ProductEvent::RecordingStopped { duration_ms } => {
            if let Some(duration_ms) = duration_ms {
                let _ = event.insert_prop("duration_bucket", duration_bucket(duration_ms));
            }
        }
        ProductEvent::StageFinished {
            stage,
            outcome,
            duration_ms,
            engine,
        } => {
            let _ = event.insert_prop("stage", stage.as_str());
            let _ = event.insert_prop("outcome", outcome.as_str());
            let _ = event.insert_prop("duration_bucket", duration_bucket(duration_ms));
            if let Some(engine) = engine {
                let _ = event.insert_prop("engine", engine.as_str());
            }
        }
        ProductEvent::PolishFinished {
            outcome,
            preset,
            provider_id,
            model_id,
        } => {
            let provider = safe_provider_id(&provider_id);
            let model = safe_model_id(&provider, &model_id);
            let attempted = matches!(
                outcome,
                PolishOutcome::Applied | PolishOutcome::Unchanged | PolishOutcome::Fallback
            );
            let _ = event.insert_prop("outcome", outcome.as_str());
            let _ = event.insert_prop("attempted", attempted);
            let _ = event.insert_prop("preset", preset.as_str());
            let _ = event.insert_prop("provider", provider);
            let _ = event.insert_prop("model", model);
        }
        ProductEvent::DictationCompleted {
            outcome,
            engine,
            model,
            transport,
            live_preview,
            recording_ms,
            start_to_first_audio_ms,
            stop_to_text_ms,
            text_to_landing_ms,
            landing_to_posted_ms,
            stop_to_posted_ms,
            delivery_outcome,
            post_roll_speech_detected,
            post_roll_interrupted,
            words_bucket,
            polish,
            paste,
            app_category,
        } => {
            let _ = event.insert_prop("outcome", outcome.as_str());
            let _ = event.insert_prop("engine", engine.as_str());
            let _ = event.insert_prop("model", model);
            let _ = event.insert_prop("transport", transport.as_str());
            let _ = event.insert_prop("live_preview", live_preview);
            let _ = event.insert_prop("recording_ms", recording_ms);
            if let Some(value) = start_to_first_audio_ms {
                let _ = event.insert_prop("start_to_first_audio_ms", value);
            }
            let _ = event.insert_prop("stop_to_text_ms", stop_to_text_ms);
            if let Some(value) = text_to_landing_ms {
                let _ = event.insert_prop("text_to_landing_ms", value);
            }
            if let Some(value) = landing_to_posted_ms {
                let _ = event.insert_prop("landing_to_posted_ms", value);
            }
            if let Some(value) = stop_to_posted_ms {
                let _ = event.insert_prop("stop_to_posted_ms", value);
            }
            let _ = event.insert_prop("delivery_outcome", delivery_outcome.as_str());
            let _ = event.insert_prop("post_roll_speech_detected", post_roll_speech_detected);
            let _ = event.insert_prop("post_roll_interrupted", post_roll_interrupted);
            let _ = event.insert_prop("words_bucket", words_bucket);
            let _ = event.insert_prop("polish", polish.as_str());
            let _ = event.insert_prop("paste", paste.as_str());
            let _ = event.insert_prop("app_category", app_category.analytics_label());
        }
    }
}

pub(super) fn duration_bucket(duration_ms: u64) -> &'static str {
    match duration_ms {
        0..=499 => "lt_500ms",
        500..=1_499 => "500_1499ms",
        1_500..=4_999 => "1500_4999ms",
        5_000..=14_999 => "5000_14999ms",
        15_000..=59_999 => "15000_59999ms",
        _ => "gte_60000ms",
    }
}

pub(super) fn safe_provider_id(provider_id: &str) -> String {
    if matches!(provider_id, "none" | "unknown")
        || crate::ai::catalog::runtime_kind(provider_id).is_some()
    {
        provider_id.to_string()
    } else if provider_id.is_empty() {
        "none".to_string()
    } else {
        "unknown".to_string()
    }
}

pub(super) fn safe_model_id(provider_id: &str, model_id: &str) -> String {
    if model_id.is_empty() {
        return "automatic".to_string();
    }
    if matches!(model_id, "automatic" | "custom")
        || crate::ai::catalog::all_provider_models(provider_id)
            .into_iter()
            .any(|model| model.model_id == model_id)
    {
        model_id.to_string()
    } else {
        "custom".to_string()
    }
}
