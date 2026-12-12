use super::*;
use crate::commands::{
    recording_runtime::RecordingRuntime,
    text::{self, Inserted, PasteError, RetryPaste},
};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DeliveryIssue {
    Busy,
    Target,
    Paste,
    Copy,
    Unsaved,
    Save,
    Check,
    CheckSave,
    TranscribeForHistory,
    Settings,
    Storage,
}

impl DeliveryIssue {
    pub(super) fn save_only(self) -> bool {
        matches!(
            self,
            Self::Save | Self::CheckSave | Self::TranscribeForHistory
        )
    }

    pub(super) fn restored(self) -> Self {
        if self.save_only() {
            Self::TranscribeForHistory
        } else {
            self
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum Delivered {
    Posted,
    Manual,
    Uncertain,
    Saved,
}

pub(super) struct Recognized {
    pub text: String,
    pub model: String,
    pub writing: Option<serde_json::Value>,
}

#[derive(Clone)]
pub(super) enum Source {
    Fresh,
    Restored,
    Saved(String),
    Unsaved(Arc<Recognized>),
}

impl Lease {
    pub(super) fn owns(&self, store: &Store) -> bool {
        store.clips.iter().any(|clip| {
            clip.recovery.id == self.id
                && clip.retry_generation == Some(self.generation)
                && Arc::ptr_eq(&clip.terminal, &self.terminal)
        })
    }

    fn arm(&self, saved: bool) -> Result<Recovery, RetryError> {
        let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
        if store.closed || !self.owns(&store) || *self.cancelled.borrow() {
            return Err(RetryError::Cancelled);
        }
        let clip = store
            .clips
            .iter_mut()
            .find(|c| c.recovery.id == self.id)
            .unwrap();
        let previous = clip.recovery.clone();
        clip.recovery.source_changed = false;
        clip.recovery.set_alternative(None);
        clip.recovery.delivery_issue = Some(if saved {
            DeliveryIssue::Check
        } else {
            DeliveryIssue::CheckSave
        });
        if let Some(disk) = &clip.disk {
            if disk.record_dispatch(clip).is_err() {
                clip.recovery = previous;
                return Err(RetryError::Delivery(if saved {
                    DeliveryIssue::Storage
                } else {
                    DeliveryIssue::Unsaved
                }));
            }
        }
        Ok(previous)
    }

    fn disarm(&self, previous: Recovery) {
        let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
        if !store.closed && self.owns(&store) {
            let clip = store
                .clips
                .iter_mut()
                .find(|c| c.recovery.id == self.id)
                .unwrap();
            clip.recovery.delivery_issue = previous.delivery_issue;
            clip.recovery.source_changed = previous.source_changed;
            clip.recovery.alt_engine_id = previous.alt_engine_id;
            clip.recovery.alt_engine_short = previous.alt_engine_short;
            if let Some(disk) = &clip.disk {
                let _ = disk.record_dispatch(clip);
            }
        }
    }

    fn stopped<R: RecordingRuntime>(&self, app: &AppHandle<R>) -> bool {
        *self.cancelled.borrow()
            || audio::delivery_aborted(
                app.state::<crate::AppState>()
                    .is_take_cancelled(self.generation),
                self.generation,
            )
    }
}

pub(super) async fn previous<R: RecordingRuntime>(
    app: &AppHandle<R>,
    lease: &Lease,
) -> Result<Option<(Arc<Recognized>, bool)>, RetryError> {
    let source = lease
        .source
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let key = match &source {
        Source::Fresh => return Ok(None),
        Source::Unsaved(result) => return Ok(Some((result.clone(), false))),
        Source::Restored => None,
        Source::Saved(key) => Some(key.clone()),
    };
    let store = app
        .store("transcriptions")
        .map_err(|_| RetryError::Delivery(DeliveryIssue::Unsaved))?;
    let id = lease.id.clone();
    let saved = tokio::task::spawn_blocking(move || {
        let find = |key: String| {
            let row = store.get(&key)?;
            if row.get("recovery_id")?.as_str()? != id {
                return None;
            }
            let text = row.get("text")?.as_str()?.to_owned();
            if text.trim().is_empty() {
                return None;
            }
            Some(Arc::new(Recognized {
                text,
                model: row.get("model")?.as_str()?.to_owned(),
                writing: row.get("writing").cloned(),
            }))
        };
        match key {
            Some(key) => find(key).or_else(|| store.keys().into_iter().find_map(find)),
            None => store.keys().into_iter().find_map(find),
        }
    })
    .await
    .map_err(|_| RetryError::Delivery(DeliveryIssue::Unsaved))?;
    Ok(saved.map(|value| (value, true)))
}

fn save<R: RecordingRuntime>(
    app: &AppHandle<R>,
    lease: &Lease,
    value: &Recognized,
) -> Option<String> {
    let store = app.store("transcriptions").ok()?;
    let timestamp = chrono::Utc::now().to_rfc3339();
    if store.has(&timestamp) {
        return None;
    }
    let mut row = serde_json::json!({
        "timestamp": timestamp, "model": value.model, "text": value.text,
        "recovery_id": lease.id
    });
    if let Some(writing) = &value.writing {
        row["writing"] = writing.clone();
    }
    audio::persist_if_current(&app.state::<crate::AppState>(), lease.generation, || {
        audio::commit_history_row(&store, &timestamp, row.clone(), || ())
    })?
    .ok()?;
    if let Some(native) = R::native(app) {
        crate::commands::history_index::note_added(native, &timestamp);
        let _ = crate::state::app_state::emit_to_window(native, "main", "transcription-added", row);
    }
    Some(timestamp)
}

pub(super) async fn finish<R: RecordingRuntime>(
    app: &AppHandle<R>,
    lease: &Lease,
    text: Arc<Recognized>,
    mut saved: bool,
    paste: bool,
) -> Result<Delivered, RetryError> {
    if lease.stopped(app) {
        return Err(RetryError::Cancelled);
    }
    if !saved {
        let mut source = lease.source.lock().unwrap_or_else(|e| e.into_inner());
        if lease.stopped(app) {
            return Err(RetryError::Cancelled);
        }
        let key = save(app, lease, &text);
        saved = key.is_some();
        *source = key.map_or_else(|| Source::Unsaved(text.clone()), Source::Saved);
        drop(source);
        let store = STORE.lock().unwrap_or_else(|e| e.into_inner());
        if !lease.owns(&store) || store.closed {
            return Err(RetryError::Cancelled);
        }
    }
    if lease.save_only {
        return if saved {
            Ok(Delivered::Saved)
        } else {
            Err(RetryError::Delivery(
                if lease.previous_issue == Some(DeliveryIssue::Save) {
                    DeliveryIssue::Save
                } else {
                    DeliveryIssue::CheckSave
                },
            ))
        };
    }
    if lease.stopped(app) {
        return Err(RetryError::Cancelled);
    }
    let previous = lease.arm(saved)?;
    let result = if lease.stopped(app) {
        Err(RetryError::Cancelled)
    } else {
        dispatch(app, lease, &text, paste).await
    };
    if result.is_err() {
        lease.disarm(previous);
    }
    match (saved, result) {
        (false, Ok(Delivered::Uncertain)) => Err(RetryError::Delivery(DeliveryIssue::CheckSave)),
        (false, Ok(_)) => Err(RetryError::Delivery(DeliveryIssue::Save)),
        (false, Err(RetryError::Delivery(_))) => Err(RetryError::Delivery(DeliveryIssue::Unsaved)),
        (_, result) => result,
    }
}

async fn dispatch<R: RecordingRuntime>(
    app: &AppHandle<R>,
    lease: &Lease,
    value: &Recognized,
    paste: bool,
) -> Result<Delivered, RetryError> {
    let generation = lease.generation;
    let polished = value
        .writing
        .as_ref()
        .is_some_and(|m| m.get("original_text").is_some());
    if !paste {
        let copied = copy(app, value, generation, polished).await;
        return match copied {
            Ok(()) => Ok(Delivered::Manual),
            Err(_) if lease.stopped(app) => Err(RetryError::Cancelled),
            Err(_) => Err(RetryError::Delivery(DeliveryIssue::Copy)),
        };
    }
    let receipt = &lease.receipt;
    let mut cancelled = lease.cancelled.clone();
    if *cancelled.borrow() {
        return Err(RetryError::Cancelled);
    }
    let work = insert(app, value, generation, polished, receipt.clone());
    tokio::pin!(work);
    let answer = tokio::select! {
        biased;
        result = &mut work => result,
        _ = cancelled.changed() => {
            if receipt.cancel_before_dispatch() { return Err(RetryError::Cancelled); }
            work.await
        }
    };
    match answer {
        Ok(Inserted::Posted) => Ok(Delivered::Posted),
        _ if receipt.may_have_posted() => Ok(Delivered::Uncertain),
        Ok(Inserted::Copied) => Ok(Delivered::Manual),
        Ok(Inserted::NoPermission) => {
            crate::outcome::present(
                app,
                crate::outcome::Scope::take(generation),
                crate::outcome::Outcome::Refused(crate::outcome::Refusal::AccessibilityOff),
            );
            Ok(Delivered::Manual)
        }
        Ok(Inserted::Held(_)) => Err(RetryError::Delivery(DeliveryIssue::Target)),
        Err(PasteError::Discarded) => Err(RetryError::Cancelled),
        Err(PasteError::Busy) => Err(RetryError::Delivery(DeliveryIssue::Busy)),
        Err(PasteError::Failed) => Err(RetryError::Delivery(DeliveryIssue::Paste)),
    }
}

async fn insert<R: RecordingRuntime>(
    app: &AppHandle<R>,
    value: &Recognized,
    generation: u64,
    polished: bool,
    receipt: RetryPaste,
) -> Result<Inserted, PasteError> {
    #[cfg(test)]
    if let Some(io) = app.try_state::<super::lifecycle_tests::DeliveryIo>() {
        return io.insert(receipt).await;
    }
    let native = R::native(app).ok_or(PasteError::Failed)?;
    text::insert_retry_text(
        native.clone(),
        value.text.clone(),
        generation,
        polished,
        receipt,
    )
    .await
}

async fn copy<R: RecordingRuntime>(
    app: &AppHandle<R>,
    value: &Recognized,
    generation: u64,
    polished: bool,
) -> Result<(), String> {
    #[cfg(test)]
    if let Some(io) = app.try_state::<super::lifecycle_tests::DeliveryIo>() {
        return io.copy();
    }
    let native = R::native(app).ok_or("Clipboard unavailable")?;
    text::copy_dictation_text_to_clipboard(native.clone(), value.text.clone(), generation).await?;
    text::emit_dictation_copy_outcome(
        native,
        Some(true),
        value.text.split_whitespace().count() as u32,
        generation,
        polished,
    );
    Ok(())
}
