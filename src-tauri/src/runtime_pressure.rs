//! Native notifications drive eviction. Power is sampled only when a heartbeat
//! or optional preview would otherwise do work.
use std::sync::Mutex;

use tauri::{AppHandle, Manager};
use tauri_plugin_store::StoreExt;
use tokio::sync::{
    mpsc::{self, UnboundedReceiver, UnboundedSender},
    Notify,
};
use tokio_util::sync::CancellationToken;

use crate::{
    local_polish, parakeet::ParakeetManager, transcription::engine_priority::ENGINE,
    whisper::cache::TranscriberCache, AppState,
};

#[cfg(target_os = "macos")]
#[path = "runtime_pressure/macos.rs"]
mod native;
#[cfg(target_os = "windows")]
#[path = "runtime_pressure/windows.rs"]
mod native;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) enum Thermal {
    #[default]
    Nominal,
    Fair,
    Serious,
    Critical,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Power {
    pub(crate) low: bool,
    pub(crate) thermal: Thermal,
}

impl Power {
    pub(crate) fn heartbeat_allowed(self) -> bool {
        !self.low && matches!(self.thermal, Thermal::Nominal | Thermal::Fair)
    }

    pub(crate) fn preview_multiplier(self) -> Option<usize> {
        match self.thermal {
            Thermal::Nominal | Thermal::Fair => Some(1),
            Thermal::Serious => Some(2),
            Thermal::Critical => None,
        }
    }
}

pub(crate) fn power() -> Power {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        native::power()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Power::default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Pressure {
    Normal,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Warning,
    Critical,
}

type Sender = UnboundedSender<Pressure>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cache {
    Polish,
    Light,
    RemoteWhisper,
    TinyAsr,
    Whisper,
    Parakeet,
}

/// TinyASR keeps at most one pack under warning pressure and none under
/// critical pressure: never hold two packs when memory is tight.
fn tinyasr_keep(level: Pressure) -> usize {
    match level {
        Pressure::Critical => 0,
        _ => 1,
    }
}

fn plan(level: Pressure, selected: &str, idle: bool) -> impl Iterator<Item = Cache> {
    use Cache::*;
    let engines: &[Cache] = match (level, selected) {
        (Pressure::Warning, "whisper") => &[Parakeet],
        (Pressure::Warning, "parakeet") => &[Whisper],
        (Pressure::Critical, "whisper") => &[Parakeet, Whisper],
        // With a cloud or remote selection both local engines are alternates.
        _ => &[Whisper, Parakeet],
    };
    [Polish, Light, RemoteWhisper, TinyAsr]
        .into_iter()
        .chain(engines.iter().copied())
        .filter(move |_| idle && level != Pressure::Normal)
}

// A retained permit closes the gap between testing for idleness and waiting.
// Only the pressure worker consumes it, and only while a request is deferred.
static ACTIVITY: Notify = Notify::const_new();

pub(crate) fn activity_changed() {
    ACTIVITY.notify_one();
}

fn idle(app: &AppHandle) -> bool {
    app.try_state::<AppState>().is_some_and(|state| {
        !state.pending_start.has_pending_start()
            && matches!(
                state.get_current_state(),
                crate::RecordingState::Idle | crate::RecordingState::Error
            )
            && !crate::commands::audio::StopInFlightGuard::is_held(&state.stop_in_flight)
            && !crate::recording::queue::has_unfinished(&state)
            && !crate::recording::onboarding_try::active()
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Done,
    Deferred,
}

async fn evict(app: &AppHandle, level: Pressure, current: impl Fn() -> bool) -> Outcome {
    let Ok(store) = app.store("settings") else {
        return Outcome::Done;
    };
    let selection = || store.get("current_model_engine");
    let engine = selection();
    let selected = engine
        .as_ref()
        .and_then(|v| v.as_str())
        .unwrap_or("whisper");
    let mut unloaded = 0;
    let mut outcome = Outcome::Done;
    let ready = idle(app);
    if !ready {
        log::info!("memory_pressure level={level:?} deferred=true unloaded=0");
        return Outcome::Deferred;
    }
    for cache in plan(level, selected, ready) {
        // Use the same non-queuing admission as a preview. This also covers
        // LAN, file and timed-out native work outside the recording state.
        let Some(turn) = ENGINE.try_acquire_preview() else {
            outcome = Outcome::Deferred;
            break;
        };
        if !current() || selection() != engine {
            break;
        }
        if !idle(app) {
            outcome = Outcome::Deferred;
            break;
        }
        unloaded += match cache {
            Cache::Polish => {
                // A parked helper has its own exclusive slot. Its child wait
                // must never hold up a dictation arriving during cleanup.
                drop(turn);
                match app.try_state::<local_polish::labs::Labs>() {
                    Some(labs) => usize::from(labs.unload_if_idle().await),
                    None => 0,
                }
            }
            Cache::Light => match app.try_state::<local_polish::light::Light>() {
                Some(light) => usize::from(light.unload_if_idle().await),
                None => 0,
            },
            Cache::RemoteWhisper => crate::remote::lifecycle::remote_whisper_cache_handle()
                .and_then(|cache| cache.try_lock().ok().map(|mut cache| cache.evict_idle()))
                .unwrap_or_default(),
            Cache::TinyAsr => match crate::tinyasr::engine::try_lock() {
                Some(mut engine) => engine.evict_packs(tinyasr_keep(level)),
                // A live session or detached worker holds the engine: retry
                // once it is free instead of blocking the async worker.
                None => {
                    outcome = Outcome::Deferred;
                    0
                }
            },
            Cache::Whisper => evict_whisper(app).await,
            Cache::Parakeet => match app.try_state::<ParakeetManager>() {
                Some(manager) => manager.evict_idle_models(app).await,
                None => 0,
            },
        };
    }
    let deferred = outcome == Outcome::Deferred;
    log::info!("memory_pressure level={level:?} deferred={deferred} unloaded={unloaded}");
    outcome
}

async fn evict_whisper(app: &AppHandle) -> usize {
    let cpu = app
        .try_state::<tokio::sync::Mutex<TranscriberCache>>()
        .and_then(|cache| cache.try_lock().ok().map(|mut cache| cache.evict_idle()))
        .unwrap_or_default();
    #[cfg(target_os = "windows")]
    if let Some(gpu) = app.try_state::<crate::whisper::gpu_sidecar::GpuSidecarClient>() {
        return cpu + usize::from(gpu.unload_if_idle().await);
    }
    cpu
}

struct Controller {
    stop: CancellationToken,
    worker: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
}

struct Pending {
    level: Pressure,
    events: UnboundedReceiver<Pressure>,
}

impl Pending {
    fn new(events: UnboundedReceiver<Pressure>) -> Self {
        Self {
            level: Pressure::Normal,
            events,
        }
    }

    fn observe(&mut self, level: Pressure) {
        self.level = if level == Pressure::Normal {
            level
        } else {
            self.level.max(level)
        };
    }

    async fn next(&mut self, activity: &Notify, cancel: &CancellationToken) -> Option<Pressure> {
        loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => return None,
                event = self.events.recv() => self.observe(event?),
                () = activity.notified(), if self.level != Pressure::Normal => {}
            }
            // Drain before acting on an idle wake so it cannot overtake recovery.
            while let Ok(next) = self.events.try_recv() {
                self.observe(next);
            }
            if self.level != Pressure::Normal {
                return Some(self.level);
            }
        }
    }

    fn finish(&mut self, outcome: Outcome) {
        if outcome == Outcome::Done && self.events.is_empty() {
            self.level = Pressure::Normal;
        }
    }
}

pub(crate) fn start(app: &AppHandle) {
    let stop = CancellationToken::new();
    let cancel = stop.clone();
    let handle = app.clone();
    let worker = tauri::async_runtime::spawn(async move {
        let (sender, events): (Sender, _) = mpsc::unbounded_channel();
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let _watcher = native::watch(sender);
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        drop(sender);
        let mut pending = Pending::new(events);
        while let Some(level) = pending.next(&ACTIVITY, &cancel).await {
            let outcome = evict(&handle, level, || {
                if cancel.is_cancelled() || !pending.events.is_empty() {
                    return false;
                }
                #[cfg(target_os = "windows")]
                {
                    _watcher.as_ref().is_some_and(native::Watcher::still_low)
                }
                #[cfg(not(target_os = "windows"))]
                {
                    true
                }
            })
            .await;
            pending.finish(outcome);
        }
    });
    app.manage(Controller {
        stop,
        worker: Mutex::new(Some(worker)),
    });
}

pub(crate) async fn shutdown(app: &AppHandle) {
    let Some(controller) = app.try_state::<Controller>() else {
        return;
    };
    controller.stop.cancel();
    let worker = controller
        .worker
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(mut worker) = worker {
        // Bound even a stalled helper. Await cancellation so the watcher and
        // all cache guards are gone before the normal terminal teardown.
        if tokio::time::timeout(std::time::Duration::from_millis(500), &mut worker)
            .await
            .is_err()
        {
            worker.abort();
            let _ = worker.await;
        }
    }
}

#[cfg(test)]
mod tests;
