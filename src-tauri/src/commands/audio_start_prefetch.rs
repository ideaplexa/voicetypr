//! Optional native provider warmup; never extends a retired start's lifetime.
use super::*;
use crate::audio::recorder::CaptureInterrupt;

pub(super) fn spawn(
    app: &AppHandle,
    config: &RecordingConfig,
    generation: u64,
    capture_interrupt: &CaptureInterrupt,
) {
    let state = app.state::<AppState>();
    if let Some(provider) = crate::cloud_stt::CloudProvider::from_id(&config.current_engine) {
        let app = app.clone();
        let interrupt = capture_interrupt.clone();
        state.pending_start.with_active(&state, generation, || {
            tokio::spawn(async move {
                tokio::select! {
                    biased;
                    () = interrupt.wait() => {},
                    () = async {
                        let remote_active = {
                            let remote = app.state::<AsyncMutex<RemoteSettings>>();
                            let guard = remote.lock().await;
                            guard.get_active_connection().is_some()
                        };
                        let state = app.state::<AppState>();
                        let warm = state.pending_start.with_active(&state, generation, || {
                            !remote_active && crate::secure_store::secure_has(&app, provider.key_name()).unwrap_or(false)
                        }).unwrap_or(false);
                        if warm { provider.warm_up().await; }
                    } => {},
                }
            });
        });
    }
    // A live-preview stream runs the model itself (decode-ahead also warms
    // first); a warm here would hold the engine while that stream opens. Never
    // cancelled: dropping a sidecar request mid-flight retires the child.
    #[cfg(target_os = "macos")]
    if config.current_engine == "parakeet"
        && !(state.recording_live_preview.load(AtomicOrdering::SeqCst)
            && crate::parakeet::models::model_streams(&config.current_model))
    {
        let app = app.clone();
        state.pending_start.with_active(&state, generation, || {
            tokio::spawn(async move {
                let remote_active = {
                    let remote = app.state::<AsyncMutex<RemoteSettings>>();
                    let guard = remote.lock().await;
                    guard.get_active_connection().is_some()
                };
                if !remote_active {
                    let manager = app.state::<crate::parakeet::ParakeetManager>();
                    manager.warm_for_recording(&app).await;
                    manager.in_take_rewarm(&app, generation).await;
                }
            });
        });
    }
    if config.ai_enabled && !config.ai_provider.is_empty() {
        let app = app.clone();
        let provider_id = config.ai_provider.clone();
        let interrupt = capture_interrupt.clone();
        state.pending_start.with_active(&state, generation, || {
            tokio::spawn(async move {
                tokio::select! {
                    biased;
                    () = interrupt.wait() => {},
                    () = crate::commands::ai::prefetch_ai_provider(app, provider_id, generation) => {},
                }
            });
        });
    }
}
