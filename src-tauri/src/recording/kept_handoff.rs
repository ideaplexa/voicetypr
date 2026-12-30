use super::*;

pub fn cancel_generation<R: crate::commands::recording_runtime::RecordingRuntime>(
    app: &AppHandle<R>,
    generation: u64,
) {
    let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    if store.clips.iter().any(|clip| {
        clip.retry_generation == Some(generation) || clip.last_failed_retry == Some(generation)
    }) {
        // Escape cancels the attempt, never the retained original. Leave the
        // lease busy until its future unwinds, then restore its preceding card.
        // A late Cancel after a failed retry must not delete that new card either.
        if store
            .active_retry
            .as_ref()
            .is_some_and(|(_, g, _)| *g == generation)
        {
            store.cancel_retry();
        }
    } else {
        store.discard_generation(generation);
    }
    drop(store);
    if let Some(native) = R::native(app) {
        crate::menu::runtime::refresh(native);
    }
}
pub fn has_generation(generation: u64) -> bool {
    STORE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clips
        .iter()
        .any(|c| {
            !c.retired_incomplete()
                && c.recovery.generation == generation
                && c.remaining_ms(Instant::now()) > 0
        })
}
/// Opaque recovery ID and display name only; never expose the private audio path.
pub fn tray_recovery() -> Option<(String, Option<String>, Option<String>, bool)> {
    STORE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clips
        .iter()
        .rev()
        .find(|c| !c.retired_incomplete() && c.remaining_ms(Instant::now()) > 0)
        .map(|c| {
            (
                c.recovery.id.clone(),
                c.recovery.alt_engine_short.clone(),
                c.recovery.alt_engine_id.clone(),
                c.busy,
            )
        })
}
/// What Home shows for a kept recording: opaque ID and engine names only.
#[derive(Serialize)]
pub struct KeptSummary {
    id: String,
    engine_short: String,
    alt_engine_short: Option<String>,
    alt_engine_id: Option<String>,
    remaining_ms: u64,
    busy: bool,
    retry_ready: bool,
    kind: RecoveryKind,
    retry_failed: bool,
    partial: Option<incomplete::PartialAudio>,
    unsaved: bool,
    delivery_issue: Option<DeliveryIssue>,
    source_changed: bool,
}
/// Failed dictations still waiting for a retry, even after the island card is closed.
#[tauri::command]
pub async fn list_kept_dictations(app: AppHandle) -> Vec<KeptSummary> {
    let has_clips = {
        let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
        store.expire(Instant::now());
        !store.clips.is_empty()
    };
    if !has_clips {
        return Vec::new();
    }
    let candidates = local_candidates(&app).await;
    let current = current_retry_model(&app, &candidates);
    let probes = probe_store_availability(None);
    let now = Instant::now();
    let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    store.apply_availability(probes);
    store.expire(now);
    for clip in &mut store.clips {
        let alternative = alternative_for(clip, &candidates, current.as_deref());
        clip.recovery.set_alternative(alternative);
    }
    store
        .clips
        .iter()
        .filter(|c| {
            !c.retired_incomplete()
                && c.remaining_ms(now) > 0
                && !matches!(c.recovery.kind, RecoveryKind::MicDroppedEmpty)
        })
        .map(|c| KeptSummary {
            id: c.recovery.id.clone(),
            engine_short: c.recovery.engine_short.clone(),
            alt_engine_short: c.recovery.alt_engine_short.clone(),
            alt_engine_id: c.recovery.alt_engine_id.clone(),
            remaining_ms: c.remaining_ms(now),
            busy: c.busy,
            retry_ready: c.recovery.retry_ready,
            kind: c.recovery.kind,
            retry_failed: c.recovery.retry_failed,
            partial: c.recovery.partial,
            unsaved: c.recovery.unsaved,
            delivery_issue: c.recovery.delivery_issue,
            source_changed: c.recovery.source_changed,
        })
        .collect()
}
/// `voicetypr dictate kept`: what Home → Needs you lists, with each clip's
/// audio length read from its file. Ids, kinds and numbers only.
pub(crate) async fn cli_list(app: &AppHandle) -> serde_json::Value {
    let listed = list_kept_dictations(app.clone()).await;
    let clips: std::collections::HashMap<_, _> = STORE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clips
        .iter()
        .map(|clip| {
            (
                clip.recovery.id.clone(),
                (clip.recovery.generation, clip.path.clone()),
            )
        })
        .collect();
    listed
        .into_iter()
        .map(|summary| {
            let clip = clips.get(&summary.id);
            serde_json::json!({
                "id": summary.id,
                "kind": summary.kind,
                "retry_ready": summary.retry_ready,
                "remaining_ms": summary.remaining_ms,
                "take": clip.map(|(generation, _)| *generation),
                "audio_ms": clip.and_then(|(_, path)| wav_ms(path)),
            })
        })
        .collect()
}

fn wav_ms(path: &Path) -> Option<u64> {
    let reader = hound::WavReader::open(path).ok()?;
    let rate = u64::from(reader.spec().sample_rate.max(1));
    Some(u64::from(reader.duration()) * 1000 / rate)
}

/// Called only inside StartRequest's publication transaction.
pub(crate) fn cancel_active_retry_owned<R: crate::commands::recording_runtime::RecordingRuntime>(
    app: &AppHandle<R>,
) {
    let generation = {
        let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
        let generation = store.active_retry.as_ref().map(|(_, g, _)| *g);
        store.cancel_retry();
        generation
    };
    completion::cancelled_owned(app, generation);
}
pub fn alternative_id(id: &str) -> Option<String> {
    STORE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clips
        .iter()
        .find(|c| {
            !c.retired_incomplete() && c.recovery.id == id && c.remaining_ms(Instant::now()) > 0
        })
        .and_then(|c| c.recovery.alt_engine_id.clone())
}
/// A fallback owner is installed before any fallible storage operation or await.
/// Failed handoffs expire with the same bounded lifetime as ordinary recovery.
/// A failed take with usable audio is kept on disk until the user retries or
/// deletes it (at most [`persistent::TTL_MS`]) whenever any audio saving is
/// on. Saving all recordings is no reason to keep it for less: a take that
/// failed before transcription never reached History. Only with audio saving
/// off, or a take that heard nothing, is it a temporary clip.
pub(super) fn saved_on_disk(
    save_recordings: bool,
    save_failed_recordings: bool,
    kind: RecoveryKind,
) -> bool {
    (save_recordings || save_failed_recordings) && kind.saved_with_failed_recordings()
}

pub(super) fn changed_cloud_destination(origin: &super::origin::Origin) -> Option<CaptureRecovery> {
    matches!(origin, super::origin::Origin::Cloud(_)).then_some(CaptureRecovery {
        kind: RecoveryKind::CloudFailed,
        source_changed: true,
    })
}

pub(crate) fn same_peer_failure(
    route: Option<&audio::route::TakeRoute>,
    settings: &crate::remote::settings::RemoteSettings,
) -> bool {
    use crate::remote::settings::ConnectionStatus;

    let Some(audio::route::TakeRoute::Remote {
        id,
        host,
        port,
        peer: Some(peer),
    }) = route
    else {
        return false;
    };
    settings.get_active_connection().is_some_and(|current| {
        matches!(
            current.status,
            ConnectionStatus::Offline | ConnectionStatus::AuthFailed
        ) && current.id == *id
            && current.host == *host
            && current.port == *port
            && settings
                .observed_peers
                .get(id)
                .is_none_or(|seen| seen == peer)
    })
}

pub(super) fn changed_destination(
    origin: &super::origin::Origin,
    same_peer_failure: bool,
) -> Option<CaptureRecovery> {
    if matches!(origin, super::origin::Origin::Peer(_)) && !same_peer_failure {
        return Some(CaptureRecovery {
            kind: RecoveryKind::RemoteOffline,
            source_changed: true,
        });
    }
    changed_cloud_destination(origin)
}

pub(crate) async fn refuse_unavailable_destination(
    app: &AppHandle,
    path: &Path,
    generation: u64,
    ticket: Option<super::queue::Ticket>,
    same_peer_failure: bool,
    completion: crate::commands::dictation_telemetry::DictationCompletionGuard,
) -> Result<String, String> {
    let origin = super::origin::Origin::for_take(generation);
    let Some(recovery) = changed_destination(&origin, same_peer_failure) else {
        return super::queue::refuse_missing_engine(
            app,
            path,
            generation,
            "Selected remote unavailable",
            "Selected remote unavailable. Reconnect or choose another source.",
            ticket,
            completion,
        )
        .await;
    };
    if super::take::abandoned(generation) {
        return Err("Dictation discarded".into());
    }
    let completion = completion.awaiting_recovery();
    super::queue::settle_in_order(app, generation, ticket, path, move |app, path| async move {
        let _completion = completion;
        handoff(&app, generation, &path, recovery).await;
    })
    .await;
    crate::state::app_state::update_recording_state_for(
        app,
        Some(super::take::TakeId::new(generation)),
        crate::RecordingState::Idle,
        None,
    );
    Err(super::origin::REFUSED.into())
}

pub async fn handoff(
    app: &AppHandle,
    generation: u64,
    path: &Path,
    capture: impl Into<CaptureRecovery>,
) {
    handoff_with(app, generation, path, capture.into(), None).await;
}
/// [`handoff`] for a take whose local engine failed or timed out: its first
/// Retry goes to that engine and model, whatever Settings say by then.
pub async fn handoff_failed_engine(
    app: &AppHandle,
    generation: u64,
    path: &Path,
    kind: RecoveryKind,
    engine: &str,
    model: &str,
) {
    let attempted = RetrySelection {
        model: model.into(),
        engine: Some(engine.into()),
    };
    handoff_with(app, generation, path, kind.into(), Some(attempted)).await;
}
async fn handoff_with(
    app: &AppHandle,
    generation: u64,
    path: &Path,
    capture: CaptureRecovery,
    attempted: Option<RetrySelection>,
) {
    if capture.kind == RecoveryKind::NoAudio {
        if super::queue::is_command(generation) {
            audio::finalize_in_flight_audio(generation, path);
            crate::command_mode::note(app, crate::command_mode::Reason::NoAudio);
        } else {
            super::storage::remove_finished_audio(path);
            super::no_audio(app, generation);
        }
        return;
    }
    if super::queue::is_command(generation) {
        audio::finalize_in_flight_audio(generation, path);
        crate::command_mode::note(app, crate::command_mode::Reason::Failed);
        return;
    }
    if crate::recording::headless::is(generation) {
        crate::recording::headless::note(
            generation,
            format!(
                "kept.{}",
                serde_json::json!(capture.kind)
                    .as_str()
                    .unwrap_or("unknown")
            ),
        );
        if !crate::recording::headless::persists(generation) {
            audio::clear_in_flight_transcription_audio_for_generation(generation);
            super::storage::remove_finished_audio(path);
            return;
        }
    }
    STORE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .fallback
        .push((
            path.to_owned(),
            super::storage::CaptureFiles::for_path(path),
        ));
    match keep(app, generation, path, capture, attempted).await {
        Ok(()) => {
            crate::commands::dictation_telemetry::kept(generation, capture.kind);
            STORE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .fallback
                .retain(|(p, _)| p != path);
        }
        Err(_) => {
            // Normal finalization must not delete the fallback owner's file.
            audio::clear_in_flight_transcription_audio_for_generation(generation);
            if audio::delivery_aborted(
                app.state::<crate::AppState>().is_take_cancelled(generation),
                generation,
            ) {
                let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
                super::storage::remove_finished_audio(path);
                store.fallback.retain(|(p, _)| p != path);
                return;
            }
            let path = path.to_owned();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_millis(capture.kind.ttl_ms())).await;
                let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
                store.fallback.retain(|(p, _)| {
                    if p == &path {
                        super::storage::remove_finished_audio(p);
                        false
                    } else {
                        true
                    }
                });
            });
            if !audio::delivery_aborted(
                app.state::<crate::AppState>().is_take_cancelled(generation),
                generation,
            ) {
                crate::commands::dictation_telemetry::kept_storage_failed(generation);
                crate::telemetry::capture_error(
                    "kept_storage_failed",
                    crate::telemetry::ErrorContext {
                        generation: Some(generation),
                        ..Default::default()
                    },
                );
                crate::outcome::present(
                    app,
                    crate::outcome::Scope::take(generation),
                    crate::outcome::Outcome::Note(crate::outcome::Note::StorageFailed),
                );
            }
        }
    }
}
pub fn initialize(app: &AppHandle) {
    persistent::initialize(app);
}
pub fn expire() {
    persistent::expire();
}
pub fn cleanup() {
    blocking::cleanup();
}
pub fn clear() -> Result<(), String> {
    STORE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear_for_reset()
}
pub fn with_protected_paths<T>(work: impl FnOnce(&std::collections::HashSet<PathBuf>) -> T) -> T {
    let store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let paths = store
        .clips
        .iter()
        .map(|c| c.path.clone())
        .chain(store.deleting.values().map(|d| d.path.clone()))
        .chain(store.leases.iter().cloned())
        .chain(store.borrowed_paths.keys().cloned())
        .chain(store.fallback.iter().map(|(p, _)| p.clone()))
        .collect();
    work(&paths)
}
pub(super) async fn local_candidates(app: &AppHandle) -> Vec<(String, String)> {
    let mut models: Vec<_> = app
        .state::<crate::parakeet::ParakeetManager>()
        .list_models()
        .into_iter()
        .filter(|m| m.downloaded)
        .map(|m| (m.name, "parakeet".into()))
        .collect();
    let whisper = app.state::<tokio::sync::RwLock<crate::whisper::manager::WhisperManager>>();
    models.extend(
        whisper
            .read()
            .await
            .get_downloaded_model_names()
            .into_iter()
            .map(|m| (m, "whisper".into())),
    );
    models
}
/// Move ownership away from normal finalization before any await. A detached
/// writer retains its original path until its header is finalized; retry checks
/// that header and copies a lease, so discard/expiry never races decoding.
async fn keep(
    app: &AppHandle,
    generation: u64,
    path: &Path,
    capture: CaptureRecovery,
    attempted: Option<RetrySelection>,
) -> Result<(), String> {
    let kind = capture.kind;
    if audio::delivery_aborted(
        app.state::<crate::AppState>().is_take_cancelled(generation),
        generation,
    ) {
        return Err("Dictation discarded".into());
    }
    let settings = crate::commands::settings::get_settings(app.clone()).await?;
    let durable = saved_on_disk(
        settings.save_recordings,
        settings.save_failed_recordings,
        kind,
    );
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|_| "Recovery storage unavailable")?
        .join(if durable {
            persistent::DIRECTORY
        } else {
            "recovery"
        });
    if std::fs::symlink_metadata(&dir).is_ok_and(|m| !m.is_dir() || persistent::alias(&m)) {
        return Err("Recovery storage unavailable".into());
    }
    let recovery = {
        let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
        store.app.get_or_insert_with(|| app.clone());
        store.retain_attempt(&dir, path, generation, capture, attempted.clone(), None)?
    };
    let id = recovery.id.clone();
    let expires_in_ms = recovery.expires_in_ms;
    audio::clear_in_flight_transcription_audio_for_generation(generation);
    let expiry_id = id.clone();
    let expiry_app = app.clone();
    tokio::spawn(async move {
        let deadline = tokio::time::Instant::now() + Duration::from_millis(expires_in_ms);
        loop {
            let probes = probe_store_availability(None);
            let finalized = {
                let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
                store.apply_availability(probes);
                store.poll_finalization(&expiry_id, Instant::now())
            };
            let Some((ready, publication)) = finalized else {
                return;
            };
            if let Some(recovery) = publication {
                emit_recovery(&expiry_app, &recovery);
            }
            if ready || tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep_until(
                deadline.min(tokio::time::Instant::now() + Duration::from_millis(250)),
            )
            .await;
        }
        tokio::time::sleep_until(deadline).await;
        STORE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retire_automatically(&expiry_id, "expired");
        crate::menu::runtime::refresh(&expiry_app);
    });
    let candidates = local_candidates(app).await;
    let current = current_retry_model(app, &candidates);
    let store_settings = app.store("settings").ok();
    let setting = |key: &str, default: &str| {
        store_settings
            .as_ref()
            .and_then(|s| s.get(key))
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| default.into())
    };
    let engine_short = if kind == RecoveryKind::RemoteOffline
        || selection::active_remote_model(app).await.is_some()
    {
        "Your other computer".into()
    } else {
        crate::pill::context::engine_short_name(
            &setting("current_model", ""),
            &setting("current_model_engine", "whisper"),
        )
    };
    let probes = probe_store_availability(None);
    let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    if audio::delivery_aborted(
        app.state::<crate::AppState>().is_take_cancelled(generation),
        generation,
    ) {
        store.discard(&id);
        return Err("Dictation discarded".into());
    }
    store.apply_availability(probes);
    let mut publication = None;
    if let Some(clip) = store.clips.iter_mut().find(|c| c.recovery.id == id) {
        if attempted.is_none()
            && !matches!(
                clip.origin,
                super::origin::Origin::Cloud(_) | super::origin::Origin::Peer(_)
            )
        {
            clip.recovery.engine_short = engine_short;
        }
        let alternative = alternative_for(clip, &candidates, current.as_deref());
        clip.recovery.set_alternative(alternative);
        clip.announced = true;
        clip.recovery.expires_in_ms = clip.remaining_ms(Instant::now());
        if !crate::recording::take::abandoned(generation) {
            publication = Some(clip.recovery.clone());
        }
    }
    store.persist(&id);
    drop(store);
    if let Some(recovery) = publication {
        emit_recovery(app, &recovery);
    }
    crate::menu::runtime::refresh(app);
    Ok(())
}
pub(super) fn move_finalized(source: &Path, target: &Path, persistent: bool) -> bool {
    if persistent {
        return durable::move_audio(source, target);
    }
    if std::fs::rename(source, target).is_ok() {
        return true;
    }
    // App data and the system temp directory may live on different volumes.
    if std::fs::copy(source, target).is_ok() && std::fs::remove_file(source).is_ok() {
        return true;
    }
    let _ = std::fs::remove_file(target);
    false
}
