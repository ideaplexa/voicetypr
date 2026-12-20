use posthog_rs::Event;
use serde_json::Value;

use super::capture::insert_base_properties;
use super::events::{
    duration_bucket, insert_event_properties, safe_model_id, safe_provider_id, words_bucket,
};
use super::*;

mod dictation;
mod event_validation;
mod event_worker;
mod failed_consent;
mod scrubber;

fn dictation_facts() -> DictationFacts {
    DictationFacts {
        outcome: DictationOutcome::Delivered,
        engine: EngineKind::Cloud,
        model: "stt-async-v6".to_string(),
        transport: DictationTransport::Ws,
        live_preview: true,
        recording_ms: 1_234,
        start_to_first_audio_ms: Some(120),
        stop_to_text_ms: 830,
        text_to_landing_ms: Some(40),
        landing_to_posted_ms: Some(95),
        stop_to_posted_ms: Some(965),
        delivery_outcome: DeliveryOutcome::Pasted,
        post_roll_speech_detected: false,
        post_roll_interrupted: false,
        words: 12,
        polish: PolishOutcome::Applied,
        paste: DictationPaste::Succeeded,
        app_category: crate::writing::AppCategory::Chat,
    }
}

fn dictation_event() -> Event {
    let mut event = Event::new("dictation_completed".to_string(), "install-id".to_string());
    insert_event_properties(&mut event, build_dictation_completed(dictation_facts()));
    event
}

fn event_with_trace_properties(pairs: &[(&'static str, Value)]) -> Event {
    let mut event = Event::new("dictation_completed".to_string(), "install-id".to_string());
    insert_event_properties(&mut event, build_dictation_completed(dictation_facts()));
    for (key, value) in pairs {
        event.insert_prop(*key, value.clone()).unwrap();
    }
    event
}

static CONSENT_TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

fn event_with_generation(name: &str, generation: u64) -> Event {
    let mut event = Event::new(name.to_string(), "install-id".to_string());
    insert_base_properties(&mut event, generation);
    event
}
