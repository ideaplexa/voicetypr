//! Bounded recovery ownership, durable for failed-only saving. Paths remain private to this module.
use super::island::{CaptureRecovery, RecoveryKind};
use super::{island, origin, queue, storage, take};
use crate::commands::audio;
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
#[path = "kept_admission.rs"]
mod admission;
#[path = "kept_blocking.rs"]
mod blocking;
#[path = "kept_completion.rs"]
mod completion;
#[path = "kept_delivery.rs"]
mod delivery;
pub(crate) use delivery::DeliveryIssue;
use delivery::{Delivered, Recognized, Source};
#[path = "kept_durable.rs"]
mod durable;
#[path = "kept_incomplete.rs"]
mod incomplete;
pub(crate) use incomplete::stop_before_delivery;
#[path = "kept_persistent.rs"]
mod persistent;
pub(crate) use persistent::WaitingAudio;
#[path = "kept_handoff.rs"]
mod handoff;
#[path = "kept_retry.rs"]
mod retry;
#[path = "kept_retry_work.rs"]
mod retry_work;
#[path = "kept_salvage.rs"]
mod salvage;
#[path = "kept_selection.rs"]
mod selection;
#[path = "kept_store.rs"]
mod store;

#[allow(unused_imports)]
pub(crate) use handoff::*;
#[allow(unused_imports)]
pub(crate) use retry::*;
use store::{Lease, RetryRegistration, Store};

#[allow(unused_imports)]
pub use handoff::{
    alternative_id, cancel_generation, cleanup, clear, expire, handoff, handoff_failed_engine,
    has_generation, initialize, list_kept_dictations, tray_recovery, with_protected_paths,
    KeptSummary,
};
pub(crate) use handoff::{
    cancel_active_retry_owned, cli_list, refuse_unavailable_destination, same_peer_failure,
};
use handoff::{local_candidates, move_finalized};
use retry::{cancellable_retry, resolve_clip, retry_inner, retry_setup, RetryError};
#[allow(unused_imports)]
pub use retry::{discard_kept_dictation, retry_kept_dictation, transcribe_anyway};
use salvage::retryable_audio;
#[allow(unused_imports)]
pub(super) use salvage::{finalized_wav, readable_audio};
pub(crate) use salvage::{judge_stopped_capture, salvage_stopped_capture, Salvage, StoppedCapture};
use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager};
use tauri_plugin_store::StoreExt;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Recovery {
    generation: u64,
    pub(crate) id: String,
    kind: RecoveryKind,
    engine_short: String,
    alt_engine_short: Option<String>,
    alt_engine_id: Option<String>,
    expires_in_ms: u64,
    retry_ready: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    retry_failed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) partial: Option<incomplete::PartialAudio>,
    #[serde(
        default,
        skip_deserializing,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub(crate) unsaved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delivery_issue: Option<DeliveryIssue>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) source_changed: bool,
}
impl Recovery {
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }
    pub(crate) fn kind(&self) -> RecoveryKind {
        self.kind
    }
    pub(crate) fn retry_failed(&self) -> bool {
        self.retry_failed || self.source_changed || self.delivery_issue.is_some()
    }
    pub(crate) fn delivery_issue(&self) -> Option<DeliveryIssue> {
        self.delivery_issue
    }
    pub(crate) fn id(&self) -> &str {
        &self.id
    }
    fn set_alternative(&mut self, alternative: Option<(String, String)>) {
        self.alt_engine_short = alternative
            .as_ref()
            .map(|(m, e)| crate::pill::context::engine_short_name(m, e));
        self.alt_engine_id = alternative.map(|(m, _)| m);
    }
}
/// A dead input has no audio worth retaining. The card is still a typed
/// recovery so it gets one lease-like, expiry-scoped pill surface, but its id
/// is deliberately absent from the store: there is nothing to transcribe.
pub(crate) fn no_audio<R: tauri::Runtime>(app: &AppHandle<R>, generation: u64) {
    let recovery = Recovery {
        generation,
        id: uuid::Uuid::new_v4().to_string(),
        kind: RecoveryKind::NoAudio,
        engine_short: String::new(),
        alt_engine_short: None,
        alt_engine_id: None,
        expires_in_ms: RecoveryKind::NoAudio.ttl_ms(),
        retry_ready: false,
        retry_failed: false,
        partial: None,
        unsaved: false,
        delivery_issue: None,
        source_changed: false,
    };
    emit_recovery(app, &recovery);
}

fn emit_recovery<R: tauri::Runtime>(app: &AppHandle<R>, recovery: &Recovery) {
    crate::outcome::present(
        app,
        crate::outcome::Scope::take(recovery.generation),
        crate::outcome::Outcome::Kept(Box::new(recovery.clone())),
    );
}
#[derive(Clone, Serialize, Deserialize)]
struct RetrySelection {
    model: String,
    engine: Option<String>,
}
struct Clip {
    origin: super::origin::Origin,
    source: std::sync::Arc<Mutex<Source>>,
    _capture_files: Option<super::storage::CaptureFiles>,
    trace: Option<crate::observability::Trace>,
    _trace_lease: Option<crate::observability::TraceLease>,
    _retry_trace_lease: Option<crate::observability::TraceLease>,
    recovery: Recovery,
    path: PathBuf,
    expires: Instant,
    busy: bool,
    retire_after_retry: bool,
    announced: bool,
    terminal: std::sync::Arc<std::sync::atomic::AtomicBool>,
    target: PathBuf,
    retry_generation: Option<u64>,
    last_failed_retry: Option<u64>,
    disk: Option<persistent::DiskClip>,
    retry_selection: Option<RetrySelection>,
}
impl Clip {
    fn retired_incomplete(&self) -> bool {
        self.retire_after_retry && self.recovery.kind == RecoveryKind::Incomplete
    }

    fn commit_retirement(&mut self) -> bool {
        if let Some(disk) = &self.disk {
            if disk.retire(self).is_err() {
                let missing = std::fs::symlink_metadata(&self.path)
                    .err()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound);
                if !(missing || finalized_wav(&self.path))
                    || !durable::unlink_without_intent(&self.path)
                {
                    self.retire_after_retry = true;
                    log::warn!("Could not delete failed recording");
                    return false;
                }
            }
        }
        true
    }
    fn remove_audio(&self) {
        if self.disk.is_none()
            && self.recovery.kind == RecoveryKind::Incomplete
            && self
                ._capture_files
                .as_ref()
                .is_some_and(|files| files.audio_path() == self.path && files.writer_attached())
        {
            let _ = std::fs::remove_file(&self.path);
        } else {
            super::storage::remove_finished_audio(&self.path);
        }
        if let Some(disk) = &self.disk {
            if std::fs::symlink_metadata(&self.path)
                .err()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                disk.delete(&self.path);
            }
        }
    }
    fn remaining_ms(&self, now: Instant) -> u64 {
        self.disk.as_ref().map_or_else(
            || self.expires.saturating_duration_since(now).as_millis() as u64,
            persistent::DiskClip::remaining_ms,
        )
    }
}
fn current_retry_model<R: tauri::Runtime>(
    app: &AppHandle<R>,
    candidates: &[(String, String)],
) -> Option<String> {
    let store = app.store("settings").ok()?;
    let model = store
        .get("current_model")
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default();
    if !model.is_empty() {
        return Some(model);
    }
    let engine = store
        .get("current_model_engine")
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| "whisper".into());
    candidates
        .iter()
        .find(|(_, e)| e == &engine)
        .map(|(m, _)| m.clone())
}
fn alternative_for(
    clip: &Clip,
    candidates: &[(String, String)],
    current: Option<&str>,
) -> Option<(String, String)> {
    if clip.recovery.delivery_issue.is_some() && !clip.recovery.source_changed {
        return None;
    }
    candidates
        .iter()
        .find(|(model, engine)| {
            if let Some(selection) = &clip.retry_selection {
                selection.model != *model || selection.engine.as_ref() != Some(engine)
            } else if matches!(
                clip.origin,
                super::origin::Origin::Peer(_)
                    | super::origin::Origin::Cloud(_)
                    | super::origin::Origin::Unknown
            ) {
                true
            } else {
                (clip.recovery.kind == RecoveryKind::RemoteOffline
                    || Some(model.as_str()) != current)
                    && crate::pill::context::engine_short_name(model, engine)
                        != clip.recovery.engine_short
            }
        })
        .cloned()
}
static STORE: Lazy<Mutex<Store>> = Lazy::new(|| Mutex::new(Store::default()));

/// Probe files without the global store lock, then reconcile and snapshot in
/// Store -> status -> outbox order. The callback must not emit or re-enter.
pub(crate) fn with_live_recoveries<T>(work: impl FnOnce(&[serde_json::Value]) -> T) -> T {
    let probes = probe_store_availability(None);
    let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    store.apply_availability(probes);
    let now = Instant::now();
    // Expired leases are excluded here; their deadline task owns file deletion.
    // Readiness does no file work while holding STORE.
    work(&store.live_recoveries(now))
}
struct Availability {
    id: String,
    kind: RecoveryKind,
    path: PathBuf,
    missing: bool,
    ready: bool,
    was_ready: bool,
    generation: u64,
    terminal: std::sync::Arc<std::sync::atomic::AtomicBool>,
}
impl Availability {
    fn snapshot(clip: &Clip) -> Self {
        Self {
            id: clip.recovery.id.clone(),
            kind: clip.recovery.kind,
            path: clip.path.clone(),
            was_ready: clip.recovery.retry_ready,
            generation: clip.recovery.generation,
            terminal: clip.terminal.clone(),
            missing: false,
            ready: false,
        }
    }
    fn matches(&self, clip: &Clip) -> bool {
        clip.recovery.id == self.id
            && clip.path == self.path
            && clip.recovery.generation == self.generation
            && std::sync::Arc::ptr_eq(&clip.terminal, &self.terminal)
            && clip.recovery.retry_ready == self.was_ready
    }
}
fn probe_store_availability(include_busy: Option<&str>) -> Vec<Availability> {
    let paths = STORE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .availability_paths(include_busy);
    probe_availability(paths) // No STORE guard survives the snapshot statement.
}
fn probe_availability(mut paths: Vec<Availability>) -> Vec<Availability> {
    for probe in &mut paths {
        probe.missing = match std::fs::metadata(&probe.path) {
            Ok(metadata) => !metadata.is_file(),
            Err(error) => error.kind() == std::io::ErrorKind::NotFound,
        };
        probe.ready = !probe.missing && retryable_audio(&probe.path, probe.kind);
    }
    paths
}

/// Borrow an existing file without taking ownership of its deletion. Registration
/// and maintenance deletion use the same store lock; overlapping jobs are counted.
pub(crate) struct ProtectedPath(PathBuf);

pub(crate) fn protect_path(path: &Path) -> ProtectedPath {
    let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    super::file_jobs::refresh_retry(path);
    *store.borrowed_paths.entry(path.to_owned()).or_default() += 1;
    ProtectedPath(path.to_owned())
}

impl Drop for ProtectedPath {
    fn drop(&mut self) {
        let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = store.borrowed_paths.get_mut(&self.0) {
            *count -= 1;
            if *count == 0 {
                store.borrowed_paths.remove(&self.0);
            }
        }
    }
}

#[cfg(test)]
#[path = "kept_availability_tests.rs"]
mod availability_tests;

#[cfg(test)]
#[path = "kept_lifecycle_tests.rs"]
mod lifecycle_tests;

#[cfg(test)]
#[path = "kept_timeout_tests.rs"]
mod timeout_tests;

#[cfg(test)]
#[path = "kept_tests_capture.rs"]
mod tests_capture;

#[cfg(test)]
#[path = "kept_tests_store.rs"]
mod tests_store;
