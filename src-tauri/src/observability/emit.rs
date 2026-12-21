use super::schema::validated;
use super::trace::Trace;
use posthog_rs::Event;
use serde_json::Value;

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
