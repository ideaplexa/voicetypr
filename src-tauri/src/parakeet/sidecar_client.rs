use super::process::ParakeetSidecar;
use super::protocol::{dispatch_cancellable, timed_request, validate_load_response};
use crate::parakeet::error::ParakeetError;
use crate::parakeet::messages::{ParakeetCommand, ParakeetResponse};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::async_runtime::RwLock;
use tauri::AppHandle;
use tokio::sync::OwnedRwLockWriteGuard;

/// The sidecar slot owned by one in-flight request. Once the request's command
/// may have reached the child (`armed`), dropping this without a clean reply,
/// including when the whole task is aborted (Escape), retires the child so no
/// later request can read this request's late output.
pub(super) struct HeldSlot {
    /// Declared before `guard` so the load marker clears before the slot is released.
    pub(super) loading: Option<LoadingModel>,
    pub(super) guard: Option<OwnedRwLockWriteGuard<Option<ParakeetSidecar>>>,
    pub(super) armed: bool,
}

impl Drop for HeldSlot {
    fn drop(&mut self) {
        if self.armed {
            if let Some(guard) = self.guard.as_mut() {
                ParakeetClient::clear_sidecar(guard);
            }
        }
    }
}

pub(super) fn is_cancelled(cancel: Option<&Arc<AtomicBool>>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
}

pub(super) fn cancelled_error() -> ParakeetError {
    ParakeetError::SidecarError {
        code: "cancelled".to_string(),
        message: "Cancelled by user".to_string(),
    }
}

/// Resolves once `cancel` becomes `true`, reusing a single interval timer
/// instead of registering a new sleep timer on every select iteration.
pub(super) async fn wait_until_cancelled(cancel: &AtomicBool) {
    if cancel.load(Ordering::Relaxed) {
        return;
    }
    let mut interval = tokio::time::interval(Duration::from_millis(100));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    interval.tick().await;
    while !cancel.load(Ordering::Relaxed) {
        interval.tick().await;
    }
}

/// Waits for the sidecar slot, giving up as soon as the request is cancelled.
pub(super) async fn acquire_slot(
    inner: Arc<RwLock<Option<ParakeetSidecar>>>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<OwnedRwLockWriteGuard<Option<ParakeetSidecar>>, ParakeetError> {
    if is_cancelled(cancel) {
        return Err(cancelled_error());
    }
    let Some(flag) = cancel else {
        return Ok(inner.write_owned().await);
    };
    tokio::select! {
        biased;
        () = wait_until_cancelled(flag) => Err(cancelled_error()),
        guard = inner.write_owned() => Ok(guard),
    }
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
pub(crate) enum SlotRun {
    Busy,
    Closed,
    NoChild,
    Ran(Result<ParakeetResponse, ParakeetError>),
}

pub struct ParakeetClient {
    pub(super) binary_name: String,
    pub(super) inner: Arc<RwLock<Option<ParakeetSidecar>>>,
    pub(super) loading_model: Arc<AtomicBool>,
}

/// Marks the sidecar as loading a model while an admitted load holds the slot.
pub(super) struct LoadingModel(Arc<AtomicBool>);

impl LoadingModel {
    pub(super) fn start(flag: &Arc<AtomicBool>) -> Self {
        flag.store(true, Ordering::SeqCst);
        Self(flag.clone())
    }
}

impl Drop for LoadingModel {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl ParakeetClient {
    pub fn new(binary_name: impl Into<String>) -> Self {
        Self {
            binary_name: binary_name.into(),
            inner: Arc::new(RwLock::new(None)),
            loading_model: Arc::new(AtomicBool::new(false)),
        }
    }

    /// True while an admitted model load holds the sidecar, not while it waits.
    pub fn is_loading_model(&self) -> bool {
        self.loading_model.load(Ordering::SeqCst)
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub(crate) fn needs_recording_load(&self, id: &str, version: &str) -> bool {
        self.inner.try_read().is_ok_and(|slot| {
            !slot
                .as_ref()
                .is_some_and(|child| child.has_loaded_model(id, Some(version)))
        })
    }

    pub(crate) fn has_idle_model(&self) -> bool {
        self.inner.try_read().is_ok_and(|slot| {
            slot.as_ref()
                .is_some_and(|child| child.loaded_model.is_some())
        })
    }

    pub(super) fn clear_sidecar(slot: &mut Option<ParakeetSidecar>) {
        if let Some(sidecar) = slot.take() {
            sidecar.kill();
        }
    }

    pub async fn send(
        &self,
        app: &AppHandle,
        command: &ParakeetCommand,
    ) -> Result<ParakeetResponse, ParakeetError> {
        self.send_holding_slot(
            command,
            None,
            |_, _| {},
            || ParakeetSidecar::spawn(app, &self.binary_name),
        )
        .await
    }

    pub async fn send_with_progress_and_cancel<F>(
        &self,
        app: &AppHandle,
        command: &ParakeetCommand,
        cancel_flag: Option<Arc<AtomicBool>>,
        progress_callback: F,
    ) -> Result<ParakeetResponse, ParakeetError>
    where
        F: FnMut(f32, Option<&str>),
    {
        self.send_holding_slot(command, cancel_flag, progress_callback, || {
            ParakeetSidecar::spawn(app, &self.binary_name)
        })
        .await
    }

    /// Like [`Self::send`], but a request whose caller gave up (`abandoned`)
    /// while it waited for the slot is dropped at admission without touching
    /// the child. Once admitted it runs to the end, so it never retires it.
    #[cfg(target_os = "macos")]
    pub async fn send_unless_abandoned(
        &self,
        app: &AppHandle,
        command: &ParakeetCommand,
        abandoned: &AtomicBool,
    ) -> Result<ParakeetResponse, ParakeetError> {
        let timeout_secs = command.request_timeout_secs();
        let admission =
            crate::transcription::engine_clock::queue(acquire_slot(self.inner.clone(), None));
        let guard = tokio::time::timeout(Duration::from_secs(timeout_secs), admission)
            .await
            .map_err(|_| ParakeetError::Timeout {
                operation: command.operation_name().to_string(),
                timeout_secs,
            })??;
        if abandoned.load(Ordering::SeqCst) {
            return Err(cancelled_error());
        }
        self.run_holding(
            guard,
            command,
            None,
            |_, _| {},
            || ParakeetSidecar::spawn(app, &self.binary_name),
        )
        .await
    }

    /// Background work such as a keep-warm inference: waits at most `wait`
    /// for the slot and never spawns a child.
    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    pub(crate) async fn send_when_free(
        &self,
        command: &ParakeetCommand,
        wait: Duration,
        active: impl Fn() -> bool,
    ) -> SlotRun {
        let guard = if wait.is_zero() {
            let Ok(guard) = self.inner.clone().try_write_owned() else {
                return SlotRun::Busy;
            };
            guard
        } else {
            tokio::select! {
                result = tokio::time::timeout(wait, self.inner.clone().write_owned()) => {
                    let Ok(guard) = result else { return SlotRun::Busy };
                    guard
                }
                () = async {
                    let mut interval = tokio::time::interval(Duration::from_millis(100));
                    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                    interval.tick().await;
                    while active() {
                        interval.tick().await;
                    }
                } => return SlotRun::Closed,
            }
        };
        if !active() {
            return SlotRun::Closed;
        }
        let mut slot = HeldSlot {
            loading: None,
            guard: Some(guard),
            armed: false,
        };
        let Some(sidecar) = slot.guard.as_mut().and_then(|g| g.as_mut()) else {
            return SlotRun::NoChild;
        };
        // Speculative dictation may only use the resident model. Check under
        // the same slot hold as the write, so an unload cannot race the request.
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        if let ParakeetCommand::Transcribe {
            model_id,
            model_version,
            ..
        } = command
        {
            if !model_id
                .as_deref()
                .is_some_and(|id| sidecar.has_loaded_model(id, model_version.as_deref()))
            {
                return SlotRun::Closed;
            }
        }
        let invalidates = ParakeetSidecar::command_invalidates_loaded_model(command);
        slot.armed = true;
        match sidecar.write_warm(command, active).await {
            Ok(false) => {
                slot.armed = false;
                return SlotRun::Closed;
            }
            Err(error) => {
                if invalidates {
                    sidecar.loaded_model = None;
                }
                return SlotRun::Ran(Err(error));
            }
            Ok(true) => {
                if invalidates {
                    sidecar.loaded_model = None;
                }
            }
        }
        let response = timed_request(
            command,
            sidecar.read_response(command, None::<&mut fn(f32, Option<&str>)>, None),
        )
        .await;
        slot.armed = !matches!(response, Ok(_) | Err(ParakeetError::SidecarError { .. }));
        SlotRun::Ran(response)
    }

    pub(super) async fn acquire_slot_for(
        &self,
        command: &ParakeetCommand,
        cancel_flag: Option<&Arc<AtomicBool>>,
    ) -> Result<OwnedRwLockWriteGuard<Option<ParakeetSidecar>>, ParakeetError> {
        // Admission: wait for the slot (given up on cancel) before any attempt's
        // deadline starts, so an admitted command always gets its full execution
        // budget. A cancellable transcription request waits as long as its user
        // lets it: its pill says what it waits for. Any other wait is bounded by
        // the command's own budget.
        let timeout_secs = command.request_timeout_secs();
        let admission = crate::transcription::engine_clock::queue(acquire_slot(
            self.inner.clone(),
            cancel_flag,
        ));
        if cancel_flag.is_some()
            && crate::transcription::engine_clock::current()
                .is_some_and(|clock| clock.pauses_while_queued())
        {
            admission.await
        } else {
            match tokio::time::timeout(Duration::from_secs(timeout_secs), admission).await {
                Ok(guard) => guard,
                Err(_) => Err(ParakeetError::Timeout {
                    operation: command.operation_name().to_string(),
                    timeout_secs,
                }),
            }
        }
    }

    /// Runs one request while owning the sidecar slot. The slot is held
    /// outside the deadline-bounded attempts (see [`HeldSlot`]), so a request
    /// that ends without a clean reply, whether by timeout, cancel, crash,
    /// a pipe or protocol error, or its task being aborted, retires exactly the
    /// child it used before any other request can reach it. A request that is
    /// cancelled or runs out of time while still waiting for the slot, for
    /// example behind a live stream, returns and touches nothing.
    pub(super) async fn send_holding_slot<F, S, SFut>(
        &self,
        command: &ParakeetCommand,
        cancel_flag: Option<Arc<AtomicBool>>,
        progress_callback: F,
        spawn: S,
    ) -> Result<ParakeetResponse, ParakeetError>
    where
        F: FnMut(f32, Option<&str>),
        S: Fn() -> SFut,
        SFut: std::future::Future<Output = Result<ParakeetSidecar, ParakeetError>>,
    {
        let guard = self.acquire_slot_for(command, cancel_flag.as_ref()).await?;
        self.run_holding(guard, command, cancel_flag, progress_callback, spawn)
            .await
    }

    /// Runs one request in the slot `guard` holds; see [`Self::send_holding_slot`].
    pub(super) async fn run_holding<F, S, SFut>(
        &self,
        guard: OwnedRwLockWriteGuard<Option<ParakeetSidecar>>,
        command: &ParakeetCommand,
        cancel_flag: Option<Arc<AtomicBool>>,
        progress_callback: F,
        spawn: S,
    ) -> Result<ParakeetResponse, ParakeetError>
    where
        F: FnMut(f32, Option<&str>),
        S: Fn() -> SFut,
        SFut: std::future::Future<Output = Result<ParakeetSidecar, ParakeetError>>,
    {
        self.run_holding_inner(
            guard,
            command,
            cancel_flag,
            progress_callback,
            spawn,
            true,
            false,
        )
        .await
        .0
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run_holding_inner<F, S, SFut>(
        &self,
        guard: OwnedRwLockWriteGuard<Option<ParakeetSidecar>>,
        command: &ParakeetCommand,
        cancel_flag: Option<Arc<AtomicBool>>,
        progress_callback: F,
        spawn: S,
        allow_retry: bool,
        keep_guard_on_terminated: bool,
    ) -> (
        Result<ParakeetResponse, ParakeetError>,
        Option<OwnedRwLockWriteGuard<Option<ParakeetSidecar>>>,
    )
    where
        F: FnMut(f32, Option<&str>),
        S: Fn() -> SFut,
        SFut: std::future::Future<Output = Result<ParakeetSidecar, ParakeetError>>,
    {
        // The progress callback is shared across the (at most two) sequential
        // attempts; the two attempts never overlap, so the lock is uncontended.
        let progress = Arc::new(tokio::sync::Mutex::new(progress_callback));
        let held = Arc::new(tokio::sync::Mutex::new(Some(HeldSlot {
            loading: matches!(command, ParakeetCommand::LoadModel { .. })
                .then(|| LoadingModel::start(&self.loading_model)),
            guard: Some(guard),
            armed: false,
        })));
        let attempt_slot = held.clone();
        let spawn = &spawn;
        let invalidates = ParakeetSidecar::command_invalidates_loaded_model(command);
        let make_request = move |is_retry: bool, cancel: Option<Arc<AtomicBool>>| {
            let progress = progress.clone();
            let held = attempt_slot.clone();
            async move {
                let mut slot = held.lock().await;
                let Some(held_slot) = slot.as_mut() else {
                    return Err(ParakeetError::Terminated);
                };
                let Some(guard) = held_slot.guard.as_mut() else {
                    return Err(ParakeetError::Terminated);
                };
                if is_retry {
                    // The previous attempt's child died; this request still
                    // owns the slot, so it replaces that child and no other.
                    Self::clear_sidecar(guard);
                    held_slot.armed = false;
                }
                if guard.is_none() {
                    guard.replace(spawn().await?);
                }
                if is_cancelled(cancel.as_ref()) {
                    return Err(cancelled_error());
                }
                held_slot.armed = true;
                match guard.as_mut() {
                    Some(sidecar) => {
                        if invalidates {
                            sidecar.loaded_model = None;
                        }
                        let mut cb = progress.lock().await;
                        sidecar
                            .request_with_progress_and_cancel(command, Some(&mut *cb), cancel)
                            .await
                    }
                    None => Err(ParakeetError::Terminated),
                }
            }
        };

        // Delegate the dispatch: wraps attempts in `timed_request` (deadline
        // enforced even on the cancel path) and optionally retries once on
        // Terminated-while-not-cancelled.
        let response = if allow_retry {
            dispatch_cancellable(command, cancel_flag.clone(), make_request).await
        } else {
            timed_request(command, make_request(false, cancel_flag.clone())).await
        };

        // Only a reply the child finished cleanly (a result, or its own error
        // response) leaves it in sync; anything else retires it on drop.
        let clean = match &response {
            Ok(_) => true,
            Err(ParakeetError::SidecarError { code, .. }) => code.as_str() != "cancelled",
            _ => false,
        };
        let mut kept_guard = None;
        if let Some(mut slot) = held.lock().await.take() {
            if clean {
                slot.armed = false;
                if let Some(sidecar) = slot.guard.as_mut().and_then(|g| g.as_mut()) {
                    match &response {
                        Ok(resp) => {
                            if let ParakeetCommand::LoadModel {
                                model_id,
                                model_version,
                                eager_unload,
                                ..
                            } = command
                            {
                                if *eager_unload != Some(true)
                                    && validate_load_response(
                                        resp,
                                        model_id,
                                        model_version.as_deref(),
                                    )
                                    .is_ok()
                                {
                                    sidecar.loaded_model =
                                        Some((model_id.clone(), model_version.clone()));
                                }
                            }
                        }
                        Err(ParakeetError::SidecarError { code, .. })
                            if code == "model_not_loaded" =>
                        {
                            sidecar.loaded_model = None;
                        }
                        _ => {}
                    }
                }
                slot.loading = None;
                kept_guard = slot.guard.take();
            } else if keep_guard_on_terminated
                && matches!(response, Err(ParakeetError::Terminated))
                && !is_cancelled(cancel_flag.as_ref())
            {
                if let Some(guard) = slot.guard.as_mut() {
                    Self::clear_sidecar(guard);
                }
                slot.armed = false;
                slot.loading = None;
                kept_guard = slot.guard.take();
            }
        }

        (response, kept_guard)
    }
}
