//! Generation-owned startup effects. Never keep an ownership lock across await
//! or a synchronous UI-thread hop.
use super::*;
use crate::audio::recorder::CaptureInterrupt;
use crate::commands::audio_preview_display::PreviewDisplayPolicy;
use crate::commands::recording_runtime::RecordingRuntime;
use crate::recording::{
    secure_input::StartPermit, start_source::StartSource, storage::CaptureFiles,
};

/// Derive Escape bindings from live state on every command exit, not just success.
pub(super) struct RebuildBindingsOnExit<R: RecordingRuntime>(
    pub(super) AppHandle<R>,
    pub(super) u64,
);

impl<R: RecordingRuntime> Drop for RebuildBindingsOnExit<R> {
    fn drop(&mut self) {
        crate::trigger::engine_host::rebuild_engine_bindings_for_generation(&self.0, self.1);
    }
}

/// Desktop dictation needs room on the disk its capture is written to. CLI
/// starts and file takes are exempt: automation may deliberately take a short
/// dictation on a nearly full disk, and a real write failure still stops the
/// take explicitly.
/// Onboarding never uses this command path and is likewise not gated.
pub(super) fn validate_capture_disk_space<R: Runtime>(
    app: &AppHandle<R>,
    source: StartSource,
) -> Result<(), crate::outcome::Told> {
    if matches!(source, StartSource::Cli | StartSource::FileTake) {
        return Ok(());
    }
    let free = app
        .path()
        .app_data_dir()
        .ok()
        .and_then(|dir| crate::recording::storage::free_bytes_for_capture(&dir));
    let Some(refusal) = crate::recording::storage::start_refusal(free) else {
        return Ok(());
    };
    crate::recording::storage::report_disk_full("start", free, None);
    Err(crate::outcome::fail_now(
        app,
        crate::outcome::Outcome::Refused(refusal),
        "Not enough disk space to record",
    ))
}

pub(super) struct PreviewSettings {
    pub tap: bool,
    pub engine: bool,
    pub live: bool,
    pub audio_clip: bool,
    pub opt_ins: crate::provider_capabilities::LiveOptIns,
    pub display: PreviewDisplayPolicy,
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub eager_final: bool,
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub overlap_final: bool,
}

pub(super) fn prepare<R: Runtime>(app: &AppHandle<R>, generation: u64) -> Option<PreviewSettings> {
    let state = app.state::<AppState>();
    state.pending_start.with_active(&state, generation, || {
        state.esc_pressed_once.store(false, AtomicOrdering::SeqCst);
        if let Ok(mut timeout) = state.esc_timeout_handle.lock() {
            if let Some(task) = timeout.take() {
                task.abort();
            }
        }
        let store = app.store("settings").ok();
        let enabled = |key| {
            store
                .as_ref()
                .and_then(|s| s.get(key))
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
        };
        let command = crate::recording::queue::is_command(generation);
        let headless = crate::recording::headless::is(generation);
        // Pin one authoritative delivery decision for this generation BEFORE
        // any streaming tap, realtime cloud socket (Soniox/Deepgram/Muse), LAN
        // stream, or eager recognizer is constructed.
        let decision = crate::recording::audio_clip::pin_decision(app, generation);
        let audio_clip = decision.suppresses_recognition();
        let live = !command
            && !audio_clip
            && !headless
            && store
                .as_ref()
                .and_then(|s| s.get("transcription_mode"))
                .and_then(|v| v.as_str().map(|s| s == "live_preview"))
                .unwrap_or(false);
        state
            .recording_live_preview
            .store(live, AtomicOrdering::SeqCst);
        if enabled(crate::audio::tail_shadow::STORE_FLAG) {
            crate::audio::tail_shadow::arm(generation);
        }
        if enabled("pause_media_during_recording") && !headless {
            MEDIA_CONTROLLER.pause_if_playing();
        } else {
            // An overlapping retired stop cannot resume after this take owns
            // startup. Apply the new take's disabled preference here instead.
            MEDIA_CONTROLLER.resume_if_we_paused();
        }
        let display = live
            .then(|| crate::writing::load_writing_settings_arc(app).ok())
            .flatten()
            .map(|writing| PreviewDisplayPolicy {
                editing_commands: writing.editing_commands,
                spoken_punctuation: writing.spoken_punctuation,
                ..Default::default()
            })
            .unwrap_or_default();
        PreviewSettings {
            display,
            tap: live || !command && !audio_clip && enabled("streaming_tap_enabled"),
            engine: live || !command && !audio_clip && enabled("streaming_engine_enabled"),
            live,
            audio_clip,
            opt_ins: crate::provider_capabilities::LiveOptIns {
                openai: enabled(crate::commands::settings::OPENAI_REALTIME_STREAMING_KEY),
                gemini: enabled(crate::commands::settings::GEMINI_LIVE_STREAMING_KEY),
            },
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            eager_final: !audio_clip && enabled(crate::whisper::eager_final::STORE_FLAG),
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            overlap_final: !audio_clip && enabled(crate::whisper::eager_final::OVERLAP_FLAG),
        }
    })
}

pub(super) struct CaptureSetup<'a> {
    pub config: &'a RecordingConfig,
    pub preview: &'a PreviewSettings,
    pub plan: &'a AudioRoutingPlan,
    pub path: &'a Path,
    pub microphone: Option<String>,
    pub route: route::TakeRoute,
    pub generation: u64,
    pub interrupt: &'a CaptureInterrupt,
    pub permit: StartPermit,
    pub started: Instant,
}

pub(super) struct CaptureChannels {
    pub levels: Option<std::sync::mpsc::Receiver<f64>>,
    pub silence: Option<std::sync::mpsc::Receiver<SilenceDetectorEvent>>,
    pub readiness: tokio::sync::oneshot::Receiver<RecordingReadiness>,
}

pub(super) fn construct(
    app: &AppHandle,
    setup: CaptureSetup<'_>,
) -> Result<Option<CaptureChannels>, String> {
    let state = app.state::<AppState>();
    state
        .pending_start
        .with_active(&state, setup.generation, || {
            // Ownership is checked BEFORE inspecting a possibly newer recorder or
            // constructing factories that register generation-keyed stream state.
            if !setup.permit.is_current(app) {
                setup.interrupt.interrupt();
                return Ok(None);
            }
            if !setup.route.admits(app, &setup.config.current_engine) {
                return Err(route::SOURCE_CHANGED.into());
            }
            let recorder_state = app.state::<RecorderState>();
            let mut recorder = recorder_state
                .inner()
                .0
                .lock()
                .map_err(|e| format!("Failed to acquire recorder lock: {e}"))?;
            if recorder.is_recording() || recorder.has_in_flight_stop() {
                return Err("Already recording".into());
            }
            let path = setup.path.to_str().ok_or("Invalid path encoding")?;
            crate::audio::tail_shadow::note_microphone(
                setup.generation,
                setup.microphone.as_deref(),
            );
            let config = setup.config;
            let direct = setup.route.direct();
            crate::recording::origin::Origin::capture(&setup.route, &config.current_engine)
                .bind(setup.generation);
            state.capture_route.begin(setup.generation);
            state.capture_route.replace(
                setup.generation,
                setup
                    .route
                    .at_capture(&config.current_engine, &config.current_model),
            );
            let cloud_realtime = crate::cloud_stt::CloudProvider::realtime(
                &config.current_engine,
                setup.preview.opt_ins,
                setup.preview.live,
            )
            .is_some();
            let realtime = !setup.preview.audio_clip
                && cloud_realtime
                && config.transcription_task == TRANSCRIPTION_TASK_TRANSCRIBE
                && direct;
            let supported = !direct
                || cloud_realtime
                || crate::transcription::stream::EngineStreamCapabilities::for_engine(
                    ProviderEngine::from_engine_str(&config.current_engine)
                        .unwrap_or(ProviderEngine::Remote),
                )
                .supports_streaming;
            let streamable = !setup.preview.audio_clip && direct && supported;
            // What factories may use. A realtime provider keeps the tap below
            // only if its factory actually accepts this take.
            let tap = streamable && (setup.preview.tap || realtime);
            let engine =
                !setup.preview.audio_clip && (setup.preview.engine || realtime) && supported;
            let display = setup.preview.display.for_take(config);
            let factory = if setup.preview.audio_clip {
                None
            } else {
                match config.current_engine.as_str() {
                    _ if !direct => lan::stream_factory(
                        app,
                        config,
                        setup.preview.live,
                        setup.generation,
                        display,
                    ),
                    "parakeet" if setup.plan.live_cross_engine() => preview::cross::sink_factory(
                        app,
                        config,
                        setup.plan,
                        (tap, engine, setup.preview.live),
                        setup.generation,
                        display.clone(),
                    )
                    .or_else(|| {
                        build_parakeet_stream_sink_factory(
                            app,
                            config,
                            tap,
                            engine,
                            setup.preview.live,
                            setup.generation,
                            display,
                        )
                    }),
                    "parakeet" => build_parakeet_stream_sink_factory(
                        app,
                        config,
                        tap,
                        engine,
                        setup.preview.live,
                        setup.generation,
                        display,
                    ),
                    "whisper" => build_whisper_stream_sink_factory(
                        app,
                        config,
                        tap,
                        engine,
                        setup.preview.live,
                        setup.generation,
                        display,
                    ),
                    "tinyasr" => tinyasr_preview::sink_factory(
                        app,
                        config,
                        (tap, engine, setup.preview.live),
                        setup.generation,
                        display,
                    ),
                    _ if cloud_realtime => cloud_ws::factory(
                        app,
                        config,
                        tap,
                        engine,
                        setup.preview.live.then_some(display),
                        setup.preview.opt_ins,
                        setup.generation,
                    ),
                    _ => None,
                }
            };
            let tap = streamable && setup.preview.tap || factory.is_some();
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            let (tap, factory) = {
                let eager = (!setup.preview.audio_clip
                    && direct
                    && match config.current_engine.as_str() {
                        "whisper" => true,
                        // Live preview owns the sidecar through release.
                        "parakeet" => factory.is_none(),
                        _ => false,
                    }
                    && config.transcription_task == TRANSCRIPTION_TASK_TRANSCRIBE)
                    .then(|| {
                        let prompt_app = app.clone();
                        let prompt_gen = setup.generation;
                        crate::whisper::eager_final::sink_factory(
                            app,
                            (setup.preview.eager_final, setup.preview.overlap_final),
                            (&config.current_engine, &config.current_model),
                            (&config.speech_language, config.language.requested()),
                            setup.generation,
                            setup.path,
                            move |spoken| {
                                crate::writing::vocabulary_scope::whisper(
                                    &prompt_app,
                                    prompt_gen,
                                    spoken,
                                )
                            },
                        )
                    })
                    .flatten();
                (
                    tap || eager.is_some(),
                    crate::audio::stream_tap::tee(factory, eager),
                )
            };
            let cancellation = state.cancellation_for(setup.generation).as_arc();
            let interrupt = setup.interrupt.clone();
            let cancelled: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || {
                interrupt.is_interrupted() || cancellation.load(AtomicOrdering::SeqCst)
            });
            let feed = crate::recording::headless::take_feed(setup.generation);
            let ready =
                setup
                    .permit
                    .start_if_current(app, setup.generation, setup.interrupt, || {
                        if let Some(feed) = feed {
                            recorder.set_file_feed(feed);
                        }
                        recorder.start_recording(
                            path,
                            setup.microphone,
                            tap,
                            setup.generation,
                            setup.interrupt.clone(),
                            cancelled,
                            factory,
                            setup.started,
                        )
                    })?;
            let Some(readiness) = ready else {
                return Ok(None);
            };
            if !recorder.is_recording() {
                return Err("Failed to start recording".into());
            }
            Ok(Some(CaptureChannels {
                levels: recorder.take_audio_level_receiver(),
                silence: recorder.take_silence_event_receiver(),
                readiness,
            }))
        })
        .unwrap_or(Ok(None))
}

fn stop_owned<R: Runtime>(
    app: &AppHandle<R>,
    files: Option<&CaptureFiles>,
    generation: u64,
) -> Result<(), String> {
    let state = app.state::<AppState>();
    crate::recording::queue::with_record(generation, crate::command_mode::discard);
    crate::context_capture::discard(generation);
    state.capture_interrupts.interrupt(generation);
    enum OwnedStop {
        Pending(crate::audio::recorder::PendingRecordingStop),
        InFlight(crate::audio::recorder::InFlightStop),
        None,
    }
    let recorder_state = app.state::<RecorderState>();
    let owned_stop = recorder_state
        .inner()
        .0
        .lock()
        .map_err(|e| format!("Failed to acquire recorder lock: {e}"))
        .and_then(|mut recorder| {
            if let Some(pending) = recorder.take_pending_stop_for(generation, Duration::ZERO)? {
                Ok(OwnedStop::Pending(pending))
            } else if let Some(in_flight) = recorder.in_flight_stop_for(generation) {
                Ok(OwnedStop::InFlight(in_flight))
            } else {
                Ok(OwnedStop::None)
            }
        });
    let result = owned_stop.and_then(|stop| match stop {
        OwnedStop::Pending(pending) => pending.wait_blocking().0,
        OwnedStop::InFlight(in_flight) => {
            in_flight.interrupt_now();
            in_flight.wait_blocking();
            Ok(String::new())
        }
        OwnedStop::None => Ok(String::new()),
    });
    if let Some(files) = files {
        files.writer_stopped(
            result
                .as_ref()
                .err()
                .is_some_and(|e| crate::recording::storage::writer_may_be_running(e)),
        );
    }
    clear_pending_stop_after_start(&state);
    state.esc_pressed_once.store(false, AtomicOrdering::SeqCst);
    if let Ok(mut timeout) = state.esc_timeout_handle.lock() {
        if let Some(task) = timeout.take() {
            task.abort();
        }
    }
    MEDIA_CONTROLLER.resume_if_we_paused();
    if let Some(path) = state.current_recording_path.take(generation) {
        crate::recording::storage::remove_finished_audio(&path);
    }
    result.map(|_| ())
}

/// Stop before publishing Idle; never stop a replacement after a late await.
pub(crate) fn abort_start<R: RecordingRuntime>(
    app: &AppHandle<R>,
    files: Option<&CaptureFiles>,
    generation: u64,
) -> Result<(), crate::outcome::Told> {
    let state = app.state::<AppState>();
    state
        .pending_start
        .with_current(generation, || match stop_owned(app, files, generation) {
            Ok(()) => {
                crate::update_recording_state(app, RecordingState::Idle, None);
                Ok(())
            }
            Err(error) => Err(cleanup_failed(app, generation, error)),
        })
        .unwrap_or(Ok(()))
}

/// The recorder did not stop for a start that ended, so the microphone may still be on.
fn cleanup_failed<R: RecordingRuntime>(
    app: &AppHandle<R>,
    generation: u64,
    error: String,
) -> crate::outcome::Told {
    let told = crate::outcome::fail(
        app,
        crate::outcome::Scope::take(generation),
        crate::outcome::Outcome::ActionFailed(crate::outcome::ActionFailed::Cancel),
        error.clone(),
    );
    crate::update_recording_state(app, RecordingState::Error, Some(error));
    told
}

pub(super) fn fail_start<R: RecordingRuntime>(
    app: &AppHandle<R>,
    files: Option<&CaptureFiles>,
    generation: u64,
    error: String,
    microphone_error: bool,
) -> Result<bool, crate::outcome::Told> {
    let state = app.state::<AppState>();
    state
        .pending_start
        .with_current(generation, || {
            if !matches!(
                state.get_current_state(),
                RecordingState::Starting | RecordingState::Recording
            ) {
                return Ok(false);
            }
            // Interruption revokes capture permission, not cleanup ownership.
            // Check and restore under the same publication lock so a retired
            // failure can never stop or reset a replacement.
            let interrupted = !state.capture_interrupts.is_active(generation)
                || state.is_take_cancelled(generation);
            let cleanup = stop_owned(app, files, generation);
            if cleanup.is_err() {
                log::warn!("Recorder cleanup after start failure returned an error");
            }
            if interrupted {
                return match cleanup {
                    Ok(()) => {
                        crate::update_recording_state(app, RecordingState::Idle, None);
                        Ok(false)
                    }
                    Err(stop_error) => Err(cleanup_failed(app, generation, stop_error)),
                };
            }
            if crate::audio::recorder::stop_error_is_disk_full(&error)
                || cleanup
                    .as_ref()
                    .is_err_and(|err| crate::audio::recorder::stop_error_is_disk_full(err))
            {
                let free = app
                    .path()
                    .app_data_dir()
                    .ok()
                    .and_then(|dir| crate::recording::storage::free_bytes_for_capture(&dir));
                crate::recording::storage::report_disk_full("start", free, Some(generation));
                let told = crate::outcome::fail(
                    app,
                    crate::outcome::Scope::take(generation),
                    crate::outcome::Outcome::Refused(crate::outcome::Refusal::DiskFull),
                    "Not enough disk space to record",
                );
                crate::update_recording_state(app, RecordingState::Idle, None);
                return Err(told);
            }
            let microphone_error =
                microphone_error && !crate::audio::recorder::stop_error_is_incomplete(&error);
            // Headless runtimes have no microphone settings to point at.
            let failure = match R::native(app) {
                Some(_) if microphone_error => crate::outcome::StartFailure::Microphone(
                    crate::outcome::MicFailure::from_start_error(&error),
                ),
                _ => crate::outcome::StartFailure::Other,
            };
            let told = crate::outcome::fail(
                app,
                crate::outcome::Scope::take(generation),
                crate::outcome::Outcome::StartFailed(failure),
                error.clone(),
            );
            crate::update_recording_state(app, RecordingState::Error, Some(error));
            Err(told)
        })
        .unwrap_or(Ok(false))
}

pub(super) fn update_state(
    app: &AppHandle,
    generation: u64,
    next: RecordingState,
    error: Option<String>,
) {
    crate::state::app_state::update_recording_state_for(
        app,
        Some(crate::recording::take::TakeId::new(generation)),
        next,
        error,
    );
}
