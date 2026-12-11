//! Keep-warm wiring for the macOS sidecar (MOI-1686); policy lives in
//! `parakeet::keep_warm`.
use std::time::Duration;

use tauri::{AppHandle, Manager};

use super::ParakeetManager;
use crate::parakeet::keep_warm::{
    InTakeTarget, TakeReload, WarmCause, WarmFuture, WarmRun, WarmTarget,
};
use crate::parakeet::messages::{ParakeetCommand, ParakeetResponse};
use crate::parakeet::sidecar::{SlotRun, StreamWarmer};

/// The sidecar's reply when no model is loaded (`warmup` in main.swift).
const NOT_LOADED: &str = "Parakeet model is not loaded";
/// A recording-start warm queues briefly behind a request finishing; the
/// heartbeat never waits.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const START_WARM_SLOT_WAIT: Duration = Duration::from_secs(2);

struct SidecarWarm<'a> {
    manager: &'a ParakeetManager,
    app: &'a AppHandle,
    slot_wait: Duration,
}

impl WarmTarget for SidecarWarm<'_> {
    fn selected(&self) -> bool {
        use tauri_plugin_store::StoreExt;
        self.app
            .store("settings")
            .ok()
            .and_then(|store| store.get("current_model_engine"))
            .is_some_and(|engine| engine.as_str() == Some("parakeet"))
    }

    fn busy(&self) -> bool {
        self.manager.real_transcription_busy(self.app)
    }

    fn warm(&self) -> WarmFuture<'_> {
        Box::pin(async move {
            match self
                .manager
                .client
                .send_when_free(&ParakeetCommand::Warmup {}, self.slot_wait)
                .await
            {
                SlotRun::Busy => WarmRun::Busy,
                SlotRun::NoChild => WarmRun::NoModel,
                SlotRun::Ran(Ok(ParakeetResponse::Warmed {
                    warmed: true, ms, ..
                })) => WarmRun::Warmed { ms },
                SlotRun::Ran(Ok(ParakeetResponse::Warmed { error, .. }))
                    if error.as_deref() == Some(NOT_LOADED) =>
                {
                    WarmRun::NoModel
                }
                SlotRun::Ran(_) => WarmRun::Failed,
            }
        })
    }
}

fn recording(app: &AppHandle) -> bool {
    app.try_state::<crate::AppState>()
        .is_some_and(|state| matches!(state.get_current_state(), crate::RecordingState::Recording))
}

/// Preview off: the sidecar slot is free while recording, so a plain warm.
struct CommandInTake<'a> {
    warm: SidecarWarm<'a>,
    generation: u64,
}

impl InTakeTarget for CommandInTake<'_> {
    fn open(&self) -> bool {
        recording(self.warm.app)
            && crate::commands::audio::current_recording_generation() == self.generation
            && self
                .warm
                .app
                .try_state::<crate::AppState>()
                .is_some_and(|state| !state.is_cancellation_requested())
    }

    fn warm(&self) -> WarmFuture<'_> {
        self.warm.warm()
    }
}

/// Preview on: the stream owns the sidecar; its decode loop runs the warm
/// between live decodes and drops one still queued when the stop arrives.
struct StreamInTake {
    app: AppHandle,
    warmer: StreamWarmer,
}

impl InTakeTarget for StreamInTake {
    fn open(&self) -> bool {
        self.warmer.open() && recording(&self.app)
    }

    fn warm(&self) -> WarmFuture<'_> {
        Box::pin(async move {
            match self.warmer.warm().await {
                Some(ms) => WarmRun::Warmed { ms },
                None => WarmRun::Closed,
            }
        })
    }
}

impl ParakeetManager {
    pub(super) fn model_loaded_for_keep_warm(&self, app: &AppHandle) {
        self.keep_warm.model_loaded();
        if !self.keep_warm.claim_heartbeat() {
            return;
        }
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let manager = app.state::<ParakeetManager>();
            let target = SidecarWarm {
                manager: &manager,
                app: &app,
                slot_wait: Duration::ZERO,
            };
            manager.keep_warm.heartbeat(&target).await;
        });
    }

    /// Recording start: pay a program reload while the user speaks. Skipped
    /// when the engine ran recently; a live-preview stream warms itself.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) async fn warm_for_recording(&self, app: &AppHandle) {
        if !self.keep_warm.start_warm_due() {
            return;
        }
        let target = SidecarWarm {
            manager: self,
            app,
            slot_wait: START_WARM_SLOT_WAIT,
        };
        self.keep_warm
            .warm(&target, WarmCause::RecordingStart)
            .await;
    }

    /// Preview off: in-take re-warms for recording `generation`.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) async fn in_take_rewarm(&self, app: &AppHandle, generation: u64) {
        let target = CommandInTake {
            warm: SidecarWarm {
                manager: self,
                app,
                slot_wait: Duration::ZERO,
            },
            generation,
        };
        self.keep_warm.in_take(&target).await;
    }

    /// Preview on: in-take re-warms through the open decode-ahead stream.
    pub(super) fn spawn_stream_rewarm(&self, app: &AppHandle, warmer: StreamWarmer) {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let manager = app.state::<ParakeetManager>();
            let target = StreamInTake {
                app: app.clone(),
                warmer,
            };
            manager.keep_warm.in_take(&target).await;
        });
    }

    pub(super) fn log_take_reload(
        model_name: &str,
        warm_wait_ms: u64,
        inference_ms: u64,
        audio_seconds: f32,
    ) {
        let reload = TakeReload::classify(warm_wait_ms, inference_ms, audio_seconds);
        if let Some(fields) = reload.log_fields(warm_wait_ms, inference_ms) {
            crate::utils::logger::log_performance(
                "PARAKEET_RELOAD",
                warm_wait_ms.max(inference_ms),
                Some(&format!("model={model_name} {fields}")),
            );
        }
    }
}
