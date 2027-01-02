//! Optional native provider warmup; never extends a retired start's lifetime.
use super::*;
use crate::audio::recorder::CaptureInterrupt;

pub(super) fn spawn(
    app: &AppHandle,
    config: &RecordingConfig,
    route: &route::TakeRoute,
    generation: u64,
    capture_interrupt: &CaptureInterrupt,
) {
    let state = app.state::<AppState>();
    if let Some(provider) = crate::cloud_stt::CloudProvider::from_id(&config.current_engine)
        .filter(|p| *route == route::TakeRoute::Cloud(*p))
    {
        let app = app.clone();
        let interrupt = capture_interrupt.clone();
        state.pending_start.with_active(&state, generation, || {
            tokio::spawn(async move {
                tokio::select! {
                    biased;
                    () = interrupt.wait() => {},
                    () = async {
                        let state = app.state::<AppState>();
                        let warm = state.pending_start.with_active(&state, generation, || {
                            crate::secure_store::secure_has(&app, provider.key_name()).unwrap_or(false)
                                && route::current_cloud(&app, provider)
                        }).unwrap_or(false);
                        if warm { provider.warm_up().await; }
                    } => {},
                }
            });
        });
    }
    if *route == route::TakeRoute::Direct {
        spawn_local(app, config, generation, capture_interrupt);
    }
    if !crate::recording::queue::is_command(generation)
        && config.ai_enabled
        && !config.ai_provider.is_empty()
    {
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

fn spawn_local(
    app: &AppHandle,
    config: &RecordingConfig,
    generation: u64,
    interrupt: &CaptureInterrupt,
) {
    let state = app.state::<AppState>();
    let whisper = config.current_engine == "whisper";
    let tinyasr = config.current_engine == "tinyasr";
    if !whisper && config.current_engine != "parakeet" && !tinyasr {
        return;
    }
    let cross = crate::recording::take::audio_plan(crate::recording::take::TakeId::new(generation))
        .is_some_and(|plan| plan.has_tinyasr());
    // The macOS stream owns its own load and warm. Windows previews only
    // borrow a resident ONNX session and therefore still need prefetch.
    #[cfg(target_os = "macos")]
    if !whisper
        && !tinyasr
        && !crate::recording::headless::is(generation)
        && state.recording_live_preview.load(AtomicOrdering::SeqCst)
        && super::preview::parakeet_stream_engine_for_app(app, &config.current_model).is_some()
    {
        if cross {
            spawn_tinyasr_prefetch(
                app.clone(),
                generation,
                config.speech_language.clone(),
                config.spoken_languages.clone(),
                interrupt.clone(),
            );
        }
        return;
    }
    let app = app.clone();
    let model = config.current_model.clone();
    let requested = config.speech_language.clone();
    let spoken = config.spoken_languages.clone();
    let interrupt = interrupt.clone();
    state.pending_start.with_active(&state, generation, || {
        tokio::spawn(async move {
            use crate::transcription::engine_priority::ENGINE;
            let Some(turn) = ENGINE.prefetch_turn(&interrupt).await else {
                return;
            };
            let state = app.state::<AppState>();
            if !active(&state, generation)
                || route::TakeRoute::try_read(&app) != Some(route::TakeRoute::Direct)
            {
                return;
            }
            if whisper {
                prefetch_whisper(&app, &model, generation).await;
                return;
            }
            if tinyasr {
                prefetch_tinyasr(&app, generation, requested, spoken).await;
                drop(turn);
                return;
            }
            if cross {
                prefetch_tinyasr(&app, generation, requested.clone(), spoken.clone()).await;
            }
            #[cfg(any(
                all(target_os = "macos", target_arch = "aarch64"),
                all(target_os = "windows", target_arch = "x86_64")
            ))]
            {
                let manager = app.state::<ParakeetManager>();
                if crate::parakeet::preload::coreml_preload_skipped(&app, &model) {
                    return;
                }
                load_if_cold(
                    &state,
                    generation,
                    manager.needs_recording_load(&model),
                    async {
                        // Local files only. Do not stage a Windows pilot or drop an
                        // issued sidecar request on stop (that retires the child).
                        let _ = manager.load_model(&app, &model).await;
                    },
                )
                .await;
            }
            drop(turn);
            #[cfg(target_os = "macos")]
            app.state::<ParakeetManager>()
                .warm_for_recording(&app, generation)
                .await;
        });
    });
}

fn active(state: &AppState, generation: u64) -> bool {
    state
        .pending_start
        .with_active(state, generation, || ())
        .is_some()
}

#[cfg(any(
    test,
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "windows", target_arch = "x86_64")
))]
async fn load_if_cold(
    state: &AppState,
    generation: u64,
    cold: bool,
    load: impl std::future::Future<Output = ()>,
) {
    if cold && active(state, generation) {
        load.await;
    }
}

#[cfg(target_os = "macos")]
fn spawn_tinyasr_prefetch(
    app: AppHandle,
    generation: u64,
    requested: String,
    spoken: Vec<String>,
    interrupt: CaptureInterrupt,
) {
    tauri::async_runtime::spawn(async move {
        use crate::transcription::engine_priority::ENGINE;
        let Some(turn) = ENGINE.prefetch_turn(&interrupt).await else {
            return;
        };
        if active(&app.state::<AppState>(), generation) {
            prefetch_tinyasr(&app, generation, requested, spoken).await;
        }
        drop(turn);
    });
}

async fn prefetch_tinyasr(
    app: &AppHandle,
    generation: u64,
    requested: String,
    spoken: Vec<String>,
) {
    let Ok(dir) = crate::tinyasr::manager::root(app) else {
        return;
    };
    let app = app.clone();
    let _ = tokio::task::spawn_blocking(move || {
        let cancelled = || !active(&app.state::<AppState>(), generation);
        if cancelled() {
            return;
        }
        let _ = crate::tinyasr::engine::lock().warm(&dir, &requested, &spoken, cancelled);
    })
    .await;
}

async fn prefetch_whisper(app: &AppHandle, model: &str, generation: u64) {
    use crate::whisper::cache::TranscriberCache;
    let manager = app.state::<AsyncRwLock<WhisperManager>>();
    let Some(path) = manager.read().await.get_model_path(model) else {
        return;
    };
    let state = app.state::<AppState>();
    let speed = crate::commands::settings::read_whisper_speed_mode(app);
    let cache = app.state::<AsyncMutex<TranscriberCache>>();
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    let Ok(_gate) = crate::parakeet::onnx::LOCAL_MODEL_GATE.try_lock() else {
        return;
    };
    if !path.is_file()
        || !cache
            .try_lock()
            .is_ok_and(|mut cache| cache.get_loaded(&path, speed).is_none())
    {
        return;
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        if app
            .state::<crate::whisper::gpu_sidecar::GpuSidecarClient>()
            .holds_model(&path)
            || !active(&state, generation)
        {
            return;
        }
        if !app.state::<ParakeetManager>().release_idle_onnx().await {
            return;
        }
    }
    if !active(&state, generation) || warm_whisper_gpu_sidecar_on_model_preload(app, &path).await {
        return;
    }
    let app = app.clone();
    let _ = tokio::task::spawn_blocking(move || {
        let cache = app.state::<AsyncMutex<TranscriberCache>>();
        let mut cache = cache.blocking_lock();
        if active(&app.state::<AppState>(), generation) {
            let _ = cache.get_or_create(&path, speed);
        }
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn audio_start_prefetch_waits_for_eviction_and_retires_on_stop() {
        let engine = crate::transcription::engine_priority::EnginePriority::new();
        for stop in [true, false] {
            let eviction = engine.try_acquire_preview().unwrap();
            let interrupt = CaptureInterrupt::default();
            let pending = engine.prefetch_turn(&interrupt);
            tokio::pin!(pending);
            tokio::select! {
                biased;
                _ = &mut pending => panic!("prefetch overlapped eviction"),
                () = tokio::task::yield_now() => {}
            }
            if stop {
                interrupt.interrupt();
            }
            drop(eviction);
            let result = tokio::time::timeout(Duration::from_secs(1), pending)
                .await
                .unwrap();
            assert_eq!(result.is_none(), stop);
        }
    }

    #[tokio::test]
    async fn audio_start_prefetch_loads_only_cold_models_for_the_active_take() {
        let state = AppState::new();
        state
            .transition_recording_state(RecordingState::Starting)
            .unwrap();
        state.capture_interrupts.begin(7);
        let mut loads = 0;
        load_if_cold(&state, 7, false, async { loads += 1 }).await;
        assert_eq!(loads, 0);
        load_if_cold(&state, 7, true, async { loads += 1 }).await;
        assert_eq!(loads, 1);
        state.capture_interrupts.begin(8);
        load_if_cold(&state, 7, true, async { loads += 1 }).await;
        state.cancel_capture(8);
        load_if_cold(&state, 8, true, async { loads += 1 }).await;
        assert_eq!(loads, 1);
    }
}
