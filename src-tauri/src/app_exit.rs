use std::sync::Arc;
use std::time::Duration;
#[cfg(target_os = "windows")]
use std::time::Instant;
use tauri::{async_runtime::Mutex as AsyncMutex, AppHandle, Manager};

use crate::whisper::cache::TranscriberCache;
use crate::{audio, insertion, local_polish, parakeet, product_analytics, recording, AppState};

/// Exit teardown in Invariant 5 order:
/// clear `TranscriberCache` → unload ONNX Parakeet / shutdown sidecars →
/// drain shadow VAD (250 ms max, 8 s exit watchdog) → stop remote server →
/// media-pause cleanup → analytics shutdown → `vad_quit.finish()`.
pub(crate) fn on_exit(app_handle: &AppHandle) {
    insertion::swap_back::invalidate();
    let env = app_handle.env();
    audio::vad_shadow::set_exit_cleanup(audio::vad_shadow::ExitCleanup {
        #[cfg(target_os = "macos")]
        restore_media: Box::new(crate::commands::audio::cleanup_media_pause_on_exit),
        #[cfg(not(target_os = "macos"))]
        restore_media: Box::new(|| {}),
        relaunch: Box::new(move || audio::vad_shadow::launch_replacement(&env)),
    });
    let mut vad_quit = audio::vad_shadow::begin_shutdown();
    app_handle.state::<AppState>().close_dictation_for_exit();
    #[cfg(target_os = "windows")]
    let clipboard_exit_started = Instant::now();
    recording::onboarding_try::forget_on_exit();
    let local_polish = app_handle.try_state::<local_polish::labs::Labs>();
    if let Some(local_polish) = &local_polish {
        local_polish.close();
    }
    // No hook restart during teardown. Lock-free; the engine itself
    // is not stopped here (it never was): process exit ends its threads.
    app_handle
        .state::<AppState>()
        .trigger_engine
        .close_for_exit();
    tauri::async_runtime::block_on(async {
        crate::runtime_pressure::shutdown(app_handle).await;
        if let Some(cache) = app_handle.try_state::<AsyncMutex<TranscriberCache>>() {
            cache.lock().await.clear();
        }
        if let Some(parakeet) = app_handle.try_state::<parakeet::ParakeetManager>() {
            parakeet.shutdown_nano_metal().await;
            let _ = tokio::time::timeout(Duration::from_secs(2), parakeet.shutdown()).await;
        }
        #[cfg(target_os = "windows")]
        if let Some(gpu_sidecar) =
            app_handle.try_state::<crate::whisper::gpu_sidecar::GpuSidecarClient>()
        {
            gpu_sidecar.abort_active_process().await;
        }
        if let Some(delivery) =
            app_handle.try_state::<Arc<local_polish::light::delivery::LocalLightDelivery>>()
        {
            delivery.shutdown().await;
        }
        if let Some(light) = app_handle.try_state::<local_polish::light::Light>() {
            light.shutdown().await;
        }
        vad_quit.drain();
        if let Some(remote) =
            app_handle.try_state::<AsyncMutex<crate::remote::lifecycle::RemoteServerManager>>()
        {
            remote.lock().await.stop().await;
        }
        if let Some(local_polish) = local_polish {
            let _ = tokio::time::timeout(Duration::from_secs(2), local_polish.reap_on_exit()).await;
        }
    });
    audio::vad_shadow::restore_media_once();
    if let Ok(data) = app_handle.path().app_data_dir() {
        recording::kept::with_protected_paths(|protected| {
            recording::file_jobs::clear_audio_clips(&data, protected);
        });
    }
    recording::kept::cleanup();
    crate::commands::ai_lifecycle::cancel_recording();
    crate::tinyasr::engine::lock().shutdown();
    product_analytics::shutdown();
    #[cfg(target_os = "windows")]
    crate::commands::text::drain_clipboard_for_exit(clipboard_exit_started);
    vad_quit.finish_restart(app_handle);
    vad_quit.finish();
}
