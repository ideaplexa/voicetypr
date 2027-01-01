use super::{
    delivery::{DeliveryError, LocalPolishDelivery, VerifiedModel},
    server::Server,
};
use crate::ai::{
    output_guard::{self, OutputGuardReason},
    prompts::EnhancementPreset,
};
use sha2::{Digest, Sha256};
use std::{
    future::Future,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tauri::{AppHandle, Manager};
use tauri_plugin_store::StoreExt;
use tokio::{
    sync::{Mutex, OwnedMutexGuard},
    time::{sleep, timeout_at, Instant},
};
use tokio_util::sync::CancellationToken;

pub(crate) const FLAG: &str = "labs_local_polish_enabled";
pub(super) const BUDGET: Duration = Duration::from_secs(3);
pub(super) const LOAD_CEILING: Duration = Duration::from_secs(60);
const PROMPT: &[u8] = include_bytes!("../../models/local-polish/prompt.txt");

pub(crate) fn flag_on(app: &AppHandle) -> bool {
    app.store("settings")
        .ok()
        .and_then(|store| store.get(FLAG))
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

#[cfg(test)]
pub(crate) fn save_flag<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
    enabled: Option<bool>,
) {
    if let Some(enabled) = enabled {
        store.set(FLAG, serde_json::json!(enabled));
    }
}

pub(crate) fn sync_admission(app: &AppHandle) {
    if let Some(labs) = app.try_state::<Labs>() {
        if let Some(enabled) = admitted(app) {
            labs.set_enabled(enabled);
        }
    }
}

fn admitted(app: &AppHandle) -> Option<bool> {
    if !crate::release_channel::IS_PRERELEASE_BUILD
        || !flag_on(app)
        || crate::ai::keep_words::read(app)
    {
        return Some(false);
    }
    let own_provider_ready = crate::commands::ai::has_ai_model_and_key(app).ok()?;
    if own_provider_ready {
        return Some(false);
    }
    let state = app.try_state::<crate::AppState>()?;
    let licence = state.license_cache.try_read().ok()?;
    Some(crate::ai::builtin::eligible(true, false, &licence))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reason {
    Missing,
    Repairing,
    Unsupported,
    Corrupt,
    Busy,
    Crash,
    BadReply,
    Denied,
    Timeout,
    Warming,
    InputLimit,
    Guard(OutputGuardReason),
}

impl Reason {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Missing => "model_missing",
            Self::Repairing => "model_repairing",
            Self::Unsupported => "unsupported",
            Self::Corrupt => "verification_failed",
            Self::Busy => "busy",
            Self::Crash => "helper_failed",
            Self::BadReply => "bad_reply",
            Self::Denied => "cancelled",
            Self::Timeout => "timeout",
            Self::Warming => "warming",
            Self::InputLimit => "input_limit",
            Self::Guard(reason) => reason.code(),
        }
    }
}

pub(crate) struct Selection {
    pub flag: bool,
    pub desktop: bool,
    pub byok: bool,
    pub installed: bool,
    pub preset: EnhancementPreset,
    pub translate: bool,
    pub keep_words: bool,
}

pub(crate) fn local_selected(s: Selection) -> bool {
    s.flag
        && s.desktop
        && !s.byok
        && s.installed
        && s.preset == EnhancementPreset::CleanDictation
        && !s.translate
        && !s.keep_words
}

pub(crate) async fn dispatch<T, O, L, C>(
    selected: bool,
    input: T,
    local: impl FnOnce(T) -> L,
    configured: impl FnOnce(T) -> C,
) -> O
where
    L: Future<Output = O>,
    C: Future<Output = O>,
{
    if selected {
        local(input).await
    } else {
        configured(input).await
    }
}

pub(super) fn checked_prompt<'a>(bytes: &'a [u8], sha256: &str) -> Result<&'a str, Reason> {
    if format!("{:x}", Sha256::digest(bytes)) != sha256 {
        return Err(Reason::Corrupt);
    }
    std::str::from_utf8(bytes).map_err(|_| Reason::Corrupt)
}

#[derive(Default)]
pub(crate) struct Phase {
    cold: AtomicBool,
    requesting: AtomicBool,
}

impl Phase {
    pub(super) fn requesting(&self) {
        self.requesting.store(true, Ordering::SeqCst);
    }
}

pub(crate) struct Attempt {
    output: Result<String, Reason>,
    pub(crate) added_ms: u64,
    cold: bool,
}

impl Attempt {
    #[cfg(test)]
    pub(super) fn result(&self) -> Result<&str, Reason> {
        self.output.as_deref().map_err(|e| *e)
    }
    pub(super) fn counter(&self) -> String {
        let outcome = self.output.as_ref().map_or_else(|e| e.code(), |_| "ok");
        format!(
            "route=local outcome={outcome} added_ms={} cold={}",
            self.added_ms, self.cold
        )
    }

    #[allow(dead_code)]
    pub(crate) fn report(self, log: impl FnOnce(String)) -> Result<String, Reason> {
        log(self.counter());
        self.output
    }
}

#[allow(dead_code)]
pub(crate) async fn complete_once<F: Future<Output = Result<String, Reason>>>(
    input: &str,
    cancel: &CancellationToken,
    run: impl FnOnce(Instant, Arc<Phase>) -> F,
) -> Attempt {
    complete_once_with_terms(input, cancel, &[], run).await
}

pub(crate) async fn complete_once_with_terms<F: Future<Output = Result<String, Reason>>>(
    input: &str,
    cancel: &CancellationToken,
    protected_terms: &[String],
    run: impl FnOnce(Instant, Arc<Phase>) -> F,
) -> Attempt {
    let start = Instant::now();
    let deadline = start + BUDGET;
    let phase = Arc::new(Phase::default());
    let output = if cancel.is_cancelled() {
        Err(Reason::Denied)
    } else if output_guard::long_unpunctuated(input) {
        Err(Reason::Guard(OutputGuardReason::LongUnpunctuated))
    } else {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Reason::Denied),
            _ = tokio::time::sleep_until(deadline) => {
                Err(if phase.cold.load(Ordering::SeqCst) && !phase.requesting.load(Ordering::SeqCst) { Reason::Warming } else { Reason::Timeout })
            }
            result = run(deadline, phase.clone()) => result.and_then(|text| {
                let guarded = output_guard::project_clean_dictation_with_terms(input, &text, protected_terms).map_err(Reason::Guard);
                if cancel.is_cancelled() { Err(Reason::Denied) }
                else if Instant::now() >= deadline { Err(Reason::Timeout) }
                else { guarded.map(|projection| projection.text) }
            }),
        }
    };
    Attempt {
        output,
        added_ms: start.elapsed().as_millis() as u64,
        cold: phase.cold.load(Ordering::SeqCst),
    }
}

struct Loaded {
    server: Server,
    _lease: VerifiedModel,
    expires: CancellationToken,
    gate: CancellationToken,
}

struct Request<'a> {
    prompt: &'static str,
    input: &'a str,
    cancel: &'a CancellationToken,
    deadline: Instant,
    phase: &'a Phase,
}

pub(crate) struct Labs {
    delivery: Arc<LocalPolishDelivery>,
    worker: Arc<Worker>,
}

pub(super) struct Worker {
    slot: Arc<Mutex<Option<Loaded>>>,
    admission: std::sync::Mutex<Option<CancellationToken>>,
    mutating: Arc<Mutex<()>>,
}

impl Labs {
    pub(crate) fn new(dir: &Path) -> Result<Self, DeliveryError> {
        let admission = CancellationToken::new();
        admission.cancel();
        let worker = Arc::new(Worker {
            slot: Arc::new(Mutex::new(None)),
            admission: std::sync::Mutex::new(Some(admission)),
            mutating: Default::default(),
        });
        let delivery = Arc::new(LocalPolishDelivery::new(dir)?.with_worker(worker.clone()));
        Ok(Self { delivery, worker })
    }

    fn set_enabled(&self, enabled: bool) {
        let mut admission = self.worker.admission.lock().unwrap();
        let Some(token) = admission.as_mut() else {
            return;
        };
        self.delivery.set_admitted(enabled);
        if enabled && token.is_cancelled() && self.worker.mutating.try_lock().is_ok() {
            *token = CancellationToken::new();
        }
        if !enabled {
            token.cancel();
        }
    }

    pub(crate) fn close(&self) {
        let mut admission = self.worker.admission.lock().unwrap();
        self.delivery.set_admitted(false);
        if let Some(token) = admission.take() {
            token.cancel();
        }
    }

    pub(crate) async fn unload_if_idle(&self) -> bool {
        // Warmup and inference both keep the slot until the helper parks.
        let Ok(mut slot) = self.worker.slot.try_lock() else {
            return false;
        };
        let Some(loaded) = slot.take() else {
            return false;
        };
        Worker::reap(loaded).await;
        true
    }

    pub(crate) async fn reap_on_exit(&self) {
        let task = tokio::spawn(self.worker.clone().drain());
        let _ = task.await;
    }

    #[allow(dead_code)]
    pub(crate) async fn attempt(
        &self,
        app: &AppHandle,
        input: &str,
        cancel: &CancellationToken,
        protected_terms: &[String],
    ) -> Attempt {
        complete_once_with_terms(
            input,
            cancel,
            protected_terms,
            |deadline, phase| async move {
                let Some(enabled) = admitted(app) else {
                    return Err(Reason::Denied);
                };
                self.set_enabled(enabled);
                let result = self
                    .worker
                    .attempt(&self.delivery, app, input, cancel, deadline, phase)
                    .await?;
                let enabled = admitted(app);
                if enabled == Some(false) {
                    self.set_enabled(false);
                }
                if enabled != Some(true) {
                    return Err(Reason::Denied);
                }
                Ok(result)
            },
        )
        .await
    }
}

impl Worker {
    async fn verified_model(delivery: &LocalPolishDelivery) -> Result<VerifiedModel, Reason> {
        delivery
            .verify_for_use()
            .await
            .map_err(|error| match error {
                DeliveryError::NotInstalled => Reason::Missing,
                DeliveryError::Busy => Reason::Repairing,
                DeliveryError::Unavailable => Reason::Denied,
                _ => Reason::Corrupt,
            })
    }
    async fn drain(self: Arc<Self>) {
        let mut slot = self.slot.lock().await;
        if let Some(loaded) = slot.take() {
            Self::reap(loaded).await;
        }
    }

    pub(super) async fn pause(self: &Arc<Self>) -> OwnedMutexGuard<()> {
        let mutation = self.mutating.clone().lock_owned().await;
        if let Some(token) = self.admission.lock().unwrap().as_ref() {
            token.cancel();
        }
        self.clone().drain().await;
        mutation
    }

    async fn reap(loaded: Loaded) {
        loaded.expires.cancel();
        loaded.server.reap().await;
        drop(loaded._lease);
    }

    fn park(
        slot: &Arc<Mutex<Option<Loaded>>>,
        guard: &mut Option<Loaded>,
        mut loaded: Loaded,
        gate: CancellationToken,
    ) {
        let expiry = CancellationToken::new();
        loaded.expires = expiry.clone();
        let slot = Arc::downgrade(slot);
        loaded.gate = gate.clone();
        *guard = Some(loaded);
        tokio::spawn(async move {
            tokio::select! {
                _ = expiry.cancelled() => return,
                _ = gate.cancelled() => {},
                _ = sleep(super::IDLE_TIMEOUT) => {},
            }
            if let Some(slot) = slot.upgrade() {
                let mut guard = slot.lock().await;
                if !expiry.is_cancelled() {
                    if let Some(loaded) = guard.take() {
                        Self::reap(loaded).await;
                    }
                }
            }
        });
    }

    async fn warm(
        mut slot: OwnedMutexGuard<Option<Loaded>>,
        owner: Arc<Mutex<Option<Loaded>>>,
        gate: CancellationToken,
        prepare: impl Future<Output = Result<Loaded, Reason>> + Send + 'static,
        ready: impl for<'a> FnOnce(
                &'a mut Server,
            ) -> std::pin::Pin<Box<dyn Future<Output = bool> + Send + 'a>>
            + Send
            + 'static,
    ) -> Result<String, Reason> {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let deadline = Instant::now() + LOAD_CEILING;
        tokio::spawn(async move {
            let prepared = tokio::select! {
                biased;
                _ = gate.cancelled() => Err(Reason::Denied),
                result = timeout_at(deadline, prepare) => result.unwrap_or(Err(Reason::Timeout)),
            };
            let mut loaded = match prepared {
                Ok(loaded) => loaded,
                Err(reason) => {
                    let _ = sender.send(reason);
                    return;
                }
            };
            let result = tokio::select! {
                biased;
                _ = gate.cancelled() => Err(Reason::Denied),
                result = timeout_at(deadline, ready(&mut loaded.server)) => match result {
                    Ok(true) => Ok(()),
                    Ok(false) => Err(Reason::Crash),
                    Err(_) => Err(Reason::Timeout),
                },
            };
            match result {
                Ok(()) => {
                    Self::park(&owner, &mut slot, loaded, gate);
                    drop(slot);
                    let _ = sender.send(Reason::Warming);
                }
                Err(reason) => {
                    let _ = sender.send(reason);
                    Self::reap(loaded).await;
                }
            }
        });
        Err(receiver.await.unwrap_or(Reason::Crash))
    }

    async fn attempt(
        &self,
        delivery: &Arc<LocalPolishDelivery>,
        app: &AppHandle,
        input: &str,
        cancel: &CancellationToken,
        deadline: Instant,
        phase: Arc<Phase>,
    ) -> Result<String, Reason> {
        let mutation = self.mutating.try_lock().map_err(|_| Reason::Repairing)?;
        let gate = self
            .admission
            .lock()
            .unwrap()
            .clone()
            .filter(|token| !token.is_cancelled())
            .ok_or(Reason::Denied)?;
        let helper = super::packaged_helper().map_err(|_| Reason::Unsupported)?;
        let prompt = checked_prompt(PROMPT, delivery.prompt_digest())?;
        let mut slot = self
            .slot
            .clone()
            .try_lock_owned()
            .map_err(|_| Reason::Busy)?;
        drop(mutation);
        if slot
            .as_mut()
            .is_some_and(|loaded| loaded.gate.is_cancelled() || loaded.server.exited())
        {
            let loaded = slot.take().ok_or(Reason::Crash)?;
            tokio::spawn(async move {
                Self::reap(loaded).await;
                drop(slot);
            });
            return Err(Reason::Crash);
        }
        if slot.is_none() {
            phase.cold.store(true, Ordering::SeqCst);
            let delivery = delivery.clone();
            let app = app.clone();
            let load_gate = gate.clone();
            return Self::warm(
                slot,
                self.slot.clone(),
                gate.clone(),
                async move {
                    let lease = Self::verified_model(&delivery).await?;
                    if load_gate.is_cancelled() || admitted(&app) == Some(false) {
                        return Err(Reason::Denied);
                    }
                    let server = Server::spawn(&helper, lease.path()).map_err(|_| Reason::Crash)?;
                    Ok(Loaded {
                        server,
                        _lease: lease,
                        expires: CancellationToken::new(),
                        gate: load_gate,
                    })
                },
                |server| Box::pin(async move { server.ready().await.is_ok() }),
            )
            .await;
        }
        if Instant::now() >= deadline {
            return Err(Reason::Timeout);
        }
        if cancel.is_cancelled() || gate.is_cancelled() || admitted(app) != Some(true) {
            return Err(Reason::Denied);
        }
        self.request(
            slot,
            Request {
                prompt,
                input,
                cancel,
                deadline,
                phase: &phase,
            },
        )
        .await
    }

    async fn request(
        &self,
        mut slot: OwnedMutexGuard<Option<Loaded>>,
        request: Request<'_>,
    ) -> Result<String, Reason> {
        let Request {
            prompt,
            input,
            cancel,
            deadline,
            phase,
        } = request;
        let loaded = slot.take().ok_or(Reason::Crash)?;
        let gate = loaded.gate.clone();
        loaded.expires.cancel();
        phase.requesting();
        let text = input.to_owned();
        let cancel = cancel.clone();
        let owner = self.slot.clone();
        let (send, receive) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let result = tokio::select! {
                biased;
                _ = gate.cancelled() => Err(Reason::Denied),
                _ = cancel.cancelled() => Err(Reason::Denied),
                _ = tokio::time::sleep_until(deadline) => Err(Reason::Timeout),
                result = loaded.server.complete(prompt, &text) => result.map_err(|error| match error {
                    super::Error::Start | super::Error::Transport => Reason::Crash,
                    super::Error::InputLimit => Reason::InputLimit,
                    _ => Reason::BadReply,
                }),
            };
            let keep = result.is_ok() || result == Err(Reason::InputLimit);
            let _ = send.send(result);
            if keep {
                Self::park(&owner, &mut slot, loaded, gate);
            } else {
                Self::reap(loaded).await;
            }
        });
        receive.await.map_err(|_| Reason::Crash)?
    }
}

#[cfg(test)]
pub(super) mod worker_test;
