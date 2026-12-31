use super::*;

#[tauri::command]
pub async fn discard_kept_dictation<R: crate::commands::recording_runtime::RecordingRuntime>(
    app: AppHandle<R>,
    id: String,
) -> Result<(), String> {
    blocking::discard(app, id).await
}
#[tauri::command]
pub async fn retry_kept_dictation<R: crate::commands::recording_runtime::RecordingRuntime>(
    app: AppHandle<R>,
    id: String,
    engine: Option<String>,
) -> Result<(), String> {
    Box::pin(retry(app, id, engine, false)).await
}
#[tauri::command]
pub async fn transcribe_anyway<R: crate::commands::recording_runtime::RecordingRuntime>(
    app: AppHandle<R>,
    id: String,
) -> Result<(), String> {
    Box::pin(retry(app, id, None, true)).await
}
async fn retry<R: crate::commands::recording_runtime::RecordingRuntime>(
    app: AppHandle<R>,
    id: String,
    engine: Option<String>,
    anyway: bool,
) -> Result<(), String> {
    let state = app.state::<crate::AppState>();
    // Capture native context outside the publication lock; only an accepted
    // retry may install it, together with its generation and phase.
    let context = R::native(&app).and_then(|_| crate::writing::capture_active_app_context());
    let lease = admission::admit(&app, &id, anyway, context)?;
    let generation = lease.generation;
    crate::observability::inherit(lease.original_generation, generation, lease.trace.clone());
    let _trace_lease = crate::observability::pin(generation);
    let retry_started = Instant::now();
    // Retry never owns the capture-stop lock while awaiting decoding/network I/O.
    crate::trigger::engine_host::rebuild_engine_bindings_for_generation(&app, generation);
    if let Some(native) = R::native(&app) {
        crate::menu::runtime::refresh(native);
    }
    let alt_engine_kind = engine
        .as_deref()
        .map(|id| {
            if id == "tinyasr" {
                "tinyasr"
            } else if id.starts_with("parakeet")
                || id.starts_with("nemotron")
                || crate::parakeet::models::AVAILABLE_MODELS
                    .iter()
                    .any(|model| model.id == id)
            {
                "parakeet"
            } else {
                "whisper"
            }
        })
        .unwrap_or("none");
    let mut attempted = None;
    let mut result = Box::pin(retry_work::run(
        &app,
        &lease,
        generation,
        engine,
        &mut attempted,
    ))
    .await;
    let sealed = result.is_ok()
        || matches!(
            result,
            Err(RetryError::Delivery(
                DeliveryIssue::Save | DeliveryIssue::CheckSave
            ))
        );
    let cancelled = !sealed
        && (matches!(&result, Err(RetryError::Cancelled))
            || audio::delivery_aborted(state.is_take_cancelled(generation), generation));
    if cancelled {
        result = Err(RetryError::Cancelled);
    }
    // A model may have been removed or the selected engine changed since this card's offer.
    let candidates = if matches!(
        result,
        Err(RetryError::Failed | RetryError::SourceChanged | RetryError::EngineUnavailable)
    ) && !cancelled
    {
        if let Some(native) = R::native(&app) {
            local_candidates(native).await
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };
    let current = current_retry_model(&app, &candidates);
    let probes = probe_store_availability(Some(&id));
    let resolve = |result: &Result<Delivered, RetryError>| {
        let resolution = retry_resolution(
            result.is_ok(),
            matches!(result, Err(RetryError::Cancelled)),
            anyway,
        );
        if claim_terminal(&lease.terminal) {
            resolved(
                lease.kind,
                generation,
                resolution,
                alt_engine_kind,
                retry_started.elapsed().as_millis() as u64,
                lease.trace.as_ref(),
            );
            if resolution == "retried_failed" {
                crate::telemetry::capture_error(
                    "retry_failed",
                    crate::telemetry::ErrorContext {
                        generation: Some(generation),
                        ..Default::default()
                    },
                );
            }
        }
    };
    let retained = completion::publish(&app, generation, |store| {
        // Cancel may have arrived while refreshing model availability. Recheck
        // inside the same transaction that commits success/deletes the clip.
        if !sealed
            && (audio::delivery_aborted(state.is_take_cancelled(generation), generation)
                || *lease.cancelled.borrow())
        {
            result = Err(RetryError::Cancelled);
        }
        resolve(&result);
        if !lease.owns(store) {
            return store.clips.iter().any(|clip| clip.recovery.id == id);
        }
        let mut missing = false;
        if let Some(clip) = store.clips.iter_mut().find(|c| c.recovery.id == id) {
            if let Some(probe) = probes.iter().find(|probe| probe.matches(clip)) {
                clip.recovery.retry_ready = probe.ready;
                missing = probe.missing;
            }
        }
        store.complete_retry(&id, result.is_ok());
        store.apply_availability(probes);
        if missing {
            drop(store.take(&id));
        }
        let mut publication = None;
        if matches!(result, Err(RetryError::Cancelled)) {
            if let Some(clip) = store.clips.iter().find(|clip| clip.recovery.id == id) {
                let mut recovery = clip.recovery.clone();
                recovery.expires_in_ms = clip.remaining_ms(Instant::now());
                publication = Some(recovery);
            }
        } else if result.is_err() {
            if let Some(clip) = store.clips.iter_mut().find(|c| c.recovery.id == id) {
                if matches!(
                    result,
                    Err(RetryError::Failed | RetryError::SourceChanged | RetryError::Delivery(_))
                ) {
                    clip.recovery.source_changed = matches!(result, Err(RetryError::SourceChanged));
                    if let Some(selection) = attempted.filter(|_| !clip.recovery.source_changed) {
                        clip.recovery.engine_short = selection.short_name();
                        clip.retry_selection = Some(selection);
                    }
                    clip.recovery.delivery_issue = match result {
                        Err(RetryError::Delivery(
                            issue @ (DeliveryIssue::Save | DeliveryIssue::CheckSave),
                        )) => Some(issue),
                        _ if lease.save_only => lease.previous_issue,
                        Err(RetryError::Delivery(issue)) => Some(issue),
                        _ => None,
                    };
                    clip.recovery.retry_failed =
                        !clip.recovery.source_changed && clip.recovery.delivery_issue.is_none();
                    clip._retry_trace_lease = crate::observability::pin(generation);
                    clip.recovery.generation = generation;
                    clip.last_failed_retry = Some(generation);
                    clip.recovery.expires_in_ms = clip.remaining_ms(Instant::now());
                }
                let alternative = alternative_for(clip, &candidates, current.as_deref());
                clip.recovery.set_alternative(alternative);
                if matches!(
                    result,
                    Err(RetryError::Failed | RetryError::SourceChanged | RetryError::Delivery(_))
                ) {
                    publication = Some(clip.recovery.clone());
                }
            }
        }
        store.persist(&id);
        if let Some(recovery) = publication {
            emit_recovery(&app, &recovery);
        }
        store.clips.iter().any(|c| c.recovery.id == id)
    })
    .unwrap_or_else(|| {
        let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
        if !sealed {
            result = Err(RetryError::Cancelled);
        } else if !store.closed && lease.owns(&store) {
            if result.is_ok() {
                store.complete_retry(&id, true);
            } else {
                store.persist(&id);
            }
        }
        resolve(&result);
        store.clips.iter().any(|clip| clip.recovery.id == id)
    });
    crate::trigger::engine_host::rebuild_engine_bindings_for_generation(&app, generation);
    if let Some(native) = R::native(&app) {
        crate::menu::runtime::refresh(native);
    }
    match result {
        Ok(Delivered::Uncertain) => Err("Check the destination before pasting again".into()),
        Ok(_) => Ok(()),
        Err(error) => Err(retry_error_message(error, retained).to_owned()),
    }
}
pub(super) fn retry_setup<T>(
    flag: std::sync::Arc<std::sync::atomic::AtomicU64>,
    setup: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let _guard =
        audio::StopInFlightGuard::try_acquire_for_retry(flag).ok_or("Dictation is busy")?;
    setup()
}
#[derive(Debug, PartialEq, Eq)]
pub(super) enum RetryError {
    Cancelled,
    EngineUnavailable,
    SourceChanged,
    Delivery(DeliveryIssue),
    Failed,
}
pub(super) fn retry_error_message(error: RetryError, retained: bool) -> &'static str {
    match error {
        RetryError::Cancelled => "Retry discarded",
        RetryError::Delivery(DeliveryIssue::CheckSave) if !retained => {
            "Check the destination; History failed and the recording expired"
        }
        RetryError::Delivery(DeliveryIssue::Save) if !retained => {
            "History failed and the recording expired"
        }
        RetryError::Delivery(DeliveryIssue::CheckSave) => "Check the destination; History failed",
        RetryError::Delivery(DeliveryIssue::Save) => "Could not save to History",
        RetryError::Delivery(_) if retained => "Text delivery failed",
        RetryError::Delivery(_) => "Text delivery failed; audio no longer available",
        _ if !retained => "Retry failed; recording is no longer available",
        RetryError::EngineUnavailable => "Requested engine is not ready",
        RetryError::SourceChanged => super::origin::REFUSED,
        RetryError::Failed => "Retry failed; recording remains available until expiry",
    }
}
pub(super) fn claim_terminal(terminal: &std::sync::atomic::AtomicBool) -> bool {
    !terminal.swap(true, std::sync::atomic::Ordering::SeqCst)
}
pub(super) fn retry_resolution(succeeded: bool, cancelled: bool, anyway: bool) -> &'static str {
    if cancelled {
        "discarded"
    } else if succeeded {
        if anyway {
            "transcribed_anyway"
        } else {
            "retried_ok"
        }
    } else {
        "retried_failed"
    }
}
pub(super) async fn cancellable_retry<T>(
    mut cancelled: tokio::sync::watch::Receiver<bool>,
    work: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, RetryError> {
    if *cancelled.borrow() {
        return Err(RetryError::Cancelled);
    }
    tokio::select! {
        biased;
        _ = cancelled.changed() => Err(RetryError::Cancelled),
        result = work => result.map_err(|error| {
            if error == super::origin::REFUSED || error == crate::commands::audio::route::CLOUD_CHANGED {
                RetryError::SourceChanged
            } else if error == "Requested local engine is not ready" || error == "Requested engine is not ready" {
                RetryError::EngineUnavailable
            } else {
                RetryError::Failed
            }
        }),
    }
}
pub(super) async fn retry_inner(
    app: &AppHandle,
    lease: &Lease,
    generation: u64,
    engine: Option<String>,
    settings: crate::commands::settings::Settings,
    attempted: &mut Option<RetrySelection>,
) -> Result<Recognized, String> {
    let remote_model = selection::active_remote_model(app).await;
    let mut selected = RetrySelection::resolve(
        &settings,
        lease.kind,
        lease.selection.as_ref(),
        engine.as_deref(),
        &local_candidates(app).await,
        remote_model.is_some(),
    )
    .map_err(|error| {
        if engine.is_none()
            && remote_model.is_none()
            && lease
                .selection
                .as_ref()
                .map_or(lease.kind == RecoveryKind::RemoteOffline, |selection| {
                    selection.engine.is_none()
                })
        {
            super::origin::REFUSED.into()
        } else {
            error
        }
    })?;
    if !lease.origin.allows_retry(
        selected.engine.as_deref(),
        engine.is_some() || lease.selection.is_some(),
    ) {
        return Err(super::origin::REFUSED.into());
    }
    lease.origin.clone().bind(generation);
    if selected.engine.is_none() {
        lease.origin.check_selected_peer(app).await?;
        // An unresolved remote is an empty model hint, never a display label.
        selected.model = remote_model.unwrap_or_default();
    }
    selected.pin_cloud_model(app);
    let model = selected.model.clone();
    let engine = selected.engine.clone();
    let history_model = engine
        .as_deref()
        .and_then(crate::cloud_stt::CloudProvider::from_id)
        .map_or_else(|| model.clone(), |provider| provider.id().to_owned());
    *attempted = Some(selected);
    super::island::validate_recording_license(app).await?;
    let output = audio::transcribe_audio_file_impl(
        app.clone(),
        lease.file.path().to_string_lossy().into_owned(),
        model.clone(),
        engine,
        false,
        None,
        None,
        None,
        Some(generation),
        None,
        None,
    )
    .await?;
    if output.text.trim().is_empty() {
        return Err("No text produced; recording is still kept".into());
    }
    Ok(Recognized {
        text: output.text,
        model: history_model,
        writing: output.metadata,
    })
}

fn resolved(
    kind: RecoveryKind,
    generation: u64,
    resolution: &str,
    alt: &str,
    latency_ms: u64,
    trace: Option<&crate::observability::Trace>,
) {
    crate::observability::update(
        generation,
        "recovery_kind",
        serde_json::to_value(kind).unwrap(),
    );
    crate::observability::update(generation, "recovery_resolution", resolution.into());
    crate::observability::emit_with_trace(
        "recovery_resolved",
        vec![
            ("kind", serde_json::to_value(kind).unwrap()),
            ("resolution", resolution.into()),
            ("alt_engine_kind", alt.into()),
            ("latency_ms", latency_ms.min(86_400_000).into()),
        ],
        Some(generation),
        trace,
    );
}
pub(super) fn resolve_clip(clip: &Clip, resolution: &str) {
    if !claim_terminal(&clip.terminal) {
        return;
    }
    let ttl = if clip.disk.is_some() {
        persistent::TTL_MS
    } else {
        clip.recovery.kind.ttl_ms()
    };
    let latency = ttl.saturating_sub(clip.remaining_ms(Instant::now()));
    resolved(
        clip.recovery.kind,
        clip.retry_generation.unwrap_or(clip.recovery.generation),
        resolution,
        "none",
        latency,
        clip.trace.as_ref(),
    );
}
