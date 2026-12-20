//! Closed, per-dictation telemetry for the desktop stop flow.

mod classification;
mod events;
mod guard;
mod take_result;

#[cfg(test)]
mod dictation_transport_tests;
#[cfg(test)]
mod failure_telemetry_tests;

use std::sync::atomic::Ordering as AtomicOrdering;
use std::time::Instant;
use tauri::{AppHandle, Manager};

use crate::state::AppState;
#[cfg(test)]
use crate::transcription::engines::ActiveEngineSelection;
use tauri::async_runtime::Mutex as AsyncMutex;

pub(crate) use classification::{
    dictation_engine_from_id, dictation_engine_kind_from_id, dictation_transport, failure,
    os_error, stage, stage_since, stream_opened, ws_attempt, FailureReason, OsError, Stage,
};
#[cfg(any(test, not(all(target_os = "windows", target_arch = "x86_64"))))]
pub(crate) use events::engine_reload;
#[cfg(test)]
pub(crate) use events::{disk_free_bucket, memory_pressure_bucket};
pub(crate) use events::{
    engine_fallback, kept, kept_storage_failed, paste_blocked, preview_stream_failed,
    sample_take_resources, EngineFallback,
};
pub(crate) use take_result::TakeResult;

type DictationRoute = (
    crate::product_analytics::EngineKind,
    String,
    crate::product_analytics::DictationTransport,
);

fn recording_route(remote_online: bool, engine: &str, model: String) -> DictationRoute {
    use crate::product_analytics::{DictationTransport, EngineKind};
    if remote_online {
        (
            EngineKind::Remote,
            "other".to_string(),
            DictationTransport::Remote,
        )
    } else {
        let engine = dictation_engine_from_id(engine);
        let transport = if engine == EngineKind::Cloud {
            DictationTransport::Rest
        } else {
            DictationTransport::Local
        };
        (engine, model, transport)
    }
}

/// Owns exactly one completed event from a real stop through every early exit,
/// including an aborted transcription task. It never stores transcript text.
pub(crate) struct DictationCompletionGuard {
    pub(crate) command_result: Option<bool>,
    pub(crate) facts: crate::product_analytics::DictationFacts,
    stop_requested: Instant,
    text_ready_at: Option<Instant>,
    landing_permitted_at: Option<Instant>,
    native_posted_at: Option<Instant>,
    generation: u64,
    delivered: Option<TakeResult>,
    awaiting_recovery: bool,
    _trace_lease: Option<crate::observability::TraceLease>,
}

impl DictationCompletionGuard {
    pub(crate) async fn new(
        app: &AppHandle,
        stop_requested: Instant,
        metrics: Option<crate::audio::recorder::CaptureAudioMetrics>,
        generation: u64,
    ) -> Self {
        use tauri_plugin_store::StoreExt;
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            crate::whisper::eager_final::released(generation, stop_requested);
            crate::whisper::eager_final::post_roll(
                generation,
                metrics.map(|value| value.post_roll_speech_detected),
            );
        }
        let trace_lease = crate::observability::pin(generation);
        stage_since(generation, Stage::CaptureStop, stop_requested);
        let app_state = app.state::<AppState>();
        let live_preview = app_state
            .recording_live_preview
            .load(AtomicOrdering::SeqCst);
        let remote_online = {
            let remote_settings =
                app.state::<AsyncMutex<crate::remote::settings::RemoteSettings>>();
            let settings = remote_settings.lock().await;
            settings.get_active_connection().is_some_and(|connection| {
                matches!(
                    connection.status,
                    crate::remote::settings::ConnectionStatus::Online
                )
            })
        };
        let (engine, model, transport) = app
            .store("settings")
            .ok()
            .map(|store| {
                let engine = store
                    .get("current_model_engine")
                    .and_then(|value| value.as_str().map(str::to_string))
                    .unwrap_or_default();
                let model = store
                    .get("current_model")
                    .and_then(|value| value.as_str().map(str::to_string))
                    .unwrap_or_default();
                recording_route(remote_online, &engine, model)
            })
            .unwrap_or_else(|| recording_route(remote_online, "whisper", String::new()));
        let app_category = app_state
            .recording_app_context_for(crate::recording::take::TakeId::new(generation))
            .as_ref()
            .map(crate::writing::classify)
            .unwrap_or(crate::writing::AppCategory::Other);
        let mut guard = Self::from_snapshot(
            stop_requested,
            metrics,
            (engine, model, transport),
            live_preview,
            app_category,
        );
        guard.generation = generation;
        guard.command_result = crate::recording::queue::is_command(generation).then_some(false);
        guard._trace_lease = trace_lease;
        guard
    }
}
