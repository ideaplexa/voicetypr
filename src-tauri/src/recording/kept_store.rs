use super::*;

#[derive(Default)]
pub(super) struct Store {
    // Installed before the first clip; every permanent deletion retires its UI id.
    pub(super) app: Option<AppHandle>,
    pub(super) clips: VecDeque<Clip>,
    pub(super) deleting: HashMap<String, blocking::PendingDelete>,
    pub(super) closed: bool,
    pub(super) leases: Vec<PathBuf>,
    pub(super) borrowed_paths: HashMap<PathBuf, usize>,
    pub(super) active_retry: Option<(String, u64, tokio::sync::watch::Sender<bool>)>,
    pub(super) fallback: Vec<(PathBuf, Option<super::storage::CaptureFiles>)>,
}

pub(super) fn has_unexpired_clips() -> bool {
    let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    store.expire(Instant::now());
    !store.clips.is_empty()
}

impl Store {
    pub(super) fn live_recoveries(&self, now: Instant) -> Vec<serde_json::Value> {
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
    pub(super) fn retain(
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
    pub(super) fn retain_attempt(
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
        if persistent::ensure_private_dir(dir).is_err() && kind != RecoveryKind::Incomplete {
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
    pub(super) fn cancel_retry(&mut self) {
        if let Some((_, generation, cancel)) = self.active_retry.take() {
            super::queue::cancel_retry_dispatch(generation);
            let _ = cancel.send(true);
        }
    }
    pub(super) fn discard(&mut self, id: &str) -> bool {
        self.discard_resolved(id, "discarded")
    }
    pub(super) fn discard_resolved(&mut self, id: &str, resolution: &str) -> bool {
        if let Some(clip) = self.take(id) {
            resolve_clip(&clip, resolution);
            clip.remove_audio();
        }
        !self.clips.iter().any(|c| c.recovery.id == id)
    }
    /// Retire ownership/UI and commit deletion intent before removing audio.
    /// Missing-file reconciliation already probed the WAV outside STORE.
    pub(super) fn take(&mut self, id: &str) -> Option<Clip> {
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
    pub(super) fn retire_ui_id(&self, id: &str) {
        if let Some(app) = &self.app {
            crate::commands::pill_feedback::expire_kept_id(app, id);
        } else {
            crate::commands::pill_feedback::retire_kept_id(id);
        }
    }
    pub(super) fn discard_generation(&mut self, generation: u64) {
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
    pub(super) fn retire_automatically(&mut self, id: &str, resolution: &'static str) -> bool {
        if let Some(clip) = self.clips.iter_mut().find(|c| c.recovery.id == id) {
            if clip.busy {
                clip.retire_after_retry = true;
                return false;
            }
        }
        self.discard_resolved(id, resolution)
    }
    pub(super) fn expire(&mut self, now: Instant) {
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
    pub(super) fn availability_paths(&self, include_busy: Option<&str>) -> Vec<Availability> {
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
    pub(super) fn apply_availability(&mut self, probes: Vec<Availability>) {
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
    pub(super) fn insert(&mut self, clip: Clip) -> Result<(), String> {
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
    pub(super) fn complete_retry(&mut self, id: &str, succeeded: bool) {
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
    pub(super) fn promote(&mut self, id: &str) -> bool {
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
    pub(super) fn poll_finalization(
        &mut self,
        id: &str,
        now: Instant,
    ) -> Option<(bool, Option<Recovery>)> {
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
    pub(super) fn clear(&mut self) {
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
    pub(super) fn clear_for_reset(&mut self) -> Result<(), String> {
        // Do not race a detached deletion that could restore an owner after the
        // storage reset. The user can retry Reset when its Delete has completed.
        if !self.deleting.is_empty() {
            return Err("Could not clear audio storage".into());
        }
        self.clear();
        Ok(())
    }
}

pub(super) struct Lease {
    pub(super) receipt: crate::commands::text::RetryPaste,
    pub(super) origin: super::origin::Origin,
    pub(super) source: std::sync::Arc<Mutex<Source>>,
    pub(super) save_only: bool,
    pub(super) previous_issue: Option<DeliveryIssue>,
    pub(super) id: String,
    pub(super) selection: Option<RetrySelection>,
    pub(super) kind: RecoveryKind,
    pub(super) file: tempfile::NamedTempFile,
    pub(super) terminal: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(super) trace: Option<crate::observability::Trace>,
    pub(super) original_generation: u64,
    pub(super) generation: u64,
    pub(super) cancelled: tokio::sync::watch::Receiver<bool>,
}
pub(super) struct RetryRegistration {
    pub(super) generation: u64,
    pub(super) cancel: tokio::sync::watch::Sender<bool>,
    pub(super) cancelled: tokio::sync::watch::Receiver<bool>,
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
    pub(super) fn lease(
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
