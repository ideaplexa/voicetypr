//! Thin glue from the recorder tap to TinyASR's live session in `tinyasr::live`.

use super::*;
use crate::tinyasr::{live, manager};

/// A headless take has no preview to show, and keeps the plain batch decode.
fn sink_eligible(
    tap: bool,
    engine: bool,
    live_preview_mode: bool,
    headless: bool,
    config: &RecordingConfig,
) -> bool {
    tap && engine
        && live_preview_mode
        && !headless
        && config.current_engine == "tinyasr"
        && config.transcription_task == TRANSCRIPTION_TASK_TRANSCRIBE
}

pub(in crate::commands::audio) fn sink_factory(
    app: &AppHandle,
    config: &RecordingConfig,
    (tap, engine, live_preview_mode): (bool, bool, bool),
    recording_generation: u64,
    display: PreviewDisplayPolicy,
) -> Option<StreamTapSinkFactory> {
    let headless = crate::recording::headless::is(recording_generation);
    if !sink_eligible(tap, engine, live_preview_mode, headless, config) {
        return None;
    }
    // Too hot for optional work: the take decodes its recording.
    crate::runtime_pressure::power().preview_multiplier()?;
    let dir = manager::root(app).ok()?;
    let requested = match config.speech_language.trim() {
        "" => "auto",
        language => language,
    }
    .to_owned();
    let spoken = config.spoken_languages.clone();
    let app = app.clone();
    Some(Arc::new(move |sample_rate, channels| {
        let gate = Arc::new(Mutex::new(StreamSessionGate::new(recording_generation)));
        let (emit_app, display) = (app.clone(), display.clone());
        let emit = Arc::new(move |event: TranscriptionStreamEvent| {
            // A cancel must still reach the pill after the take is abandoned.
            let cancelled = matches!(event, TranscriptionStreamEvent::Cancelled { .. });
            if cancelled || !recording_generation_is_stale(recording_generation) {
                emit_stream_event_with_display(&emit_app, &gate, event, &display);
            }
        });
        let vocabulary_app = app.clone();
        let packs = live::Packs::new(dir.clone(), spoken.clone(), move || {
            crate::writing::vocabulary_scope::load(&vocabulary_app, Some(recording_generation))
                .unwrap_or_default()
        });
        let language_app = app.clone();
        let language = Arc::new(move |language: &str| {
            if recording_generation_is_stale(recording_generation) {
                return;
            }
            if let Err(error) = emit_to_window(
                &language_app,
                "pill",
                "dictation-language",
                serde_json::json!({ "generation": recording_generation, "language": language }),
            ) {
                log::warn!("Failed to emit dictation language: {error}");
            }
        });
        let format = (sample_rate, channels);
        live::open(
            recording_generation,
            &requested,
            packs,
            format,
            emit,
            language,
        )
        .map(|sink| Box::new(sink) as Box<dyn StreamTapSink>)
    }))
}

#[cfg(test)]
#[path = "audio_preview_tinyasr_tests.rs"]
mod tests;
