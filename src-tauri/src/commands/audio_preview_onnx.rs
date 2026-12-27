//! Thin Windows x64 glue from the recorder tap to the portable ONNX preview in
//! `parakeet::live_preview`.

use super::*;

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
pub(super) fn sink_factory(
    app: &AppHandle,
    config: &RecordingConfig,
    recording_generation: u64,
    display: PreviewDisplayPolicy,
) -> Option<StreamTapSinkFactory> {
    let engine = app
        .try_state::<ParakeetManager>()?
        .preview_engine(app, &config.current_model)?;
    let app = app.clone();
    Some(Arc::new(move |sample_rate, channels| {
        let app = app.clone();
        let display = display.clone();
        let gate = Arc::new(Mutex::new(StreamSessionGate::new(recording_generation)));
        let emit = Arc::new(move |event: TranscriptionStreamEvent| {
            // A cancel must still reach the pill after the take is abandoned.
            let cancelled = matches!(event, TranscriptionStreamEvent::Cancelled { .. });
            if cancelled || !recording_generation_is_stale(recording_generation) {
                emit_stream_event_with_display(&app, &gate, event, &display);
            }
        });
        crate::parakeet::live_preview::open(
            recording_generation,
            engine.clone(),
            sample_rate,
            channels,
            emit,
        )
        .map(|sink| Box::new(sink) as Box<dyn StreamTapSink>)
    }))
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
pub(super) fn sink_factory(
    _app: &AppHandle,
    _config: &RecordingConfig,
    _recording_generation: u64,
    _display: PreviewDisplayPolicy,
) -> Option<StreamTapSinkFactory> {
    None
}
