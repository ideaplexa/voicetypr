//! Native notifications drive eviction. Power is sampled only when a heartbeat
//! or optional preview would otherwise do work.
use std::sync::Mutex;

use tauri::{AppHandle, Manager};
use tauri_plugin_store::StoreExt;
use tokio::sync::mpsc::{self, UnboundedSender};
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
    Whisper,
    Parakeet,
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
    [Polish, Light, RemoteWhisper]
        .into_iter()
        .chain(engines.iter().copied())
        .filter(move |_| idle)
}

fn idle(app: &AppHandle) -> bool {
    app.try_state::<AppState>().is_some_and(|state| {
        state.pending_start.idle_for_update()
            && state.recording_state.idle_for_update()
            && !crate::commands::audio::StopInFlightGuard::is_held(&state.stop_in_flight)
            && crate::recording::queue::idle_for_update(&state)
            && crate::recording::onboarding_try::idle_for_update()
    })
}

async fn evict(app: &AppHandle, level: Pressure, stop: &CancellationToken) {
    let Ok(store) = app.store("settings") else {
        return;
    };
    let selection = || store.get("current_model_engine");
    let engine = selection();
    let selected = engine
        .as_ref()
        .and_then(|v| v.as_str())
        .unwrap_or("whisper");
    let mut unloaded = 0;
    for cache in plan(level, selected, idle(app)) {
        // Use the same non-queuing admission as a preview. This also covers
        // LAN, file and timed-out native work outside the recording state.
        let Some(_turn) = ENGINE.try_acquire_preview() else {
            break;
        };
        if stop.is_cancelled() || !idle(app) || selection() != engine {
            break;
        }
        unloaded += match cache {
            Cache::Polish => match app.try_state::<local_polish::labs::Labs>() {
                Some(labs) => usize::from(labs.unload_if_idle().await),
                None => 0,
            },
            Cache::Light => match app.try_state::<local_polish::light::Light>() {
                Some(light) => usize::from(light.unload_if_idle().await),
                None => 0,
            },
            Cache::RemoteWhisper => crate::remote::lifecycle::remote_whisper_cache_handle()
                .and_then(|cache| cache.try_lock().ok().map(|mut cache| cache.evict_idle()))
                .unwrap_or_default(),
            Cache::Whisper => evict_whisper(app).await,
            Cache::Parakeet => match app.try_state::<ParakeetManager>() {
                Some(manager) => manager.evict_idle_models(app).await,
                None => 0,
            },
        };
    }
    log::info!("memory_pressure level={level:?} unloaded={unloaded}");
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

pub(crate) fn start(app: &AppHandle) {
    let stop = CancellationToken::new();
    let cancel = stop.clone();
    let handle = app.clone();
    let worker = tauri::async_runtime::spawn(async move {
        let (sender, mut events): (Sender, _) = mpsc::unbounded_channel();
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let _watcher = native::watch(sender);
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        drop(sender);
        loop {
            let mut level = tokio::select! {
                biased;
                () = cancel.cancelled() => break,
                event = events.recv() => match event { Some(level) => level, None => break },
            };
            while let Ok(next) = events.try_recv() {
                level = level.max(next);
            }
            evict(&handle, level, &cancel).await;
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
