use super::*;
use crate::commands::audio_preview_display::{PillStreamEventPayload, PreviewDisplayPolicy};

#[path = "audio_preview_cross.rs"]
pub(super) mod cross;
#[path = "audio_preview_onnx.rs"]
mod onnx;
#[cfg(test)]
#[path = "audio_preview_tests.rs"]
mod tests;
#[path = "audio_preview_tinyasr.rs"]
pub(super) mod tinyasr;

struct ParakeetPreviewStreamSink {
    app: AppHandle,
    handle: Arc<ParakeetStreamHandle>,
    session_id: u64,
    revision: Arc<AtomicU64>,
    gate: Arc<Mutex<StreamSessionGate>>,
    failed: bool,
}

impl ParakeetPreviewStreamSink {
    fn next_revision(&self) -> u64 {
        self.revision.fetch_add(1, AtomicOrdering::SeqCst) + 1
    }

    fn emit(&self, event: TranscriptionStreamEvent) {
        emit_stream_event(&self.app, &self.gate, event);
    }
}

impl StreamTapSink for ParakeetPreviewStreamSink {
    fn send_frame(&mut self, samples: &[i16]) {
        if let Err(error) = self.handle.send_chunk(samples) {
            log::warn!("Failed to enqueue Parakeet stream audio chunk: {}", error);
            if !std::mem::replace(&mut self.failed, true) {
                crate::commands::dictation_telemetry::preview_stream_failed(self.session_id);
            }
        }
    }

    // Preview only: the batch decode is authoritative and the island ignores
    // stream events once recording has ended, so the stop does not wait for the
    // preview final. The final still completes (a cancel would kill the sidecar),
    // overlapping normalize; the batch decode queues behind it for the sidecar.
    fn finalize(&mut self, dropped_frames: u64) -> Option<StreamTapFinal> {
        let handle = self.handle.clone();
        Some(StreamTapFinal::Parakeet(tauri::async_runtime::spawn(
            async move { handle.finalize_report(dropped_frames).await },
        )))
    }

    fn cancel(&mut self) {
        self.handle.cancel();
        self.emit(TranscriptionStreamEvent::Cancelled {
            session_id: self.session_id,
            revision: self.next_revision(),
        });
    }
}

pub(super) fn emit_stream_event(
    app: &AppHandle,
    gate: &Arc<Mutex<StreamSessionGate>>,
    event: TranscriptionStreamEvent,
) {
    emit_stream_event_with_display(app, gate, event, &PreviewDisplayPolicy::default());
}

/// As [`emit_stream_event`], with the take's cosmetic projection for the pill.
/// Everything before the window emit sees the raw event.
pub(super) fn emit_stream_event_with_display(
    app: &AppHandle,
    gate: &Arc<Mutex<StreamSessionGate>>,
    event: TranscriptionStreamEvent,
    display: &PreviewDisplayPolicy,
) {
    let admitted = gate
        .lock()
        .map(|mut gate| gate.admit(&event))
        .unwrap_or(crate::transcription::stream::Admit::StaleSession);
    if !matches!(admitted, crate::transcription::stream::Admit::Accept) {
        log::debug!("Dropping stale Parakeet stream event: {:?}", admitted);
        return;
    }
    if crate::recording::headless::preview_event(&event) {
        return;
    }
    if let TranscriptionStreamEvent::Partial {
        session_id,
        committed,
        ..
    } = &event
    {
        crate::ai::sentence_polish::on_committed_preview(app, *session_id, committed);
    }
    let payload = PillStreamEventPayload::new(event, display);
    if let Err(error) = emit_to_window(app, "pill", TRANSCRIPTION_STREAM_EVENT, payload) {
        log::warn!("Failed to emit Parakeet stream event: {}", error);
    }
}

/// Pure eligibility gate for [`build_parakeet_stream_sink_factory`], extracted so
/// the regular-mode-with-dev-flags regression — the missing `!live_preview_mode`
/// guard that let SlidingWindow produce a garbled preview — is unit-testable
/// without an `AppHandle<Wry>`. Mirrors the inline guards on the Whisper/Soniox/
/// Deepgram factories (all include `live_preview_mode`).
pub(super) fn parakeet_preview_sink_eligible(
    streaming_tap_enabled: bool,
    streaming_engine_enabled: bool,
    live_preview_mode: bool,
    headless: bool,
    config: &RecordingConfig,
) -> bool {
    streaming_tap_enabled
        && streaming_engine_enabled
        && live_preview_mode
        && !headless
        && config.current_engine == "parakeet"
        && !config.current_model.is_empty()
        && parakeet_preview_runs(
            std::env::consts::OS,
            std::env::consts::ARCH,
            &config.current_model,
            crate::onnx_runtime::require_cpu,
        )
}

/// Whether this machine previews a local Parakeet take of `model`: the sidecar
/// on macOS, and on Windows only an ONNX model on an admitted x64 CPU.
pub(super) fn parakeet_preview_runs(
    os: &str,
    arch: &str,
    model: &str,
    require_cpu: impl FnOnce() -> Result<(), &'static str>,
) -> bool {
    match os {
        "macos" => true,
        "windows" => {
            crate::parakeet::onnx::download::model(model).is_some()
                && crate::provider_capabilities::parakeet_preview_admitted(os, arch, require_cpu)
        }
        _ => false,
    }
}

/// The live-preview engine for a sidecar model; `None` for a model that has
/// no streaming decode (Cohere Transcribe 2 Full), which then dictates without one.
/// TDT uses decode-ahead because FluidAudio's EOU path is still unreliable.
/// Native streaming models use their own stateful managers and built-in
/// punctuation/capitalization. Cohere Nano uses its tentative-only repeated-window
/// preview; its complete-WAV batch decode stays authoritative.
pub(super) fn parakeet_stream_engine_for_model(model_name: &str) -> Option<ParakeetStreamEngine> {
    if !crate::parakeet::models::model_supports_live_preview(model_name) {
        return None;
    }
    Some(match model_name {
        "cohere-transcribe-2-nano-8bit" | "cohere-transcribe-2-nano-full" => {
            ParakeetStreamEngine::CoherePreview
        }
        "parakeet-unified-640ms" => ParakeetStreamEngine::UnifiedEnglish,
        "nemotron-multilingual-1120ms" => ParakeetStreamEngine::NemotronMultilingual,
        _ => ParakeetStreamEngine::DecodeAhead,
    })
}

/// Install-dependent preview admission. A legacy Nano install lacks the fixed
/// decoder generation, and the Nano Metal pilot owns the model when it serves,
/// so either one cleanly declines the Core ML preview stream.
pub(super) fn parakeet_stream_engine_for_install(
    model_name: &str,
    cohere_install_is_legacy: bool,
    nano_metal_serves: bool,
) -> Option<ParakeetStreamEngine> {
    let engine = parakeet_stream_engine_for_model(model_name)?;
    if engine == ParakeetStreamEngine::CoherePreview
        && (cohere_install_is_legacy || nano_metal_serves)
    {
        return None;
    }
    Some(engine)
}

/// The preview engine this install can actually serve right now. Nano's
/// legacy-install and Metal-pilot gates are dynamic, so recording warmup and
/// the preview factory must share this answer rather than the catalog-only one.
pub(super) fn parakeet_stream_engine_for_app(
    app: &AppHandle,
    model_name: &str,
) -> Option<ParakeetStreamEngine> {
    // Recording-start prefetch must also see a thermally declined stream:
    // the hotkey then warms the model itself instead of relying on the stream.
    crate::runtime_pressure::power().preview_multiplier()?;
    let (cohere_install_is_legacy, nano_metal_serves) =
        if crate::parakeet::models::is_cohere_nano_model(model_name) {
            let manager = app.try_state::<ParakeetManager>()?;
            (
                manager.cohere_install_is_legacy(model_name),
                manager.nano_metal_serves(app, model_name),
            )
        } else {
            (false, false)
        };
    parakeet_stream_engine_for_install(model_name, cohere_install_is_legacy, nano_metal_serves)
}

pub(super) fn build_parakeet_stream_sink_factory(
    app: &AppHandle,
    config: &RecordingConfig,
    streaming_tap_enabled: bool,
    streaming_engine_enabled: bool,
    live_preview_mode: bool,
    recording_generation: u64,
    display: PreviewDisplayPolicy,
) -> Option<StreamTapSinkFactory> {
    if !parakeet_preview_sink_eligible(
        streaming_tap_enabled,
        streaming_engine_enabled,
        live_preview_mode,
        crate::recording::headless::is(recording_generation),
        config,
    ) {
        return None;
    }
    // Windows has no sidecar: its preview decodes on the loaded ONNX model.
    if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        return onnx::sink_factory(app, config, recording_generation, display);
    }
    let stream_engine = parakeet_stream_engine_for_app(app, &config.current_model)?;

    let app = app.clone();
    let model_name = config.current_model.clone();
    let language = (!config.speech_language.is_empty()).then(|| {
        crate::commands::speech_language::language_for_source(
            &app,
            &config.current_engine,
            &config.current_model,
            &config.speech_language,
        )
    });
    Some(Arc::new(move |sample_rate, channels| {
        let app_for_stream = app.clone();
        let model_name_for_stream = model_name.clone();
        let language_for_stream = language.clone();
        let gate = Arc::new(Mutex::new(StreamSessionGate::new(recording_generation)));
        let revision = Arc::new(AtomicU64::new(0));
        let committed = Arc::new(Mutex::new(String::new()));
        let first_partial_logged = Arc::new(AtomicBool::new(false));
        let first_confirmed_logged = Arc::new(AtomicBool::new(false));
        let started = Instant::now();

        let callback_app = app_for_stream.clone();
        let callback_gate = gate.clone();
        let callback_display = display.clone();
        let callback_revision = revision.clone();
        let callback_committed = committed.clone();
        let callback_first_partial_logged = first_partial_logged.clone();
        let callback_first_confirmed_logged = first_confirmed_logged.clone();

        let opened = tauri::async_runtime::block_on(async move {
            let parakeet_manager = app_for_stream.state::<ParakeetManager>();
            parakeet_manager
                .load_model(&app_for_stream, &model_name_for_stream)
                .await
                .map_err(|error| error.to_string())?;
            parakeet_manager
                .open_stream_for_take(
                    crate::parakeet::manager::ParakeetStreamRequest {
                        app: app_for_stream.clone(),
                        model_name: &model_name_for_stream,
                        language: if stream_engine.accepts_language_hint() {
                            language_for_stream
                        } else {
                            None
                        },
                        sample_rate,
                        channels,
                        engine: stream_engine,
                        chunk_ms: matches!(stream_engine, ParakeetStreamEngine::Eou).then_some(320),
                        config: matches!(stream_engine, ParakeetStreamEngine::SlidingWindow)
                            .then_some(ParakeetStreamConfig::streaming()),
                    },
                    Some(recording_generation),
                    move |partial| {
                        if !callback_first_partial_logged.swap(true, AtomicOrdering::SeqCst) {
                            log_performance(
                                "PARAKEET_STREAM_FIRST_PARTIAL",
                                started.elapsed().as_millis() as u64,
                                Some("source=preview"),
                            );
                        }

                        let mut committed_guard = match callback_committed.lock() {
                            Ok(guard) => guard,
                            Err(_) => {
                                log::warn!("Parakeet stream committed guard poisoned");
                                return;
                            }
                        };

                        let (committed_text, tentative_text) = if partial.is_confirmed {
                            if !callback_first_confirmed_logged.swap(true, AtomicOrdering::SeqCst) {
                                log_performance(
                                    "PARAKEET_STREAM_FIRST_CONFIRMED",
                                    started.elapsed().as_millis() as u64,
                                    Some("source=preview"),
                                );
                            }
                            if !StreamSessionGate::assert_committed_monotonic(
                                &committed_guard,
                                &partial.text,
                            ) {
                                log::warn!("Rejected non-monotonic Parakeet committed stream text");
                                return;
                            }
                            *committed_guard = partial.text.clone();
                            (committed_guard.clone(), String::new())
                        } else {
                            (committed_guard.clone(), partial.text)
                        };
                        drop(committed_guard);

                        let event = TranscriptionStreamEvent::Partial {
                            session_id: recording_generation,
                            revision: callback_revision.fetch_add(1, AtomicOrdering::SeqCst) + 1,
                            committed: committed_text,
                            tentative: tentative_text,
                        };
                        if !recording_generation_is_stale(recording_generation) {
                            emit_stream_event_with_display(
                                &callback_app,
                                &callback_gate,
                                event,
                                &callback_display,
                            );
                        }
                    },
                )
                .await
        });

        match opened {
            Ok(handle) if recording_generation_is_stale(recording_generation) => {
                tauri::async_runtime::spawn(async move {
                    let _ = handle.finalize().await;
                });
                None
            }
            Ok(handle) => {
                emit_stream_event(
                    &app,
                    &gate,
                    TranscriptionStreamEvent::Started {
                        session_id: recording_generation,
                        engine: "parakeet".to_string(),
                        revision: 0,
                    },
                );
                Some(Box::new(ParakeetPreviewStreamSink {
                    app: app.clone(),
                    handle: Arc::new(handle),
                    session_id: recording_generation,
                    revision,
                    gate,
                    failed: false,
                }) as Box<dyn StreamTapSink>)
            }
            Err(error) => {
                crate::commands::dictation_telemetry::preview_stream_failed(recording_generation);
                log::warn!("Failed to open Parakeet preview stream: {}", error);
                None
            }
        }
    }))
}

/// Live-preview sink for local Whisper via decode-ahead (plan 032). Mirrors
/// `ParakeetPreviewStreamSink`, but the streaming `Partial` events are emitted from the
/// decode thread's callback (Whisper isn't final-only); this sink handles Final/Cancel.
struct WhisperPreviewStreamSink {
    app: AppHandle,
    handle: crate::whisper::decode_stream::WhisperDecodeStreamHandle,
    session_id: u64,
    revision: Arc<AtomicU64>,
    gate: Arc<Mutex<StreamSessionGate>>,
}

impl WhisperPreviewStreamSink {
    fn next_revision(&self) -> u64 {
        self.revision.fetch_add(1, AtomicOrdering::SeqCst) + 1
    }

    fn emit(&self, event: TranscriptionStreamEvent) {
        emit_stream_event(&self.app, &self.gate, event);
    }
}

impl StreamTapSink for WhisperPreviewStreamSink {
    fn send_frame(&mut self, samples: &[i16]) {
        self.handle.send_chunk(samples);
    }

    // Preview only, as for Parakeet: the stop never waits for a preview decode in
    // flight. Cancelling aborts it at its next graph boundary, which frees the GPU
    // for the batch decode sooner.
    fn finalize(&mut self, _dropped_frames: u64) -> Option<StreamTapFinal> {
        self.handle.cancel();
        None
    }

    fn cancel(&mut self) {
        self.handle.cancel();
        self.emit(TranscriptionStreamEvent::Cancelled {
            session_id: self.session_id,
            revision: self.next_revision(),
        });
    }
}

/// Build a Whisper decode-ahead preview sink factory (mirror of the Parakeet one).
/// Returns None unless the engine is Whisper in live-preview mode with a loaded model.
pub(super) fn build_whisper_stream_sink_factory(
    app: &AppHandle,
    config: &RecordingConfig,
    streaming_tap_enabled: bool,
    streaming_engine_enabled: bool,
    live_preview_mode: bool,
    recording_generation: u64,
    display: PreviewDisplayPolicy,
) -> Option<StreamTapSinkFactory> {
    if !streaming_tap_enabled
        || !streaming_engine_enabled
        || !live_preview_mode
        || config.current_engine != "whisper"
        || config.current_model.is_empty()
    {
        return None;
    }

    crate::runtime_pressure::power().preview_multiplier()?;
    let app = app.clone();
    let model_name = config.current_model.clone();
    let language = {
        let trimmed = config.speech_language.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    };

    Some(Arc::new(move |sample_rate, channels| {
        let app_for_stream = app.clone();
        let model_name = model_name.clone();
        let language = language.clone();
        let gate = Arc::new(Mutex::new(StreamSessionGate::new(recording_generation)));
        let revision = Arc::new(AtomicU64::new(0));

        // A recording-start preload may still own the cache. Preview is
        // optional and must never make the recorder wait for a cold load.
        let transcriber = tauri::async_runtime::block_on(async {
            let model_path = app_for_stream
                .state::<AsyncRwLock<WhisperManager>>()
                .read()
                .await
                .get_model_path(&model_name)?;
            let speed_mode = crate::commands::settings::read_whisper_speed_mode(&app_for_stream);
            let cache_state =
                app_for_stream.state::<AsyncMutex<crate::whisper::cache::TranscriberCache>>();
            let mut cache = cache_state.try_lock().ok()?;
            // Peek only — NEVER load the model on the recorder thread. A miss means the
            // model isn't warm yet, so we skip preview this recording (best effort).
            cache.get_loaded(&model_path, speed_mode)
        })?;

        let callback_app = app_for_stream.clone();
        let callback_gate = gate.clone();
        let callback_display = display.clone();
        let callback_revision = revision.clone();
        let on_partial = move |partial: crate::whisper::decode_ahead::DecodeAheadPartial| {
            let event = TranscriptionStreamEvent::Partial {
                session_id: recording_generation,
                revision: callback_revision.fetch_add(1, AtomicOrdering::SeqCst) + 1,
                committed: partial.committed,
                tentative: partial.tentative,
            };
            emit_stream_event_with_display(&callback_app, &callback_gate, event, &callback_display);
        };

        let handle = crate::whisper::decode_stream::open(
            crate::whisper::decode_stream::WhisperStreamConfig {
                transcriber,
                input_sample_rate: sample_rate,
                channels,
                language,
            },
            on_partial,
        );

        emit_stream_event(
            &app,
            &gate,
            TranscriptionStreamEvent::Started {
                session_id: recording_generation,
                engine: "whisper".to_string(),
                revision: 0,
            },
        );

        Some(Box::new(WhisperPreviewStreamSink {
            app: app.clone(),
            handle,
            session_id: recording_generation,
            revision,
            gate,
        }) as Box<dyn StreamTapSink>)
    }))
}
