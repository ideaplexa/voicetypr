use posthog_rs::Event;

use crate::release_channel::RELEASE_CHANNEL;

use super::events::{insert_event_properties, ProductEvent};
#[cfg(test)]
use super::mock_sink;
use super::{INTERNAL_GENERATION_PROPERTY, RUNTIME};

pub fn capture(event: ProductEvent) {
    capture_at(
        event,
        crate::commands::audio::current_recording_generation(),
    );
}
pub fn capture_at(event: ProductEvent, dictation_generation: u64) {
    capture_at_epoch(event, dictation_generation, None);
}

pub(crate) fn capture_at_epoch(event: ProductEvent, dictation_generation: u64, epoch: Option<u64>) {
    capture_with_trace(event, dictation_generation, epoch, None);
}

pub(crate) fn capture_with_trace(
    event: ProductEvent,
    dictation_generation: u64,
    epoch: Option<u64>,
    trace_id: Option<String>,
) {
    if !matches!(
        event,
        ProductEvent::CommandModeCompleted { .. }
            | ProductEvent::AppStarted
            | ProductEvent::OnboardingCompleted
    ) && crate::observability::properties(dictation_generation)
        .iter()
        .any(|(key, value)| *key == "start_source" && value == "command_hotkey")
    {
        return;
    }
    #[cfg(test)]
    TEST_CAPTURES.with(|captures| {
        captures.borrow_mut().push((
            event.name().to_string(),
            dictation_generation,
            trace_id
                .clone()
                .or_else(|| crate::observability::trace_id(dictation_generation)),
        ))
    });
    if crate::recording::headless::is(dictation_generation) {
        return;
    }
    let (install_id, generation) = {
        let state = RUNTIME.read();
        if !state.enabled || epoch.is_some_and(|epoch| epoch != state.generation) {
            return;
        }
        let Some(install_id) = state.install_id.clone() else {
            return;
        };
        (install_id, state.generation)
    };

    let mut posthog_event = Event::new(event.name().to_string(), install_id);
    insert_base_properties(&mut posthog_event, generation);
    let completed = matches!(&event, ProductEvent::DictationCompleted { .. });
    insert_event_properties(&mut posthog_event, event);
    if completed {
        let Some(properties) = crate::observability::completion_properties(dictation_generation)
        else {
            return;
        };
        for (key, value) in properties {
            let _ = posthog_event.insert_prop(key, value);
        }
    }
    if let Some(id) = trace_id.or_else(|| crate::observability::trace_id(dictation_generation)) {
        let _ = posthog_event.insert_prop("dictation_id", id);
    }
    #[cfg(test)]
    if mock_sink::active() {
        mock_sink::enqueue(posthog_event);
        return;
    }
    posthog_rs::capture(posthog_event);
}

#[cfg(test)]
thread_local! {
    static TEST_CAPTURES: std::cell::RefCell<Vec<(String, u64, Option<String>)>> = const { std::cell::RefCell::new(Vec::new()) };
}
#[cfg(test)]
pub(crate) fn take_test_captures() -> Vec<(String, u64, Option<String>)> {
    TEST_CAPTURES.with(|captures| std::mem::take(&mut *captures.borrow_mut()))
}

pub(super) fn insert_base_properties(event: &mut Event, generation: u64) {
    let _ = event.insert_prop("$process_person_profile", false);
    let _ = event.insert_prop("$geoip_disable", true);
    let _ = event.insert_prop("app_version", env!("CARGO_PKG_VERSION"));
    let _ = event.insert_prop("release_channel", RELEASE_CHANNEL);
    let _ = event.insert_prop("os", std::env::consts::OS);
    let _ = event.insert_prop("arch", std::env::consts::ARCH);
    let _ = event.insert_prop(INTERNAL_GENERATION_PROPERTY, generation);
}
