//! Keeps a loaded Core ML model's compiled Neural Engine programs resident.
//!
//! macOS can drop a sidecar model's compiled encoder program; the next long
//! final then waits while aned recompiles it (~13 s for Parakeet V2, seen
//! after idle gaps with other Neural Engine work running; MOI-1686). A warm at
//! recording start and an idle heartbeat try to pay that compile off the take,
//! and a take that still waits says so in the log.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};
use tokio::sync::Notify;
use tokio::time::Instant;

/// Idle time after which the heartbeat runs one dummy inference.
pub(crate) const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(180);
/// A take still recording this long gets its first in-take re-warm …
pub(crate) const IN_TAKE_FIRST: Duration = Duration::from_secs(10);
/// … and another this long after each one ends, until the stop.
pub(crate) const IN_TAKE_EVERY: Duration = Duration::from_secs(15);
/// A recording starts a warm when the engine has been idle at least this long.
pub(crate) const START_WARM_AFTER: Duration = Duration::from_secs(30);
const CANCEL_POLL: Duration = Duration::from_millis(100);
/// How long the heartbeat backs off when a recording or request owns the engine.
pub(crate) const BUSY_RETRY: Duration = Duration::from_secs(20);
/// A warm, or a wait for one, at least this long paid for a program reload.
pub(crate) const RELOAD_FLOOR_MS: u64 = 3_000;
/// Inference slower than the floor plus this per audio second paid for one too.
const RELOAD_MS_PER_AUDIO_SECOND: u64 = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WarmRun {
    Warmed {
        ms: u64,
    },
    /// Another request or a live stream owns the engine.
    Busy,
    /// No child, or the child holds no model.
    NoModel,
    /// The take stopped before the warm could start; nothing ran.
    Closed,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WarmCause {
    RecordingStart,
    InTake,
    Heartbeat,
}

impl WarmCause {
    fn as_str(self) -> &'static str {
        match self {
            Self::RecordingStart => "recording_start",
            Self::InTake => "in_take",
            Self::Heartbeat => "heartbeat",
        }
    }
}

pub(crate) type WarmFuture<'a> = Pin<Box<dyn Future<Output = WarmRun> + Send + 'a>>;

/// The engine of one take while it records.
pub(crate) trait InTakeTarget: Send + Sync {
    /// Still recording: no stop requested, stream still taking audio.
    fn open(&self) -> bool;
    /// One dummy inference, serialised with the take's own engine work.
    fn warm(&self) -> WarmFuture<'_>;
}

pub(crate) trait WarmTarget: Send + Sync {
    /// Dictation uses this engine; a model left loaded after a switch is not warmed.
    fn selected(&self) -> bool {
        true
    }
    fn power(&self) -> crate::runtime_pressure::Power {
        crate::runtime_pressure::Power::default()
    }
    /// A recording or a transcription owns the engine.
    fn busy(&self) -> bool;
    /// One dummy inference through every compiled program of the loaded model.
    fn warm(&self) -> WarmFuture<'_>;
}

#[derive(Default)]
pub(crate) struct KeepWarm {
    state: Mutex<State>,
    changed: Notify,
    settled: Notify,
    heartbeat_started: AtomicBool,
}

#[derive(Default)]
struct State {
    loaded: bool,
    last_use: Option<ModelUse>,
    warming: bool,
}

#[derive(Clone, Copy)]
struct ModelUse {
    uptime: Instant,
    wall: SystemTime,
}

impl ModelUse {
    fn now() -> Self {
        Self {
            uptime: Instant::now(),
            wall: SystemTime::now(),
        }
    }

    fn idle_including_sleep(self) -> Duration {
        self.uptime
            .elapsed()
            .max(self.wall.elapsed().unwrap_or_default())
    }
}

struct WarmingGuard<'a>(&'a KeepWarm);

impl Drop for WarmingGuard<'_> {
    fn drop(&mut self) {
        self.0.lock().warming = false;
        self.0.settled.notify_waiters();
    }
}

impl KeepWarm {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A load of the model already loaded runs nothing, so only a real load
    /// counts as use; the app re-checks the load at every take.
    pub(crate) fn model_loaded(&self) {
        {
            let mut state = self.lock();
            if state.loaded {
                return;
            }
            state.loaded = true;
            state.last_use = Some(ModelUse::now());
        }
        self.changed.notify_waiters();
    }

    pub(crate) fn model_unloaded(&self) {
        self.lock().loaded = false;
        self.changed.notify_waiters();
    }

    /// The engine ran the model: its programs are resident now.
    pub(crate) fn used(&self) {
        self.lock().last_use = Some(ModelUse::now());
    }

    /// True once per process: the caller spawns the heartbeat.
    pub(crate) fn claim_heartbeat(&self) -> bool {
        !self.heartbeat_started.swap(true, Ordering::SeqCst)
    }

    pub(crate) fn start_warm_due(&self) -> bool {
        let state = self.lock();
        state.loaded
            && !state.warming
            && state
                .last_use
                .is_none_or(|used| used.idle_including_sleep() >= START_WARM_AFTER)
    }

    pub(crate) async fn warm(&self, target: &dyn WarmTarget, cause: WarmCause) -> WarmRun {
        self.warm_if(cause, &|| true, || target.warm()).await
    }

    pub(crate) async fn recording_start(&self, target: &dyn InTakeTarget) {
        if self.start_warm_due() {
            self.warm_if(WarmCause::RecordingStart, &|| target.open(), || {
                target.warm()
            })
            .await;
        }
    }

    /// Re-warms every `IN_TAKE_EVERY` once a take has recorded `IN_TAKE_FIRST`,
    /// so a program dropped mid-take recompiles while the user still speaks.
    /// Returns at the first tick after the stop; never starts a warm after it.
    pub(crate) async fn in_take(&self, target: &dyn InTakeTarget) {
        tokio::time::sleep(IN_TAKE_FIRST).await;
        loop {
            if self
                .warm_if(WarmCause::InTake, &|| target.open(), || target.warm())
                .await
                == WarmRun::Closed
            {
                return;
            }
            tokio::time::sleep(IN_TAKE_EVERY).await;
        }
    }

    /// `open` is asked under the state lock right before the warm is marked
    /// running, so a stop observed first means no warm starts at all.
    async fn warm_if<'a>(
        &self,
        cause: WarmCause,
        open: &(dyn Fn() -> bool + Sync),
        run: impl FnOnce() -> WarmFuture<'a> + Send,
    ) -> WarmRun {
        {
            let mut state = self.lock();
            if !open() {
                return WarmRun::Closed;
            }
            if !state.loaded {
                return WarmRun::NoModel;
            }
            if state.warming {
                return WarmRun::Busy;
            }
            state.warming = true;
        }
        let guard = WarmingGuard(self);
        let run = run().await;
        {
            let mut state = self.lock();
            match run {
                WarmRun::Warmed { .. } => state.last_use = Some(ModelUse::now()),
                WarmRun::NoModel => state.loaded = false,
                WarmRun::Busy | WarmRun::Closed | WarmRun::Failed => {}
            }
        }
        drop(guard);
        if let WarmRun::Warmed { ms } = run {
            crate::utils::logger::log_performance(
                "PARAKEET_KEEP_WARM",
                ms,
                Some(&format!(
                    "cause={} reload={}",
                    cause.as_str(),
                    if ms >= RELOAD_FLOOR_MS { "yes" } else { "no" }
                )),
            );
        }
        run
    }

    /// Waits out a warm already running, so a take's wait for a reload is
    /// measured apart from its inference. The take would queue behind it anyway.
    /// Gives up within 100 ms of `cancel` being set.
    pub(crate) async fn wait_for_warm(&self, cancel: Option<&AtomicBool>) -> Duration {
        let start = Instant::now();
        loop {
            let settled = self.settled.notified();
            tokio::pin!(settled);
            settled.as_mut().enable();
            if !self.lock().warming || cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                return start.elapsed();
            }
            tokio::select! {
                () = &mut settled => {}
                () = tokio::time::sleep(CANCEL_POLL), if cancel.is_some() => {}
            }
        }
    }

    /// Runs forever: one dummy inference after every `HEARTBEAT_INTERVAL` of
    /// idle while a selected model is loaded, never while a recording or
    /// request owns the engine. Parks without waking while no model is loaded
    /// or another engine is selected, until the next real model load.
    pub(crate) async fn heartbeat(&self, target: &dyn WarmTarget) {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let due = {
                let state = self.lock();
                state.loaded.then(|| {
                    state
                        .last_use
                        .map_or_else(Instant::now, |used| used.uptime + HEARTBEAT_INTERVAL)
                })
            };
            let Some(due) = due else {
                changed.await;
                continue;
            };
            if due > Instant::now() {
                tokio::select! {
                    () = tokio::time::sleep_until(due) => {}
                    () = &mut changed => {}
                }
                continue;
            }
            if !target.selected() {
                self.model_unloaded();
                continue;
            }
            if !target.power().heartbeat_allowed() {
                // Skipping is not model use: a hotkey can still warm immediately.
                tokio::select! {
                    () = tokio::time::sleep(HEARTBEAT_INTERVAL) => {}
                    () = &mut changed => {}
                }
                continue;
            }
            if target.busy() {
                tokio::time::sleep(BUSY_RETRY).await;
                continue;
            }
            match self.warm(target, WarmCause::Heartbeat).await {
                WarmRun::Busy | WarmRun::Closed => tokio::time::sleep(BUSY_RETRY).await,
                WarmRun::Failed => tokio::time::sleep(HEARTBEAT_INTERVAL).await,
                WarmRun::Warmed { .. } | WarmRun::NoModel => {}
            }
        }
    }
}

/// How a take's time split between a program reload and inference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TakeReload {
    None,
    /// The take waited for a warm that was still recompiling.
    WaitedOnWarm,
    /// No warm ran and inference was far slower than its audio explains.
    PaidByTake,
}

impl TakeReload {
    pub(crate) fn classify(warm_wait_ms: u64, inference_ms: u64, audio_seconds: f32) -> Self {
        let audio_ms = (audio_seconds.max(0.0) as u64).saturating_mul(RELOAD_MS_PER_AUDIO_SECOND);
        if warm_wait_ms >= RELOAD_FLOOR_MS {
            Self::WaitedOnWarm
        } else if inference_ms >= RELOAD_FLOOR_MS.saturating_add(audio_ms) {
            Self::PaidByTake
        } else {
            Self::None
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::WaitedOnWarm => "waited_on_warm",
            Self::PaidByTake => "paid_by_take",
        }
    }

    /// The `PARAKEET_RELOAD` fields; `None` when the take paid no reload.
    pub(crate) fn log_fields(self, warm_wait_ms: u64, inference_ms: u64) -> Option<String> {
        (self != Self::None).then(|| {
            format!(
                "reload={} wait_ms={warm_wait_ms} inference_ms={inference_ms}",
                self.as_str()
            )
        })
    }
}

#[cfg(test)]
#[path = "keep_warm_tests.rs"]
mod tests;
