use posthog_rs::Event;
use serde_json::Value;

use super::RUNTIME;

pub(crate) fn exception_options(
    code: &str,
    generation: Option<u64>,
) -> Option<posthog_rs::CaptureExceptionOptions> {
    if generation.is_some_and(crate::recording::headless::is) {
        return None;
    }
    let state = RUNTIME.read();
    if !state.enabled {
        return None;
    }
    let mut options = posthog_rs::CaptureExceptionOptions::new()
        .distinct_id(state.install_id.clone()?)
        .fingerprint(code)
        .level("error")
        .property("code", code)
        .ok()?
        .property("_voicetypr_consent_generation", state.generation)
        .ok()?;
    if let Some(id) = generation.and_then(crate::observability::trace_id) {
        options = options.property("dictation_id", id).ok()?;
    }
    Some(options)
}
pub(crate) fn exception_allowed(event: &Event) -> bool {
    let state = RUNTIME.read();
    state.enabled
        && event
            .properties()
            .get("_voicetypr_consent_generation")
            .and_then(Value::as_u64)
            .is_some_and(|generation| generation == state.generation)
}
