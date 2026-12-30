use super::*;
use crate::commands::recording_runtime::RecordingRuntime;
use crate::outcome::{present, Note, Outcome, Scope};
use crate::recording::queue::Ticket;

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub(crate) struct PartialAudio {
    pub(crate) captured_ms: Option<u64>,
    pub(crate) disk_full: bool,
}

pub(crate) fn stop_before_delivery<R: RecordingRuntime>(
    app: &AppHandle<R>,
    generation: u64,
    ticket: Option<Ticket>,
    stopped: &StoppedCapture,
) -> Result<Option<Ticket>, ()> {
    if !stopped.ends_before_delivery() {
        return Ok(ticket);
    }
    let state = app.state::<crate::AppState>();
    audio::discard_cloud_final(generation);
    crate::remote::stream_client::discard(generation);
    let path = state.current_recording_path.take(generation);
    let cancelled = || audio::delivery_aborted(state.is_take_cancelled(generation), generation);
    if cancelled() {
        return Err(());
    }
    let Some(note) = stopped.note.clone() else {
        return Err(());
    };
    if stopped.lost {
        present(app, Scope::take(generation), Outcome::Note(note));
        return Err(());
    }
    let partial = match note {
        Note::DiskFull { captured_ms } => PartialAudio {
            captured_ms,
            disk_full: true,
        },
        Note::WriteFailed { captured_ms } => PartialAudio {
            captured_ms,
            disk_full: false,
        },
        _ => unreachable!(),
    };
    crate::telemetry::capture_error(
        if partial.disk_full {
            "recording_disk_full"
        } else {
            "recording_write_failed"
        },
        crate::telemetry::ErrorContext {
            generation: Some(generation),
            ..Default::default()
        },
    );
    let durable = app.store("settings").ok().is_some_and(|settings| {
        let flag = |key: &str, default| {
            settings
                .get(key)
                .and_then(|value| value.as_bool())
                .unwrap_or(default)
        };
        flag("save_recordings", false) || flag("save_failed_recordings", true)
    });
    let kept = path.as_deref().and_then(|path| {
        let dir = app.path().app_data_dir().ok()?.join(if durable {
            persistent::DIRECTORY
        } else {
            "recovery"
        });
        if std::fs::symlink_metadata(&dir).is_ok_and(|m| persistent::alias(&m)) {
            return None;
        }
        let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
        if cancelled() {
            return None;
        }
        if let Some(native) = R::native(app) {
            store.app.get_or_insert_with(|| native.clone());
        }
        store
            .retain_attempt(
                &dir,
                path,
                generation,
                RecoveryKind::Incomplete,
                None,
                Some(partial),
            )
            .ok()
    });
    if let Some(recovery) = kept {
        if cancelled() {
            STORE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .discard(&recovery.id);
        } else {
            crate::commands::dictation_telemetry::kept(generation, RecoveryKind::Incomplete);
            emit_recovery(app, &recovery);
            watch(app.clone(), recovery);
        }
    } else if !cancelled() {
        crate::commands::dictation_telemetry::kept_storage_failed(generation);
        present(
            app,
            Scope::take(generation),
            Outcome::Note(Note::StorageFailed),
        );
    }
    Err(())
}

pub(super) fn retry_retirement(id: String) {
    tauri::async_runtime::spawn(async move {
        let mut delay = Duration::from_millis(500);
        loop {
            tokio::time::sleep(delay).await;
            let target = id.clone();
            let done = tauri::async_runtime::spawn_blocking(move || {
                let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
                if store.closed
                    || !store
                        .clips
                        .iter()
                        .any(|c| c.recovery.id == target && c.retire_after_retry)
                {
                    return true;
                }
                store.discard(&target)
            })
            .await
            .unwrap_or(true);
            if done {
                return;
            }
            delay = (delay * 2).min(Duration::from_secs(30));
        }
    });
}

pub(super) fn watch<R: RecordingRuntime>(app: AppHandle<R>, recovery: Recovery) {
    let cancellation = (recovery.generation != u64::MAX).then(|| {
        app.state::<crate::AppState>()
            .cancellation_for(recovery.generation)
    });
    let deadline = tokio::time::Instant::now() + Duration::from_millis(recovery.expires_in_ms);
    tauri::async_runtime::spawn(async move {
        let mut delay = Duration::from_millis(500);
        let mut current = recovery;
        while !current.retry_ready
            || current.unsaved
            || current.partial.is_some_and(|p| p.captured_ms.is_none())
        {
            tokio::time::sleep_until(deadline.min(tokio::time::Instant::now() + delay)).await;
            if tokio::time::Instant::now() >= deadline {
                break;
            }
            let id = current.id.clone();
            let next = tauri::async_runtime::spawn_blocking(move || {
                let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
                store.refresh_incomplete(&id)
            })
            .await
            .ok()
            .flatten();
            let Some(next) = next else { return };
            if let Some(PartialAudio {
                captured_ms: Some(0),
                disk_full,
            }) = next.partial
            {
                if !cancellation.as_ref().is_some_and(|token| {
                    token.cause() == Some(crate::transcription::request::CancelCause::UserDiscard)
                }) {
                    let note = if disk_full {
                        Note::DiskFull {
                            captured_ms: Some(0),
                        }
                    } else {
                        Note::WriteFailed {
                            captured_ms: Some(0),
                        }
                    };
                    let generation = if next.generation == u64::MAX {
                        audio::current_recording_generation()
                    } else {
                        next.generation
                    };
                    present(&app, Scope::take(generation), Outcome::Note(note));
                }
                return;
            }
            if next.retry_ready != current.retry_ready
                || next.unsaved != current.unsaved
                || next.partial.and_then(|p| p.captured_ms)
                    != current.partial.and_then(|p| p.captured_ms)
            {
                emit_recovery(&app, &next);
            }
            current = next;
            delay = (delay * 2).min(Duration::from_secs(30));
        }
        tokio::time::sleep_until(deadline).await;
        STORE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retire_automatically(&current.id, "expired");
        if let Some(native) = R::native(&app) {
            crate::menu::runtime::refresh(native);
        }
    });
}

impl Store {
    pub(super) fn refresh_incomplete(&mut self, id: &str) -> Option<Recovery> {
        if self.closed || self.deleting.contains_key(id) {
            return None;
        }
        let clip = self.clips.iter_mut().find(|c| c.recovery.id == id)?;
        if clip.remaining_ms(Instant::now()) == 0 {
            self.retire_automatically(id, "expired");
            return None;
        }
        if clip.retire_after_retry {
            return None;
        }
        if clip.busy {
            return Some(clip.recovery.clone());
        }
        let restored_zero = !clip.recovery.retry_ready
            && clip._capture_files.is_none()
            && clip.path != clip.target
            && super::super::storage::CaptureFiles::for_path(&clip.path).is_none()
            && std::fs::symlink_metadata(&clip.path)
                .is_ok_and(|m| m.is_file() && !persistent::alias(&m))
            && (std::fs::metadata(&clip.path).is_ok_and(|m| m.len() <= durable::WAV_HEADER_BYTES)
                || durable::repair_in_place(&clip.path).is_ok_and(|ms| ms == 0));
        if !clip.recovery.retry_ready
            || clip
                .recovery
                .partial
                .is_some_and(|p| p.captured_ms.is_none())
        {
            let salvage = if restored_zero {
                Salvage::Nothing
            } else {
                salvage_stopped_capture(&clip.path)
            };
            match salvage {
                Salvage::Audio(ms) => {
                    clip.recovery.retry_ready = true;
                    if let Some(partial) = clip.recovery.partial.as_mut() {
                        partial.captured_ms = Some(ms);
                    }
                }
                Salvage::Nothing => {
                    let mut recovery = clip.recovery.clone();
                    recovery.partial = Some(PartialAudio {
                        disk_full: recovery.partial.is_some_and(|p| p.disk_full),
                        captured_ms: Some(0),
                    });
                    self.discard(id);
                    return Some(recovery);
                }
                Salvage::Unrepaired => {}
            }
        }
        if clip.disk.is_some() {
            if let Some(dir) = clip.target.parent() {
                if persistent::ensure_private_dir(dir).is_err()
                    || !std::fs::symlink_metadata(dir)
                        .is_ok_and(|m| m.is_dir() && !persistent::alias(&m))
                {
                    return Some(clip.recovery.clone());
                }
            }
            self.promote(id);
            self.persist(id);
        }
        let clip = self.clips.iter().find(|c| c.recovery.id == id)?;
        let mut recovery = clip.recovery.clone();
        recovery.expires_in_ms = clip.remaining_ms(Instant::now());
        Some(recovery)
    }
}
