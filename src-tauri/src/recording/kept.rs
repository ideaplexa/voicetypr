//! Bounded recovery ownership, durable for failed-only saving. Paths remain private to this module.
use super::island::{CaptureRecovery, RecoveryKind};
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
#[path = "kept_retry_work.rs"]
mod retry_work;
#[path = "kept_selection.rs"]
mod selection;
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
#[derive(Default)]
struct Store {
    // Installed before the first clip; every permanent deletion retires its UI id.
    app: Option<AppHandle>,
    clips: VecDeque<Clip>,
    deleting: HashMap<String, blocking::PendingDelete>,
    closed: bool,
    leases: Vec<PathBuf>,
    borrowed_paths: HashMap<PathBuf, usize>,
    active_retry: Option<(String, u64, tokio::sync::watch::Sender<bool>)>,
    fallback: Vec<(PathBuf, Option<super::storage::CaptureFiles>)>,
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

impl Store {
    fn live_recoveries(&self, now: Instant) -> Vec<serde_json::Value> {
        self.clips
            .iter()
            .filter(|clip| {
                !self.closed
                    && !clip.busy
                    && !clip.retired_incomplete()
                    && clip.remaining_ms(now) > 0
            })
            .filter_map(|clip| {
                let mut recovery = clip.recovery.clone();
                recovery.expires_in_ms = clip.remaining_ms(now);
                (recovery.expires_in_ms > 0).then(|| serde_json::to_value(recovery).unwrap())
            })
            .collect()
    }

    #[cfg(test)]
    fn retain(
        &mut self,
        dir: &Path,
        path: &Path,
        generation: u64,
        kind: RecoveryKind,
    ) -> Result<Recovery, String> {
        self.retain_attempt(dir, path, generation, kind, None, None)
    }
    /// [`Store::retain`] pinned to the engine and model that failed, so the
    /// first insert and its persisted index already carry them.
    fn retain_attempt(
        &mut self,
        dir: &Path,
        path: &Path,
        generation: u64,
        capture: impl Into<CaptureRecovery>,
        attempted: Option<RetrySelection>,
        partial: Option<incomplete::PartialAudio>,
    ) -> Result<Recovery, String> {
        let CaptureRecovery {
            kind,
            source_changed,
        } = capture.into();
        if self.closed {
            return Err("Recovery is shutting down".into());
        }
        // Ownership setup remains serialized with discard/shutdown: splitting
        // validation, move and insertion needs a separate reservation protocol.
        // A missing source is not a pending writer. Never advertise a phantom retry.
        match std::fs::metadata(path) {
            Ok(metadata) if metadata.is_file() => {}
            Err(error)
                if kind == RecoveryKind::Incomplete
                    && error.kind() != std::io::ErrorKind::NotFound => {}
            _ => return Err("Recording expired or discarded".into()),
        }
        let id = uuid::Uuid::new_v4().to_string();
        let durable = dir.file_name().is_some_and(|n| n == persistent::DIRECTORY);
        let expires_in_ms = if durable {
            persistent::TTL_MS
        } else {
            kind.ttl_ms()
        };
        if std::fs::create_dir_all(dir).is_err() && kind != RecoveryKind::Incomplete {
            return Err("Recovery storage unavailable".into());
        }
        let target = dir.join(format!("{id}.wav"));
        let capture_files = super::storage::CaptureFiles::for_path(path);
        // Finalized clips move to opaque names; pending writers retain their source
        // until the header is finalized, then the expiry task promotes them.
        let finalized = retryable_audio(path, kind);
        let origin = super::origin::Origin::for_take(generation);
        let recovery = Recovery {
            generation,
            id: id.clone(),
            kind,
            engine_short: attempted.as_ref().map_or_else(
                || match &origin {
                    super::origin::Origin::Peer(_) => "Your other computer".into(),
                    super::origin::Origin::Cloud(provider) => {
                        crate::pill::context::engine_short_name(provider, provider)
                    }
                    _ => "Whisper".into(),
                },
                RetrySelection::short_name,
            ),
            alt_engine_short: None,
            alt_engine_id: None,
            expires_in_ms,
            retry_ready: finalized,
            retry_failed: false,
            partial,
            unsaved: false,
            delivery_issue: None,
            source_changed,
        };
        let disk = durable.then(|| persistent::DiskClip::new(dir, &id));
        self.insert(Clip {
            origin,
            source: std::sync::Arc::new(Mutex::new(Source::Fresh)),
            _capture_files: capture_files,
            trace: crate::observability::snapshot(generation),
            _trace_lease: crate::observability::pin(generation),
            _retry_trace_lease: None,
            recovery,
            path: path.to_owned(),
            expires: Instant::now() + Duration::from_millis(expires_in_ms),
            busy: false,
            retire_after_retry: false,
            announced: false,
            terminal: Default::default(),
            target,
            retry_generation: None,
            last_failed_retry: None,
            disk,
            retry_selection: attempted,
        })?;
        // Capacity/deletion failures must leave the incoming source untouched.
        self.promote(&id);
        self.persist(&id);
        Ok(self.clips.back().unwrap().recovery.clone())
    }
    fn cancel_retry(&mut self) {
        if let Some((_, generation, cancel)) = self.active_retry.take() {
            super::queue::cancel_retry_dispatch(generation);
            let _ = cancel.send(true);
        }
    }
    fn discard(&mut self, id: &str) -> bool {
        self.discard_resolved(id, "discarded")
    }
    fn discard_resolved(&mut self, id: &str, resolution: &str) -> bool {
        if let Some(clip) = self.take(id) {
            resolve_clip(&clip, resolution);
            clip.remove_audio();
        }
        !self.clips.iter().any(|c| c.recovery.id == id)
    }
    /// Retire ownership/UI and commit deletion intent before removing audio.
    /// Missing-file reconciliation already probed the WAV outside STORE.
    fn take(&mut self, id: &str) -> Option<Clip> {
        if self
            .active_retry
            .as_ref()
            .is_some_and(|(active, _, _)| active == id)
        {
            self.cancel_retry();
        }
        let index = self.clips.iter().position(|c| c.recovery.id == id)?;
        let retiring = self.clips[index].retire_after_retry;
        if !self.clips[index].commit_retirement() {
            if !retiring && self.clips[index].recovery.kind == RecoveryKind::Incomplete {
                self.retire_ui_id(id);
                incomplete::retry_retirement(id.to_owned());
            }
            return None;
        }
        let clip = self.clips.remove(index)?;
        self.retire_ui_id(id);
        Some(clip)
    }
    fn retire_ui_id(&self, id: &str) {
        if let Some(app) = &self.app {
            crate::commands::pill_feedback::expire_kept_id(app, id);
        } else {
            crate::commands::pill_feedback::retire_kept_id(id);
        }
    }
    fn discard_generation(&mut self, generation: u64) {
        let ids: Vec<_> = self
            .clips
            .iter()
            .filter(|c| {
                c.recovery.generation == generation || c.retry_generation == Some(generation)
            })
            .map(|c| c.recovery.id.clone())
            .collect();
        for id in ids {
            self.discard(&id);
        }
    }
    /// Expiry/cap pressure never cancels an accepted retry or deletes its
    /// original audio. Explicit Delete audio uses discard() immediately;
    /// Escape cancels the attempt without retiring the original.
    fn retire_automatically(&mut self, id: &str, resolution: &'static str) -> bool {
        if let Some(clip) = self.clips.iter_mut().find(|c| c.recovery.id == id) {
            if clip.busy {
                clip.retire_after_retry = true;
                return false;
            }
        }
        self.discard_resolved(id, resolution)
    }
    fn expire(&mut self, now: Instant) {
        let ids: Vec<_> = self
            .clips
            .iter()
            .filter(|c| c.remaining_ms(now) == 0)
            .map(|c| c.recovery.id.clone())
            .collect();
        for id in ids {
            self.retire_automatically(&id, "expired");
        }
    }
    fn availability_paths(&self, include_busy: Option<&str>) -> Vec<Availability> {
        self.clips
            .iter()
            .filter(|c| {
                !self.closed
                    && !c.retired_incomplete()
                    && (!c.busy || include_busy == Some(c.recovery.id.as_str()))
            })
            .map(Availability::snapshot)
            .collect()
    }
    fn apply_availability(&mut self, probes: Vec<Availability>) {
        for probe in probes {
            let Some(clip) = self
                .clips
                .iter_mut()
                .find(|c| !c.busy && !c.retired_incomplete() && probe.matches(c))
            else {
                continue;
            };
            // Do not overwrite a finalizer publication that won while this
            // unlocked probe was reading the old placeholder header.
            clip.recovery.retry_ready = probe.ready;
            if probe.missing {
                drop(self.take(&probe.id));
            }
        }
    }
    fn insert(&mut self, clip: Clip) -> Result<(), String> {
        self.expire(Instant::now());
        if self.closed {
            return Err("Recovery is shutting down".into());
        }
        let durable = clip.disk.is_some();
        let cap = if durable { persistent::CAP } else { 3 };
        while self
            .clips
            .iter()
            .filter(|c| c.disk.is_some() == durable)
            .count()
            + self
                .deleting
                .values()
                .filter(|d| d.durable == durable)
                .count()
            >= cap
        {
            // Evict only the oldest idle original. Once this satisfies the
            // cap, a busy original needs no deferred retirement.
            let id = self
                .clips
                .iter()
                .find(|old| old.disk.is_some() == durable && !old.busy)
                .map(|old| old.recovery.id.clone())
                .ok_or("Recovery is busy")?;
            if !self.retire_automatically(&id, "discarded") {
                return Err("Could not delete failed recording".into());
            }
        }
        self.clips.push_back(clip);
        Ok(())
    }
    fn complete_retry(&mut self, id: &str, succeeded: bool) {
        if self
            .active_retry
            .as_ref()
            .is_some_and(|(active, _, _)| active == id)
        {
            self.active_retry = None;
        }
        if succeeded
            || self.clips.iter().any(|c| {
                c.recovery.id == id && (c.retire_after_retry || c.remaining_ms(Instant::now()) == 0)
            })
        {
            self.discard(id);
        }
        if let Some(clip) = self.clips.iter_mut().find(|c| c.recovery.id == id) {
            clip.busy = false;
            clip.retry_generation = None;
            clip.terminal = Default::default();
        }
    }
    fn promote(&mut self, id: &str) -> bool {
        if let Some(clip) = self.clips.iter_mut().find(|c| c.recovery.id == id) {
            if clip.path != clip.target
                && clip.recovery.retry_ready
                && move_finalized(&clip.path, &clip.target, clip.disk.is_some())
            {
                clip.path = clip.target.clone();
            }
            true
        } else {
            false
        }
    }
    fn poll_finalization(&mut self, id: &str, now: Instant) -> Option<(bool, Option<Recovery>)> {
        if self.deleting.contains_key(id) {
            return Some((false, None)); // A failed delete may restore this pending writer.
        }
        if !self.promote(id) {
            return None;
        }
        if self
            .clips
            .iter()
            .any(|c| c.recovery.id == id && c.recovery.retry_ready)
        {
            self.persist(id);
        }
        let clip = self.clips.iter_mut().find(|c| c.recovery.id == id)?;
        // A finalized capture-backed original is also leaseable and indexed.
        let ready = clip.recovery.retry_ready;
        // A hydration/Home probe may have refreshed the cache first. That
        // must not suppress the notification to an already-rendered card.
        let publication = if ready && clip.announced && !clip.busy && clip.remaining_ms(now) > 0 {
            clip.recovery.expires_in_ms = clip.remaining_ms(now);
            Some(clip.recovery.clone())
        } else {
            None
        };
        Some((ready, publication))
    }
    fn clear(&mut self) {
        self.cancel_retry();
        for (path, _files) in self.fallback.drain(..) {
            super::storage::remove_finished_audio(&path);
        }
        for path in self.leases.drain(..) {
            let _ = std::fs::remove_file(path);
        }
        let ids: Vec<_> = self.clips.iter().map(|c| c.recovery.id.clone()).collect();
        for id in ids {
            self.discard(&id);
        }
    }
    fn clear_for_reset(&mut self) -> Result<(), String> {
        // Do not race a detached deletion that could restore an owner after the
        // storage reset. The user can retry Reset when its Delete has completed.
        if !self.deleting.is_empty() {
            return Err("Could not clear audio storage".into());
        }
        self.clear();
        Ok(())
    }
}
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
fn saved_on_disk(save_recordings: bool, save_failed_recordings: bool, kind: RecoveryKind) -> bool {
    (save_recordings || save_failed_recordings) && kind.saved_with_failed_recordings()
}

fn changed_cloud_destination(origin: &super::origin::Origin) -> Option<CaptureRecovery> {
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

fn changed_destination(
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
async fn local_candidates(app: &AppHandle) -> Vec<(String, String)> {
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
fn move_finalized(source: &Path, target: &Path, persistent: bool) -> bool {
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
/// `path` is a capture whose writer has stopped, so nothing can still be
/// adding to it. Any other file may have a writer we do not own.
fn writer_gone(path: &Path) -> bool {
    super::storage::CaptureFiles::for_path(path).is_some_and(|files| !files.writer_pending())
}

/// Whether `path` holds audio a retry or transcription can read. A capture
/// whose stopped writer never finalized its header (a full disk, a failed
/// finalize) is repaired in place first, so its audio is never stranded as
/// "still finishing".
pub(super) fn readable_audio(path: &Path) -> bool {
    if super::storage::CaptureFiles::for_path(path).is_some_and(|files| files.writer_attached()) {
        return false;
    }
    finalized_wav(path)
        || (writer_gone(path) && durable::repair_in_place(path).is_ok_and(|ms| ms > 0))
}

fn retryable_audio(path: &Path, kind: RecoveryKind) -> bool {
    if kind == RecoveryKind::Incomplete {
        matches!(salvage_stopped_capture(path), Salvage::Audio(_))
    } else {
        readable_audio(path)
    }
}

/// What a stopped capture left on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Salvage {
    /// Readable audio of this many ms.
    Audio(u64),
    /// No samples reached the disk.
    Nothing,
    /// Samples are on disk but could not be made readable yet; the kept path
    /// retries the repair.
    Unrepaired,
}

/// How a take whose recorder stopped with an error ends.
pub(crate) struct StoppedCapture {
    /// Nothing readable reached the disk: the loss is stated, nothing is kept.
    pub(crate) lost: bool,
    /// Kept as this kind for an explicit retry, never transcribed and
    /// delivered now; `None` with `lost` false means it goes on as whole.
    pub(crate) keep: Option<RecoveryKind>,
    /// What the pill says about it.
    pub(crate) note: Option<crate::outcome::Note>,
}

impl StoppedCapture {
    pub(crate) fn ends_before_delivery(&self) -> bool {
        self.lost || self.keep == Some(RecoveryKind::Incomplete)
    }
}

/// Judge a take whose recorder stopped with an error.
///
/// An incomplete capture (audio stopped reaching the disk partway: a failed
/// write, or a finalize that may have lost buffered samples) is never
/// delivered as if it were the take. Its surviving whole frames are repaired
/// and kept for Retry, with how much survived; nothing on disk is a stated
/// loss. A capture whose only fault is an unfinished header goes on as whole
/// once repaired. A cancelled take says nothing.
pub(crate) fn judge_stopped_capture(
    path: Option<&Path>,
    incomplete: bool,
    disk_full: bool,
    unfinalized: bool,
    writer_pending: bool,
    cancelled: bool,
) -> StoppedCapture {
    use crate::outcome::Note;
    let writer_pending = writer_pending && !(incomplete && path.is_some_and(writer_gone));
    let salvage = (!writer_pending && (incomplete || unfinalized))
        .then_some(path)
        .flatten()
        .map(salvage_stopped_capture);
    let lost = salvage == Some(Salvage::Nothing) || (incomplete && path.is_none());
    let keep = if lost {
        None
    } else if incomplete {
        Some(RecoveryKind::Incomplete)
    } else if unfinalized && !matches!(salvage, Some(Salvage::Audio(_))) {
        Some(RecoveryKind::Integrity)
    } else {
        None
    };
    let captured_ms = match salvage {
        None if lost => Some(0),
        Some(Salvage::Audio(ms)) => Some(ms),
        Some(Salvage::Nothing) => Some(0),
        Some(Salvage::Unrepaired) | None => None,
    };
    let note = if cancelled {
        None
    } else if incomplete && disk_full {
        Some(Note::DiskFull { captured_ms })
    } else if incomplete {
        Some(Note::WriteFailed { captured_ms })
    } else if lost {
        Some(Note::StorageFailed)
    } else {
        None
    };
    StoppedCapture { lost, keep, note }
}

/// [`readable_audio`] for the stop path, with the audio's length.
pub(crate) fn salvage_stopped_capture(path: &Path) -> Salvage {
    if super::storage::CaptureFiles::for_path(path).is_some_and(|files| files.writer_attached()) {
        return Salvage::Unrepaired;
    }
    if finalized_wav(path) {
        return match hound::WavReader::open(path) {
            Ok(reader) if reader.duration() > 0 && reader.spec().sample_rate > 0 => Salvage::Audio(
                (u64::from(reader.duration()) * 1000 / u64::from(reader.spec().sample_rate)).max(1),
            ),
            Ok(_) => Salvage::Nothing,
            Err(_) => Salvage::Unrepaired,
        };
    }
    if !writer_gone(path) {
        return Salvage::Unrepaired;
    }
    match std::fs::metadata(path) {
        Ok(m) if m.len() <= durable::WAV_HEADER_BYTES => return Salvage::Nothing,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Salvage::Nothing,
        Err(_) => return Salvage::Unrepaired,
        Ok(_) => {}
    }
    match durable::repair_in_place(path) {
        Ok(0) => Salvage::Nothing,
        Ok(ms) => Salvage::Audio(ms),
        Err(_) => Salvage::Unrepaired,
    }
}

pub(super) fn finalized_wav(path: &Path) -> bool {
    let mut header = [0; 68];
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let Ok(data) = durable::read_header(&mut file, &mut header) else {
        return false;
    };
    let riff_len = u64::from(u32::from_le_bytes(header[4..8].try_into().unwrap()));
    let data_len = u64::from(u32::from_le_bytes(
        header[data - 4..data].try_into().unwrap(),
    ));
    riff_len + 8 == data as u64 + data_len && file.metadata().is_ok_and(|m| m.len() == riff_len + 8)
}
struct Lease {
    receipt: crate::commands::text::RetryPaste,
    origin: super::origin::Origin,
    source: std::sync::Arc<Mutex<Source>>,
    save_only: bool,
    previous_issue: Option<DeliveryIssue>,
    id: String,
    selection: Option<RetrySelection>,
    kind: RecoveryKind,
    file: tempfile::NamedTempFile,
    terminal: std::sync::Arc<std::sync::atomic::AtomicBool>,
    trace: Option<crate::observability::Trace>,
    original_generation: u64,
    generation: u64,
    cancelled: tokio::sync::watch::Receiver<bool>,
}
struct RetryRegistration {
    generation: u64,
    cancel: tokio::sync::watch::Sender<bool>,
    cancelled: tokio::sync::watch::Receiver<bool>,
}
impl Drop for Lease {
    fn drop(&mut self) {
        let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
        // An older lease must not release a newer retry of the same clip.
        if store.clips.iter().any(|clip| {
            clip.recovery.id == self.id && std::sync::Arc::ptr_eq(&clip.terminal, &self.terminal)
        }) {
            store.complete_retry(&self.id, false);
        }
        store.leases.retain(|p| p != self.file.path());
    }
}
impl Store {
    fn lease(
        &mut self,
        id: &str,
        anyway: bool,
        register: impl FnOnce() -> RetryRegistration,
    ) -> Result<Lease, String> {
        self.expire(Instant::now());
        if self.clips.iter().any(|c| c.busy && c.recovery.id != id) {
            return Err("Dictation is busy".into());
        }
        let clip = self
            .clips
            .iter_mut()
            .find(|c| c.recovery.id == id)
            .ok_or("Recording expired or discarded")?;
        if clip.recovery.delivery_issue == Some(DeliveryIssue::Check) {
            return Err("Check the destination before pasting again".into());
        }
        if anyway && clip.recovery.kind != RecoveryKind::NoSpeech {
            return Err("This action requires a no-speech clip".into());
        }
        if clip.busy
            || matches!(
                clip.source.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            )
        {
            return Err("Recording is already being retried".into());
        }
        if clip.retired_incomplete() {
            return Err("Recording expired or discarded".into());
        }
        // The caller refreshed this identity-checked cache before taking STORE.
        // Copy and active registration still share one critical section.
        if !clip.recovery.retry_ready {
            return Err("Recording is still finalizing".into());
        }
        let file = tempfile::Builder::new()
            .suffix(".wav")
            .tempfile_in(clip.path.parent().ok_or("Recovery unavailable")?)
            .map_err(|_| "Recovery unavailable")?;
        std::fs::copy(&clip.path, file.path()).map_err(|_| "Could not read kept recording")?;
        let kind = clip.recovery.kind;
        clip.terminal = Default::default();
        let terminal = clip.terminal.clone();
        let trace = clip.trace.clone();
        clip.busy = true;
        // Neither expiry nor explicit Discard can enter between lease acceptance
        // and cancellation registration. Generation advancement uses Store -> hide.
        let registered = register();
        let generation = registered.generation;
        clip.retry_generation = Some(generation);
        let original_generation = clip.recovery.generation;
        self.active_retry = Some((id.into(), generation, registered.cancel));
        self.leases.push(file.path().to_owned());
        Ok(Lease {
            receipt: Default::default(),
            origin: clip.origin.clone(),
            source: clip.source.clone(),
            previous_issue: clip.recovery.delivery_issue,
            save_only: clip
                .recovery
                .delivery_issue
                .is_some_and(DeliveryIssue::save_only),
            id: id.into(),
            selection: clip.retry_selection.clone(),
            kind,
            file,
            terminal,
            trace,
            original_generation,
            generation,
            cancelled: registered.cancelled,
        })
    }
}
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
            if id.starts_with("parakeet")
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
fn retry_setup<T>(
    flag: std::sync::Arc<std::sync::atomic::AtomicU64>,
    setup: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let _guard =
        audio::StopInFlightGuard::try_acquire_for_retry(flag).ok_or("Dictation is busy")?;
    setup()
}
#[derive(Debug, PartialEq, Eq)]
enum RetryError {
    Cancelled,
    EngineUnavailable,
    SourceChanged,
    Delivery(DeliveryIssue),
    Failed,
}
fn retry_error_message(error: RetryError, retained: bool) -> &'static str {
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
fn claim_terminal(terminal: &std::sync::atomic::AtomicBool) -> bool {
    !terminal.swap(true, std::sync::atomic::Ordering::SeqCst)
}
fn retry_resolution(succeeded: bool, cancelled: bool, anyway: bool) -> &'static str {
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
async fn cancellable_retry<T>(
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
async fn retry_inner(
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
fn resolve_clip(clip: &Clip, resolution: &str) {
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
mod tests {
    use super::*;

    /// A stopped capture shaped like a full disk leaves it: `seconds` of
    /// 48 kHz stereo audio, a header whose sizes were never written, and a
    /// partial frame at the end.
    fn disk_full_capture(
        data: &Path,
        seconds: u32,
    ) -> (super::super::storage::CaptureFiles, PathBuf) {
        use std::io::{Seek, SeekFrom, Write};
        let files = super::super::storage::CaptureFiles::create(data).unwrap();
        let source = files.audio_path();
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&source, spec).unwrap();
        for _ in 0..48_000 * 2 * seconds {
            writer.write_sample(3_i16).unwrap();
        }
        writer.finalize().unwrap();
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .open(&source)
            .unwrap();
        file.seek(SeekFrom::Start(4)).unwrap();
        file.write_all(&[0; 4]).unwrap();
        file.seek(SeekFrom::Start(40)).unwrap();
        file.write_all(&[0; 4]).unwrap();
        file.seek(SeekFrom::End(0)).unwrap();
        file.write_all(&[1, 2, 3]).unwrap();
        files.writer_stopped(false);
        (files, source)
    }

    #[test]
    fn writer_enospc_keeps_partial_take_visible() {
        let data = tempfile::tempdir().unwrap();
        let (files, source) = disk_full_capture(data.path(), 2);
        assert!(!finalized_wav(&source));
        assert_eq!(salvage_stopped_capture(&source), Salvage::Audio(2_000));
        let reader = hound::WavReader::open(&source).unwrap();
        assert_eq!(reader.duration(), 96_000, "every whole frame is kept");
        drop(reader);
        // A writer that may still be running is never repaired under it.
        let (pending, live) = disk_full_capture(data.path(), 1);
        pending.writer_stopped(true);
        assert_eq!(salvage_stopped_capture(&live), Salvage::Unrepaired);
        assert!(!finalized_wav(&live));
        // A take that never got a sample past the header states its loss.
        let empty = super::super::storage::CaptureFiles::create(data.path()).unwrap();
        let header_only = empty.audio_path();
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        hound::WavWriter::create(&header_only, spec)
            .unwrap()
            .finalize()
            .unwrap();
        empty.writer_stopped(false);
        assert_eq!(salvage_stopped_capture(&header_only), Salvage::Nothing);
        drop((files, pending, empty));
    }

    #[test]
    fn detached_writer_releases_the_take_for_repair_even_when_the_stop_races_it() {
        use super::super::storage::CaptureFiles;
        for late in [true, false] {
            let data = tempfile::tempdir().unwrap();
            let (files, path) = disk_full_capture(data.path(), 1);
            let writer = CaptureFiles::attach_writer(&path).unwrap();
            assert!(!readable_audio(&path));
            assert_eq!(salvage_stopped_capture(&path), Salvage::Unrepaired);
            if late {
                files.writer_stopped(true);
            }
            drop(writer);
            files.writer_stopped(true);
            assert!(!files.writer_pending());
            assert_eq!(salvage_stopped_capture(&path), Salvage::Audio(1000));
        }
    }

    #[test]
    fn one_surviving_frame_is_never_a_zero_audio_loss() {
        use std::io::{Seek, SeekFrom, Write};
        let data = tempfile::tempdir().unwrap();
        let files = super::super::storage::CaptureFiles::create(data.path()).unwrap();
        let source = files.audio_path();
        super::availability_tests::writer(&source)
            .finalize()
            .unwrap();
        files.writer_stopped(false);
        assert_eq!(salvage_stopped_capture(&source), Salvage::Audio(1));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .open(&source)
            .unwrap();
        file.seek(SeekFrom::Start(40)).unwrap();
        file.write_all(&[0; 4]).unwrap();
        drop(file);
        assert_eq!(salvage_stopped_capture(&source), Salvage::Audio(1));
        assert_eq!(hound::WavReader::open(&source).unwrap().duration(), 1);
    }

    #[test]
    fn a_failed_second_header_write_does_not_erase_surviving_samples() {
        use std::io::{Seek, SeekFrom, Write};
        let data = tempfile::tempdir().unwrap();
        let (files, path) = disk_full_capture(data.path(), 1);
        let mut file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(44 + 48_000 * 4).unwrap();
        file.seek(SeekFrom::Start(4)).unwrap();
        file.write_all(&(36 + 48_000 * 4_u32).to_le_bytes())
            .unwrap();
        drop(file);
        assert!(!finalized_wav(&path));
        let stopped = judge_stopped_capture(Some(&path), true, false, true, false, false);
        assert_eq!(stopped.keep, Some(RecoveryKind::Incomplete));
        assert_eq!(hound::WavReader::open(&path).unwrap().duration(), 48_000);
        drop(files);
    }

    #[test]
    fn an_incomplete_take_is_kept_with_what_survived_never_delivered() {
        let data = tempfile::tempdir().unwrap();
        let note = |stopped: &StoppedCapture| serde_json::to_value(&stopped.note).unwrap();
        let judge = |path: &Path, disk_full: bool, pending: bool, cancelled: bool| {
            judge_stopped_capture(Some(path), true, disk_full, false, pending, cancelled)
        };
        // A repairable fragment after a full disk or another write error:
        // kept for Retry with how much survived, not transcribed now.
        for (disk_full, kind) in [(true, "disk_full"), (false, "write_failed")] {
            let (files, source) = disk_full_capture(data.path(), 1);
            let stopped = judge(&source, disk_full, false, false);
            assert!(!stopped.lost);
            assert_eq!(stopped.keep, Some(RecoveryKind::Incomplete));
            assert_eq!(
                note(&stopped),
                serde_json::json!({"kind": kind, "captured_ms": 1000})
            );
            assert!(finalized_wav(&source), "the surviving audio is repaired");
            drop(files);
        }
        // A finalized header does not make an incomplete take whole.
        let (files, whole_header) = disk_full_capture(data.path(), 1);
        assert_eq!(salvage_stopped_capture(&whole_header), Salvage::Audio(1000));
        let stopped = judge(&whole_header, false, false, false);
        assert_eq!(stopped.keep, Some(RecoveryKind::Incomplete));
        // Cancelled: nothing is said; the stop path discards the audio.
        let stopped = judge(&whole_header, false, false, true);
        assert!(stopped.note.is_none());
        drop(files);
        // A writer that may still run: kept, never repaired under it.
        let (pending, live) = disk_full_capture(data.path(), 1);
        pending.writer_stopped(true);
        let stopped = judge(&live, true, true, false);
        assert!(!stopped.lost);
        assert_eq!(stopped.keep, Some(RecoveryKind::Incomplete));
        assert_eq!(
            note(&stopped),
            serde_json::json!({"kind": "disk_full", "captured_ms": null})
        );
        assert!(!finalized_wav(&live));
        // No bytes after the header: a stated loss, nothing kept.
        let empty = super::super::storage::CaptureFiles::create(data.path()).unwrap();
        let header_only = empty.audio_path();
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        hound::WavWriter::create(&header_only, spec)
            .unwrap()
            .finalize()
            .unwrap();
        empty.writer_stopped(false);
        for (disk_full, kind) in [(true, "disk_full"), (false, "write_failed")] {
            let stopped = judge(&header_only, disk_full, false, false);
            assert!(stopped.lost);
            assert_eq!(stopped.keep, None);
            assert_eq!(
                note(&stopped),
                serde_json::json!({"kind": kind, "captured_ms": 0})
            );
        }
        drop((pending, empty));
    }

    #[test]
    fn a_stop_that_only_lost_its_header_sizes_goes_on_whole() {
        let data = tempfile::tempdir().unwrap();
        // Not incomplete: every sample was written; only the sizes are missing.
        let (files, source) = disk_full_capture(data.path(), 1);
        let stopped =
            judge_stopped_capture(Some(source.as_path()), false, false, true, false, false);
        assert!(!stopped.lost && stopped.keep.is_none() && stopped.note.is_none());
        assert!(finalized_wav(&source));
        // Unfinalized behind a writer that may still run: kept, as before.
        let (pending, live) = disk_full_capture(data.path(), 1);
        pending.writer_stopped(true);
        let stopped = judge_stopped_capture(Some(live.as_path()), false, false, true, true, false);
        assert_eq!(stopped.keep, Some(RecoveryKind::Integrity));
        assert!(stopped.note.is_none());
        // Nothing written and not incomplete: the generic stated loss.
        let empty = super::super::storage::CaptureFiles::create(data.path()).unwrap();
        let header_only = empty.audio_path();
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        hound::WavWriter::create(&header_only, spec)
            .unwrap()
            .finalize()
            .unwrap();
        empty.writer_stopped(false);
        let stopped = judge_stopped_capture(
            Some(header_only.as_path()),
            false,
            false,
            true,
            false,
            false,
        );
        assert!(stopped.lost);
        assert_eq!(
            serde_json::to_value(&stopped.note).unwrap(),
            serde_json::json!({"kind": "storage_failed"})
        );
        // A clean stop is not judged.
        let stopped =
            judge_stopped_capture(Some(source.as_path()), false, false, false, false, false);
        assert!(!stopped.lost && stopped.keep.is_none() && stopped.note.is_none());
        drop((files, pending, empty));
    }

    #[test]
    fn kept_take_is_always_in_history() {
        // The kept list (Home and the pill) offers Retry for a stopped take
        // whose header never finalized, instead of "Audio is still finishing"
        // until it expires.
        let data = tempfile::tempdir().unwrap();
        let (files, source) = disk_full_capture(data.path(), 1);
        let mut store = Store::default();
        let recovery = store
            .retain(
                &data.path().join("recovery"),
                &source,
                7,
                RecoveryKind::Incomplete,
            )
            .unwrap();
        assert!(recovery.retry_ready);
        let live = store.live_recoveries(Instant::now());
        assert_eq!(live.len(), 1);
        assert_eq!(live[0]["id"], recovery.id);
        assert_eq!(live[0]["retry_ready"], true);
        assert!(live[0]["expires_in_ms"].as_u64().unwrap() > 0);
        let kept = store.clips[0].path.clone();
        assert!(finalized_wav(&kept));
        drop(files);
        store.clear();
    }
    #[test]
    fn replay_snapshot_checks_expiry_busy_retry_deletion_and_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::default();
        let clip = clip(dir.path(), RecoveryKind::CloudFailed);
        let id = clip.recovery.id.clone();
        let expires = clip.expires;
        store.insert(clip).unwrap();
        let now = expires - Duration::from_millis(1234);
        let live = store.live_recoveries(now);
        assert_eq!(live.len(), 1);
        assert_eq!(live[0]["id"], id);
        assert_eq!(live[0]["expires_in_ms"], 1234);
        // Expired, even before the expiry task removes it from the store.
        assert!(store.live_recoveries(expires).is_empty());
        store.clips[0].busy = true;
        assert!(store.live_recoveries(now).is_empty());
        store.complete_retry(&id, false);
        assert_eq!(store.live_recoveries(now).len(), 1);
        store.closed = true;
        assert!(store.live_recoveries(now).is_empty());
        store.closed = false;
        store.complete_retry(&id, true);
        assert!(store.live_recoveries(now).is_empty());
        assert!(store.clips.is_empty());
    }

    #[tokio::test]
    async fn capture_handoff_preserves_no_speech_and_failed_retry_audio_until_bounded_expiry() {
        for kind in [RecoveryKind::NoSpeech, RecoveryKind::CloudFailed] {
            let data = tempfile::tempdir().unwrap();
            let files = super::super::storage::CaptureFiles::create(data.path()).unwrap();
            let source = files.audio_path();
            let mut writer = hound::WavWriter::create(
                &source,
                hound::WavSpec {
                    channels: 1,
                    sample_rate: 16000,
                    bits_per_sample: 16,
                    sample_format: hound::SampleFormat::Int,
                },
            )
            .unwrap();
            writer.write_sample(1_i16).unwrap();
            writer.finalize().unwrap();
            files.writer_stopped(false);
            let mut store = Store::default();
            let recovery = store
                .retain(&data.path().join("recovery"), &source, u64::MAX, kind)
                .unwrap();
            let kept = store.clips[0].path.clone();
            let expires = store.clips[0].expires;
            drop(files);
            assert!(
                !source.exists(),
                "handoff moves, rather than duplicates, capture audio"
            );
            assert!(kept.exists());
            store.expire(expires - Duration::from_millis(1));
            assert!(kept.exists());
            assert_eq!(
                recovery.expires_in_ms,
                if kind == RecoveryKind::NoSpeech {
                    30_000
                } else {
                    600_000
                }
            );
            store.expire(expires);
            assert!(!kept.exists());
            tokio::time::timeout(Duration::from_secs(15), async {
                while source.parent().unwrap().exists() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
        }
    }
    fn clip(dir: &Path, kind: RecoveryKind) -> Clip {
        let id = uuid::Uuid::new_v4().to_string();
        let path = dir.join(&id);
        super::availability_tests::writer(&path).finalize().unwrap();
        Clip {
            origin: Default::default(),
            source: std::sync::Arc::new(Mutex::new(Source::Fresh)),
            _capture_files: None,
            trace: None,
            _trace_lease: None,
            _retry_trace_lease: None,
            recovery: Recovery {
                generation: 1,
                id,
                kind,
                engine_short: "Whisper".into(),
                alt_engine_short: None,
                alt_engine_id: None,
                expires_in_ms: kind.ttl_ms(),
                retry_ready: true,
                retry_failed: false,
                partial: None,
                unsaved: false,
                delivery_issue: None,
                source_changed: false,
            },
            target: path.clone(),
            path,
            retry_generation: None,
            last_failed_retry: None,
            disk: None,
            retry_selection: None,
            expires: Instant::now() + Duration::from_millis(kind.ttl_ms()),
            busy: false,
            retire_after_retry: false,
            announced: false,
            terminal: Default::default(),
        }
    }
    #[test]
    fn a_cloud_origin_can_use_the_sole_installed_model_after_a_switch_to_local() {
        let dir = tempfile::tempdir().unwrap();
        let mut clip = clip(dir.path(), RecoveryKind::CloudFailed);
        clip.origin = super::super::origin::Origin::Cloud("soniox".into());
        let candidate = ("small".to_string(), "whisper".to_string());
        assert_eq!(
            alternative_for(&clip, std::slice::from_ref(&candidate), Some("small")),
            Some(candidate)
        );
    }

    #[test]
    fn recovery_resolution_uses_saved_uuid_after_mapping_eviction() {
        let dir = tempfile::tempdir().unwrap();
        let mut clip = clip(dir.path(), RecoveryKind::CloudFailed);
        clip.recovery.generation = u64::MAX;
        let id = uuid::Uuid::new_v4().to_string();
        clip.trace = Some(crate::observability::Trace {
            generation: u64::MAX,
            id: id.clone(),
            properties: vec![],
        });
        assert!(crate::observability::trace_id(u64::MAX).is_none());
        crate::product_analytics::take_test_captures();
        resolve_clip(&clip, "expired");
        resolve_clip(&clip, "discarded");
        let events = crate::product_analytics::take_test_captures();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].0, "recovery_resolved");
        assert_eq!(events[0].2.as_deref(), Some(id.as_str()));
    }
    #[tokio::test]
    async fn explicitly_discarded_retry_has_one_terminal_and_no_failure() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::default();
        let mut clip = clip(dir.path(), RecoveryKind::CloudFailed);
        clip.retry_generation = Some(2);
        clip.busy = true;
        let id = clip.recovery.id.clone();
        let terminal = clip.terminal.clone();
        store.insert(clip).unwrap();
        let (cancel, cancelled) = tokio::sync::watch::channel(false);
        store.active_retry = Some((id, 2, cancel));
        store.discard_generation(2);
        assert_eq!(
            cancellable_retry(cancelled, std::future::pending::<Result<(), String>>()).await,
            Err(RetryError::Cancelled)
        );
        assert!(
            !claim_terminal(&terminal),
            "a second terminal would be emitted"
        );
        assert_eq!(retry_resolution(false, true, false), "discarded");
        assert_eq!(retry_resolution(false, false, false), "retried_failed");
        assert_eq!(retry_resolution(true, false, true), "transcribed_anyway");
    }
    fn registration() -> RetryRegistration {
        let (cancel, cancelled) = tokio::sync::watch::channel(false);
        RetryRegistration {
            generation: 77,
            cancel,
            cancelled,
        }
    }
    #[tokio::test]
    async fn no_speech_retry_at_29s_survives_30s_then_success_or_failure_retires_audio() {
        for succeeds in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let mut store = Store::default();
            let mut clip = clip(dir.path(), RecoveryKind::NoSpeech);
            // The 30-second lease has one second left when Retry is accepted.
            clip.expires = Instant::now() + Duration::from_secs(1);
            let deadline = clip.expires;
            let id = clip.recovery.id.clone();
            let path = clip.path.clone();
            store.insert(clip).unwrap();
            let lease = store.lease(&id, true, registration).unwrap();
            assert!(store.clips[0].busy);
            assert_eq!(store.clips[0].retry_generation, Some(77));
            assert_eq!(store.active_retry.as_ref().unwrap().1, 77);
            let (finish, finished) = tokio::sync::oneshot::channel();
            let retry =
                cancellable_retry(lease.cancelled.clone(), async { finished.await.unwrap() });
            tokio::pin!(retry);
            assert!(tokio::time::timeout(Duration::from_millis(1), &mut retry)
                .await
                .is_err());
            store.expire(deadline);
            assert!(
                path.exists(),
                "expiry removed the accepted retry's original"
            );
            assert!(lease.file.path().exists());
            assert!(!*lease.cancelled.borrow(), "expiry cancelled accepted work");
            assert!(store.live_recoveries(deadline).is_empty());
            assert!(tokio::time::timeout(Duration::from_millis(1), &mut retry)
                .await
                .is_err());
            finish
                .send(if succeeds {
                    Ok(())
                } else {
                    Err("provider failure".into())
                })
                .unwrap();
            let result = retry.await;
            assert_eq!(
                result,
                if succeeds {
                    Ok(())
                } else {
                    Err(RetryError::Failed)
                }
            );
            assert!(claim_terminal(&lease.terminal));
            store.complete_retry(&id, succeeds);
            assert!(!path.exists());
            assert!(store.clips.is_empty());
            assert!(store.active_retry.is_none());
            assert!(!claim_terminal(&lease.terminal));
            store.clear();
        }
    }
    #[test]
    fn cap_eviction_preserves_busy_original_unless_retry_succeeds() {
        for succeeds in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let mut store = Store::default();
            let first = clip(dir.path(), RecoveryKind::CloudFailed);
            let id = first.recovery.id.clone();
            let path = first.path.clone();
            store.insert(first).unwrap();
            let lease = store.lease(&id, false, registration).unwrap();
            for _ in 0..3 {
                store
                    .insert(clip(dir.path(), RecoveryKind::Integrity))
                    .unwrap();
            }
            assert_eq!(store.clips.len(), 3);
            assert!(path.exists());
            assert!(!*lease.cancelled.borrow());
            assert!(!store.clips[0].retire_after_retry);
            store.complete_retry(&id, succeeds);
            assert_eq!(path.exists(), !succeeds);
            assert_eq!(store.clips.len(), if succeeds { 2 } else { 3 });
            store.clear();
        }
    }
    #[test]
    fn retired_retry_failure_never_claims_audio_is_still_kept() {
        assert_eq!(
            retry_error_message(RetryError::Failed, false),
            "Retry failed; recording is no longer available"
        );
        assert_eq!(
            retry_error_message(RetryError::Cancelled, false),
            "Retry discarded"
        );
        assert_eq!(
            retry_error_message(RetryError::Failed, true),
            "Retry failed; recording remains available until expiry"
        );
    }
    #[test]
    fn another_retry_cannot_replace_the_accepted_cancellation_registration() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::default();
        store
            .insert(clip(dir.path(), RecoveryKind::CloudFailed))
            .unwrap();
        store
            .insert(clip(dir.path(), RecoveryKind::CloudFailed))
            .unwrap();
        let first = store.clips[0].recovery.id.clone();
        let second = store.clips[1].recovery.id.clone();
        let lease = store.lease(&first, false, registration).unwrap();
        assert_eq!(
            store.lease(&second, false, registration).err().as_deref(),
            Some("Dictation is busy")
        );
        assert_eq!(store.active_retry.as_ref().unwrap().0, first);
        assert!(!*lease.cancelled.borrow());
        store.clear();
    }
    #[tokio::test]
    async fn cancel_pending_retry_then_new_recording_can_stop() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let flag = audio::StopInFlightGuard::flag();
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::default();
        let clip = clip(dir.path(), RecoveryKind::CloudFailed);
        let id = clip.recovery.id.clone();
        store.insert(clip).unwrap();
        retry_setup(flag.clone(), || Ok(())).unwrap();
        let (cancel, cancelled) = tokio::sync::watch::channel(false);
        store.active_retry = Some((id, 2, cancel));
        store.clips[0].retry_generation = Some(2);
        let retry = cancellable_retry(cancelled, std::future::pending::<Result<(), String>>());
        tokio::pin!(retry);
        // Poll the pending decode before Escape/Discard cancels its generation.
        assert!(tokio::time::timeout(Duration::from_millis(1), &mut retry)
            .await
            .is_err());
        assert!(
            !audio::StopInFlightGuard::is_held(&flag),
            "retry must not own capture Stop"
        );
        store.discard_generation(2);
        assert!(tokio::time::timeout(Duration::from_secs(1), retry)
            .await
            .unwrap()
            .is_err());
        // The next take's stop path can acquire the actual StopInFlightGuard.
        let recording = AtomicBool::new(true);
        let stop = audio::StopInFlightGuard::try_acquire(
            flag.clone(),
            audio::current_recording_generation(),
        )
        .expect("next Stop was disabled");
        recording.store(false, Ordering::SeqCst);
        drop(stop);
        assert!(!recording.load(Ordering::SeqCst));
        assert!(!audio::StopInFlightGuard::is_held(&flag));
    }
    #[tokio::test]
    async fn new_take_cancels_retry_and_preserves_the_kept_clip() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::default();
        let mut clip = clip(dir.path(), RecoveryKind::CloudFailed);
        clip.busy = true;
        let id = clip.recovery.id.clone();
        let path = clip.path.clone();
        store.insert(clip).unwrap();
        let (cancel, cancelled) = tokio::sync::watch::channel(false);
        store.active_retry = Some((id.clone(), 2, cancel));
        store.cancel_retry();
        assert!(
            cancellable_retry(cancelled, std::future::pending::<Result<(), String>>())
                .await
                .is_err()
        );
        store.complete_retry(&id, false);
        assert!(path.exists());
        assert!(!store.clips[0].busy);
        store.clear();
    }
    #[test]
    fn failed_storage_handoff_keeps_fallback_until_exit() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("capture.wav");
        std::fs::write(&source, b"capture").unwrap();
        let unavailable = dir.path().join("not-a-directory");
        std::fs::write(&unavailable, b"blocked").unwrap();
        let mut store = Store::default();
        store.fallback.push((source.clone(), None));
        assert!(store
            .retain(&unavailable, &source, 1, RecoveryKind::Integrity)
            .is_err());
        assert!(source.exists());
        assert!(store.clips.is_empty());
        store.clear();
        assert!(!source.exists());
    }
    #[test]
    fn alternative_keeps_model_identifier_separate_from_label() {
        let dir = tempfile::tempdir().unwrap();
        let mut clip = clip(dir.path(), RecoveryKind::RemoteOffline);
        clip.recovery
            .set_alternative(Some(("small.en".into(), "whisper".into())));
        let value = serde_json::to_value(clip.recovery).unwrap();
        assert_eq!(value["alt_engine_short"], "Whisper Small");
        assert_eq!(value["alt_engine_id"], "small.en");
    }
    #[test]
    fn ttl_cap_discard_retry_and_exit_delete_owned_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::default();
        let first = clip(dir.path(), RecoveryKind::NoSpeech);
        let path = first.path.clone();
        store.insert(first).unwrap();
        store.expire(Instant::now() + Duration::from_secs(31));
        assert!(!path.exists());
        assert_eq!(RecoveryKind::NoSpeech.ttl_ms(), 30_000);
        assert_eq!(RecoveryKind::CloudFailed.ttl_ms(), 600_000);
        assert!(!saved_on_disk(false, true, RecoveryKind::NoSpeech));
        assert!(!saved_on_disk(false, true, RecoveryKind::MicDroppedEmpty));
        assert!(saved_on_disk(false, true, RecoveryKind::CloudFailed));
        assert!(saved_on_disk(true, true, RecoveryKind::Integrity));
        assert!(saved_on_disk(true, false, RecoveryKind::CloudFailed));
        assert!(!saved_on_disk(true, true, RecoveryKind::NoSpeech));
        assert!(!saved_on_disk(false, false, RecoveryKind::CloudFailed));
        let first = clip(dir.path(), RecoveryKind::CloudFailed);
        let path = first.path.clone();
        store.insert(first).unwrap();
        for _ in 0..3 {
            store
                .insert(clip(dir.path(), RecoveryKind::Integrity))
                .unwrap();
        }
        assert_eq!(store.clips.len(), 3);
        assert!(!path.exists());
        let id = store.clips[0].recovery.id.clone();
        let path = store.clips[0].path.clone();
        store.discard(&id);
        assert!(!path.exists());
        let paths: Vec<_> = store.clips.iter().map(|c| c.path.clone()).collect();
        store.clear();
        assert!(paths.iter().all(|p| !p.exists()));
    }
    #[test]
    fn failed_retry_retains_successful_retry_deletes_and_exit_cleans_leases() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::default();
        let mut clip = clip(dir.path(), RecoveryKind::CloudFailed);
        clip.busy = true;
        let id = clip.recovery.id.clone();
        let path = clip.path.clone();
        store.insert(clip).unwrap();
        store.complete_retry(&id, false);
        assert!(path.exists());
        assert!(!store.clips[0].busy);
        store.complete_retry(&id, true);
        assert!(!path.exists());
        assert!(store.clips.is_empty());
        let lease = dir.path().join("retry-copy.wav");
        std::fs::write(&lease, b"clip").unwrap();
        store.leases.push(lease.clone());
        store.clear();
        assert!(!lease.exists());
    }
    #[test]
    fn discard_retires_only_its_queued_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::default();
        let first = clip(dir.path(), RecoveryKind::NoSpeech);
        let id = first.recovery.id.clone();
        let other = clip(dir.path(), RecoveryKind::CloudFailed);
        let other_id = other.recovery.id.clone();
        store.insert(first).unwrap();
        store.insert(other).unwrap();
        queue_recoveries(&store);
        store.discard(&id);
        assert!(!recovery_is_queued(&id));
        assert!(recovery_is_queued(&other_id));
        store.clear();
        assert!(!recovery_is_queued(&other_id));
    }
    #[test]
    fn successful_retry_retires_queued_recovery_but_failure_preserves_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::default();
        let clip = clip(dir.path(), RecoveryKind::CloudFailed);
        let id = clip.recovery.id.clone();
        store.insert(clip).unwrap();
        queue_recoveries(&store);
        store.complete_retry(&id, false);
        assert!(recovery_is_queued(&id));
        store.complete_retry(&id, true);
        assert!(!recovery_is_queued(&id));
    }
    #[test]
    fn generation_expiry_eviction_and_reset_also_retire_queued_recoveries() {
        for deletion in ["generation", "expiry", "eviction", "reset"] {
            let dir = tempfile::tempdir().unwrap();
            let mut store = Store::default();
            let first = clip(dir.path(), RecoveryKind::NoSpeech);
            let id = first.recovery.id.clone();
            store.insert(first).unwrap();
            queue_recoveries(&store);
            match deletion {
                "generation" => store.discard_generation(1),
                "expiry" => store.expire(Instant::now() + Duration::from_secs(31)),
                "eviction" => {
                    for _ in 0..3 {
                        store
                            .insert(clip(dir.path(), RecoveryKind::Integrity))
                            .unwrap();
                    }
                }
                "reset" => store.clear(),
                _ => unreachable!(),
            }
            assert!(!recovery_is_queued(&id), "{deletion}");
            store.clear();
        }
    }
    fn queue_recoveries(store: &Store) {
        crate::commands::pill_feedback::with_queue_for_test(|queued| {
            for clip in &store.clips {
                queued.push((
                    "dictation-recovery",
                    serde_json::to_value(&clip.recovery).unwrap(),
                ));
            }
        });
    }
    fn recovery_is_queued(id: &str) -> bool {
        crate::commands::pill_feedback::with_queue_for_test(|queued| {
            queued.iter().any(|(event, payload)| {
                *event == "dictation-recovery" && payload["id"].as_str() == Some(id)
            })
        })
    }
    #[test]
    fn every_recovery_kind_has_only_safe_metadata_and_the_correct_ttl() {
        let dir = tempfile::tempdir().unwrap();
        for kind in [
            RecoveryKind::CloudFailed,
            RecoveryKind::NetworkOffline,
            RecoveryKind::ModelMissing,
            RecoveryKind::RemoteOffline,
            RecoveryKind::NoSpeech,
            RecoveryKind::Integrity,
            RecoveryKind::MicDroppedEmpty,
        ] {
            let clip = clip(dir.path(), kind);
            let value = serde_json::to_value(&clip.recovery).unwrap();
            assert_eq!(value.as_object().unwrap().len(), 8);
            assert!(value.get("path").is_none());
            assert!(value.get("text").is_none());
            assert_eq!(
                value["expires_in_ms"],
                if kind == RecoveryKind::NoSpeech {
                    30_000
                } else {
                    600_000
                }
            );
            assert!(uuid::Uuid::parse_str(value["id"].as_str().unwrap()).is_ok());
        }
    }

    #[test]
    fn all_problem_paths_keep_the_wav_and_emit_only_recovery_metadata() {
        use tauri::Listener;
        let dir = tempfile::tempdir().unwrap();
        let app = tauri::test::mock_app();
        let received = std::sync::Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
        let listener = received.clone();
        app.listen_any("dictation-recovery", move |event| {
            listener
                .lock()
                .unwrap()
                .push(serde_json::from_str(event.payload()).unwrap())
        });
        let mut store = Store::default();
        for kind in [
            RecoveryKind::CloudFailed,
            RecoveryKind::NetworkOffline,
            RecoveryKind::ModelMissing,
            RecoveryKind::RemoteOffline,
            RecoveryKind::NoSpeech,
            RecoveryKind::Integrity,
            RecoveryKind::MicDroppedEmpty,
        ] {
            let source = dir.path().join("capture.wav");
            let mut writer = hound::WavWriter::create(
                &source,
                hound::WavSpec {
                    channels: 1,
                    sample_rate: 16000,
                    bits_per_sample: 16,
                    sample_format: hound::SampleFormat::Int,
                },
            )
            .unwrap();
            writer.write_sample(1_i16).unwrap();
            writer.finalize().unwrap();
            let recovery = store.retain(dir.path(), &source, 42, kind).unwrap();
            assert!(!source.exists());
            assert!(store.clips[0].path.exists());
            assert_eq!(
                store.clips[0].path.file_stem().unwrap().to_str(),
                Some(recovery.id.as_str())
            );
            emit_recovery(app.handle(), &recovery);
            let mut expected = serde_json::to_value(&recovery).unwrap();
            expected["renderer_epoch"] = 0.into();
            assert_eq!(received.lock().unwrap().last(), Some(&expected));
            store.clear();
        }
        assert_eq!(received.lock().unwrap().len(), 7);
    }

    #[test]
    fn explicit_generation_discard_is_scoped_even_for_retry_audio() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::default();
        let mut older = clip(dir.path(), RecoveryKind::CloudFailed);
        older.recovery.generation = 1;
        let older_path = older.path.clone();
        store.insert(older).unwrap();
        let mut retried = clip(dir.path(), RecoveryKind::CloudFailed);
        retried.recovery.generation = 2;
        retried.retry_generation = Some(3);
        let retry_path = retried.path.clone();
        store.insert(retried).unwrap();
        store.discard_generation(3);
        assert!(!retry_path.exists());
        assert!(older_path.exists());
        store.clear();
    }

    #[test]
    fn live_header_is_not_retryable_until_finalized() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let mut writer = hound::WavWriter::create(
            file.path(),
            hound::WavSpec {
                channels: 1,
                sample_rate: 16000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        writer.write_sample(10_i16).unwrap();
        assert!(!finalized_wav(file.path()));
        writer.finalize().unwrap();
        assert!(finalized_wav(file.path()));
    }
}
