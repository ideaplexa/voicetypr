use super::*;

#[tauri::command]
/// Returns `true` when THIS call started the recording, `false` when it was a
/// redundant no-op on an already starting/active recording (idempotent
/// fast-path). Callers that pair a later stop with their own start (the in-app
/// bare-modifier hold) must key on this — a bare Ok never proved ownership.
pub async fn start_recording<R: RecordingRuntime>(
    app: AppHandle<R>,
    state: State<'_, RecorderState>,
    source: Option<crate::recording::start_source::StartSource>,
) -> Result<bool, String> {
    let start_permit = (
        crate::recording::secure_input::StartPermit::capture(&app),
        route::TakeRoute::capture(&app),
    );
    let started = start_recording_with_permit(app, state, source, start_permit).await;
    started.map_err(String::from)
}

pub(crate) async fn start_recording_with_permit<R: RecordingRuntime>(
    app: AppHandle<R>,
    _state: State<'_, RecorderState>,
    source: Option<crate::recording::start_source::StartSource>,
    (start_permit, route): (
        crate::recording::secure_input::StartPermit,
        route::TakeRoute,
    ),
) -> Result<bool, crate::outcome::Told> {
    if !start_permit.is_current(&app) {
        return Ok(false);
    }
    let source = source.unwrap_or_default();
    let recording_start = Instant::now();

    log_start("RECORDING_START");
    log::debug!("⏱️ [REC TIMING] start_recording called (+0ms)");
    log_with_context(
        log::Level::Debug,
        "Recording command started",
        &[
            ("command", "start_recording"),
            ("timestamp", &chrono::Utc::now().to_rfc3339()),
        ],
    );

    // Own the pending request before any validation await.
    let app_state = app.state::<AppState>();
    let Some(request) = app_state
        .pending_start
        .claim(&app_state, source, start_permit)
    else {
        return Ok(false);
    };
    if let crate::recording::queue::Admission::Full(unfinished) =
        crate::recording::queue::admission(&app_state)
    {
        drop(request);
        crate::outcome::present_now(
            &app,
            crate::outcome::Outcome::Ignored(crate::recording::queue::refusal(
                app_state.take_limit,
                unfinished,
            )),
        );
        return Ok(false);
    }
    if matches!(route, route::TakeRoute::Busy) {
        drop(request);
        return Err(crate::outcome::fail_now(
            &app,
            crate::outcome::Outcome::StartFailed(crate::outcome::StartFailure::Other),
            "The dictation source is busy",
        ));
    }
    if matches!(route, route::TakeRoute::Unconfirmed) {
        drop(request);
        let message =
            "Could not read network settings. Choose a dictation source in Transcription.";
        return Err(crate::outcome::fail_now(
            &app,
            crate::outcome::Outcome::Refused(crate::outcome::Refusal::SelectedModel(message)),
            message,
        ));
    }
    let command = if source == crate::recording::start_source::StartSource::CommandHotkey {
        match request
            .validate(crate::command_mode::prepare(&app, start_permit))
            .await
        {
            Some(Ok(command)) => Some(command),
            Some(Err(reason)) => {
                crate::command_mode::note(&app, reason);
                return Ok(false);
            }
            None => return Ok(false),
        }
    } else {
        None
    };
    let validation_start = Instant::now();
    log::debug!(
        "⏱️ [REC TIMING] starting validation (+{}ms)",
        recording_start.elapsed().as_millis()
    );
    let Some(validation) = request
        .validate(async {
            if matches!(route, route::TakeRoute::Remote { peer: None, .. }) {
                return Err(crate::outcome::fail_now(
                    &app,
                    crate::outcome::Outcome::Refused(crate::outcome::Refusal::NoSource {
                        remote_unavailable: true,
                        cloud_key_missing: false,
                    }),
                    "Selected remote unavailable. Reconnect or choose another source.",
                ));
            }
            let current_route = match route::TakeRoute::try_read(&app) {
                Some(current) => current,
                None => route::TakeRoute::read(&app).await,
            };
            if route != current_route {
                return Err(crate::outcome::fail_now(
                    &app,
                    crate::outcome::Outcome::StartFailed(crate::outcome::StartFailure::Other),
                    route::SOURCE_CHANGED,
                ));
            }
            R::validate(&app).await?;
            start_cleanup::validate_capture_disk_space(&app, source)?;
            let post_validate_route = match route::TakeRoute::try_read(&app) {
                Some(current) => current,
                None => route::TakeRoute::read(&app).await,
            };
            if route != post_validate_route {
                return Err(crate::outcome::fail_now(
                    &app,
                    crate::outcome::Outcome::StartFailed(crate::outcome::StartFailure::Other),
                    route::SOURCE_CHANGED,
                ));
            }
            Ok(route)
        })
        .await
    else {
        return Ok(false);
    };
    let route = match validation {
        Ok(route) => {
            log::debug!(
                "⚡ PERF: RECORDING_VALIDATION took {}ms validation_passed",
                validation_start.elapsed().as_millis()
            );
            route
        }
        Err(e) => {
            log_failed("RECORDING_START", e.reason());
            log_with_context(
                log::Level::Debug,
                "Validation failed",
                &[
                    ("stage", "validation"),
                    (
                        "validation_time_ms",
                        validation_start.elapsed().as_millis().to_string().as_str(),
                    ),
                ],
            );
            return Err(e);
        }
    };

    // Release or a changed input route invalidates a pending start.
    if !start_permit.is_current(&app) {
        return Ok(false);
    }
    {
        let app_state = app.state::<AppState>();
        if ptt_key_released(&app_state, source) {
            log::info!("PTT: Key was released during validation; aborting recording start");
            return Ok(false);
        }
    }

    let Some((recording_generation, capture_interrupt)) =
        request.publish_with_command(&app, command)?
    else {
        return Ok(false);
    };

    let app_state = app.state::<AppState>();
    let _rebuild_bindings_on_exit =
        start_cleanup::RebuildBindingsOnExit(app.clone(), recording_generation);
    let Some(preview) = start_cleanup::prepare(&app, recording_generation) else {
        start_cleanup::abort_start(&app, None, recording_generation)?;
        return Ok(false);
    };
    // Rebuilds derive LIVE state, never a retired start's snapshot. Do not hold
    // the ownership lock across engine/native dispatch.
    crate::trigger::engine_host::rebuild_engine_bindings_for_generation(&app, recording_generation);
    // Load recording config once to avoid repeated store access
    log::debug!(
        "⏱️ [REC TIMING] loading recording config (+{}ms)",
        recording_start.elapsed().as_millis()
    );
    let mut config = match get_recording_config(&app).await {
        Ok(config) => config,
        Err(e) => {
            log::error!("Failed to load recording config: {}", e);
            return start_cleanup::fail_start(
                &app,
                None,
                recording_generation,
                format!("Configuration error: {e}"),
                false,
            );
        }
    };
    crate::recording::headless::apply(recording_generation, &mut config);
    let headless = crate::recording::headless::is(recording_generation);
    let audio_plan = super::audio_plan::fix_plan_at_key_down(&app, &config, recording_generation);
    if route.direct() && !route.admits(&app, &config.current_engine) {
        return start_cleanup::fail_start(
            &app,
            None,
            recording_generation,
            route::SOURCE_CHANGED.into(),
            false,
        );
    }
    if app_state
        .pending_start
        .with_active(&app_state, recording_generation, || {
            // Telemetry must not claim a Windows preview that cannot run. Publish
            // only while this start still owns the take.
            if cfg!(target_os = "windows")
                && route.direct()
                && config.current_engine == "parakeet"
                && !super::parakeet_preview_runs(
                    std::env::consts::OS,
                    std::env::consts::ARCH,
                    &config.current_model,
                    crate::onnx_runtime::require_cpu,
                )
            {
                app_state
                    .recording_live_preview
                    .store(false, AtomicOrdering::SeqCst);
            }
        })
        .is_none()
        || !start_permit.is_current(&app)
    {
        start_cleanup::abort_start(&app, None, recording_generation)?;
        return Ok(false);
    }
    log::debug!(
        "Using recording config: show_pill={} pill_indicator_mode='{}' ai_enabled={} model={}",
        config.show_pill_widget,
        config.pill_indicator_mode,
        config.ai_enabled,
        config.current_model
    );
    // Show the island now (non-blocking); the mic opening below must not delay it.
    let should_show_pill =
        config.show_pill_widget && config.pill_indicator_mode != "never" && !headless;
    let early_pill = should_show_pill.then(|| EarlyPillShow::spawn(&app, recording_generation));
    if let Some(native_app) = R::native(&app) {
        if !headless && !crate::recording::queue::is_command(recording_generation) {
            crate::context_capture::begin(native_app, recording_generation);
        }
        start_prefetch::spawn(
            native_app,
            &config,
            &route,
            recording_generation,
            &capture_interrupt,
        );
    }
    #[cfg(test)]
    start_command_tests::before_capture(&app);
    // Every take owns a disposable directory, separate from opted-in saves.
    let capture_files = match app
        .path()
        .app_data_dir()
        .map_err(|_| "Capture storage unavailable".to_string())
        .and_then(|dir| crate::recording::storage::CaptureFiles::create(&dir))
    {
        Ok(files) => files,
        Err(e) => {
            return start_cleanup::fail_start(&app, None, recording_generation, e, false);
        }
    };
    // Everything up to storage failure is runtime-independent. Only the native
    // runtime may proceed to settings/device construction and capture below.
    let app = R::native(&app)
        .expect("capture requires the native runtime")
        .clone();
    let audio_path = capture_files.audio_path();
    crate::commands::dictation_telemetry::sample_take_resources(
        recording_generation,
        audio_path.parent().map(std::path::Path::to_path_buf),
    );

    let app_state = app.state::<AppState>();
    if !app_state
        .pending_start
        .with_active(&app_state, recording_generation, || {
            app_state
                .current_recording_path
                .replace(recording_generation, audio_path.clone())
        })
        .unwrap_or(false)
    {
        capture_files.writer_stopped(false);
        start_cleanup::abort_start(&app, Some(&capture_files), recording_generation)?;
        return Ok(false);
    }
    // Read selected microphone from cached RecordingConfig (avoids a full
    // `get_settings` deserialization on every recording start).
    let selected_microphone = match config.selected_microphone.clone() {
        Some(mic) => {
            log::info!("Using selected microphone: {}", mic);
            Some(mic)
        }
        None => {
            log::info!("Using default microphone");
            None
        }
    };

    // Direct routes were just verified via `route.admits` above and are
    // re-checked synchronously inside `start_cleanup::construct` with no await
    // in between; only non-direct (Remote) routes need an extra online-status
    // confirmation here.
    let route = if route.direct() {
        route
    } else {
        let current = match route::TakeRoute::try_read(&app) {
            Some(current) => current,
            None => route::TakeRoute::read(&app).await,
        };
        route.confirm(current)
    };

    if !start_permit.is_current(&app)
        || recording_generation_is_stale(recording_generation)
        || capture_interrupt.is_interrupted()
        || app_state.is_take_cancelled(recording_generation)
    {
        capture_interrupt.interrupt();
        start_cleanup::abort_start(&app, Some(&capture_files), recording_generation)?;
        return Ok(false);
    }

    let channels = match start_cleanup::construct(
        &app,
        start_cleanup::CaptureSetup {
            config: &config,
            preview: &preview,
            plan: &audio_plan,
            path: &audio_path,
            microphone: selected_microphone,
            route,
            generation: recording_generation,
            interrupt: &capture_interrupt,
            permit: start_permit,
            started: recording_start,
        },
    ) {
        Ok(Some(channels)) => channels,
        Ok(None) => {
            start_cleanup::abort_start(&app, Some(&capture_files), recording_generation)?;
            return Ok(false);
        }
        Err(error) => {
            return start_cleanup::fail_start(
                &app,
                Some(&capture_files),
                recording_generation,
                error,
                false,
            )
        }
    };
    let start_cleanup::CaptureChannels {
        levels: audio_level_rx_to_spawn,
        silence: silence_event_rx_to_spawn,
        readiness: readiness_rx,
    } = channels;
    // Now perform async operations after mutex is released
    let readiness =
        crate::audio::recorder::wait_for_readiness(readiness_rx, &capture_interrupt).await;
    match decide_start_readiness(
        readiness,
        recording_generation_is_stale(recording_generation),
    ) {
        StartReadinessDecision::Stale => {
            log::debug!("Ignoring readiness from stale recording generation");
            return Ok(false);
        }
        StartReadinessDecision::Ready(first_audio_ms) => log::debug!(
            "⏱️ [REC TIMING] readiness confirmed (+{}ms)",
            first_audio_ms
        ),
        StartReadinessDecision::TimedOut => {
            log::warn!("Recording readiness timed out after 2s; continuing capture");
        }
        StartReadinessDecision::Failed(_)
            if app_state.is_take_cancelled(recording_generation)
                || capture_interrupt.is_interrupted() =>
        {
            // The cancellation path below owns its Idle transition and file cleanup.
        }
        StartReadinessDecision::Failed(error) => {
            return start_cleanup::fail_start(
                &app,
                Some(&capture_files),
                recording_generation,
                error,
                true,
            );
        }
    }
    if app_state.is_take_cancelled(recording_generation) || capture_interrupt.is_interrupted() {
        start_cleanup::abort_start(&app, Some(&capture_files), recording_generation)?;
        return Ok(false);
    }

    let released = ptt_key_released(&app_state, source);
    if released || !start_permit.is_current(&app) {
        start_cleanup::abort_start(&app, Some(&capture_files), recording_generation)?;
        return Ok(false);
    }

    // Publication, capture registration, telemetry and pending-stop consumption
    // are one owned synchronous operation. A retired A cannot mutate B.
    let pending_stop_requested = app_state
        .pending_start
        .with_active(&app_state, recording_generation, || {
            if ptt_key_released(&app_state, source)
                || !start_permit.is_current(&app)
                || !app_state
                    .capture_files
                    .replace(recording_generation, capture_files.clone())
            {
                return None;
            }
            update_recording_state(&app, RecordingState::Recording, None);
            crate::product_analytics::capture_at(
                crate::product_analytics::ProductEvent::RecordingStarted,
                recording_generation,
            );
            Some(start_permit.pending_stop(
                &app,
                consume_pending_stop_after_start(
                    &app_state.pending_stop_requested,
                    recording_generation,
                ),
            ))
        })
        .flatten();
    let Some(pending_stop_requested) = pending_stop_requested else {
        start_cleanup::abort_start(&app, Some(&capture_files), recording_generation)?;
        return Ok(false);
    };
    if !headless {
        spawn_island_context(&app, source, recording_generation);
    }
    let pending_stop_consumed = pending_stop_requested.is_some();
    if let Some(stop_requested) = pending_stop_requested {
        log::info!("Toggle: pending stop triggered right after start; stopping now");
        let app_handle = app.clone();
        tauri::async_runtime::spawn(async move {
            let recorder_state = app_handle.state::<RecorderState>();
            if let Err(e) = stop_recording_with_mode_at(
                app_handle.clone(),
                recorder_state,
                start_permit.stop_post_roll(&app_handle, STOP_POST_ROLL),
                stop_requested,
                Some(recording_generation),
                false,
            )
            .await
            {
                log::error!("Toggle: pending stop failed: {}", e);
            }
        });
    } else {
        app_state
            .pending_start
            .with_active(&app_state, recording_generation, || {
                if recording_started_cue_eligible(
                    pending_stop_consumed,
                    app_state.get_current_state(),
                    recording_generation_is_stale(recording_generation),
                ) && !headless
                {
                    crate::commands::audio_feedback::play_audio_feedback(
                        &app,
                        crate::commands::audio_feedback::AudioFeedbackCue::RecordingStarted,
                    );
                }
            });
    }
    app_state
        .pending_start
        .with_active(&app_state, recording_generation, || {
            if let Some(silence_event_rx) = silence_event_rx_to_spawn {
                spawn_silence_event_listener(app.clone(), silence_event_rx, recording_generation);
            }
            if let Some(audio_level_rx) = audio_level_rx_to_spawn.filter(|_| !headless) {
                crate::pill::level::spawn(app.clone(), audio_level_rx, recording_generation);
            }
        });
    // The island was shown when Starting was published; settle that show now that
    // we are Recording (graceful degradation if it failed).
    log::info!(
        "pill_visibility: start_recording show_pill_widget={} pill_indicator_mode='{}' should_show={}",
        config.show_pill_widget,
        config.pill_indicator_mode,
        should_show_pill
    );
    if let Some(early_pill) = early_pill {
        let pill_result = early_pill.consume().await;
        if app_state
            .pending_start
            .with_active(&app_state, recording_generation, || ())
            .is_none()
        {
            return Ok(false);
        }
        match pill_result {
            Ok(_) => log::debug!("Pill widget shown successfully"),
            Err(e) => {
                log::warn!("Failed to show pill widget: {}. Recording will continue without visual feedback.", e);

                // Emit event so frontend knows pill isn't visible
                app_state
                    .pending_start
                    .with_active(&app_state, recording_generation, || {
                        let _ = emit_to_window(
                            &app,
                            "main",
                            "pill-widget-error",
                            "Recording indicator unavailable. Recording is still active.",
                        );
                    });
            }
        }
    } else if config.pill_indicator_mode == "never" {
        log::debug!("Pill widget hidden (pill_indicator_mode=never)");
    }

    app_state
        .pending_start
        .with_active(&app_state, recording_generation, || {
            if !headless
                && recording_started_cue_eligible(
                    pending_stop_consumed,
                    app_state.get_current_state(),
                    recording_generation_is_stale(recording_generation),
                )
            {
                let _ = emit_to_window(&app, "pill", "recording-started", ());
            }
        });
    log_complete(
        "RECORDING_START",
        recording_start.elapsed().as_millis() as u64,
    );
    log_with_context(
        log::Level::Debug,
        "Recording started successfully",
        &[("state", "recording")],
    );

    // Refresh bindings after the Recording transition without resetting an
    // Escape tap already received during Starting.
    crate::trigger::engine_host::rebuild_engine_bindings_for_generation(&app, recording_generation);

    if app_state
        .pending_start
        .with_active(&app_state, recording_generation, || ())
        .is_none()
    {
        return Ok(false);
    }
    Ok(true)
}
