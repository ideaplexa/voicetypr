//! Startup and selection preloads, kept out of the bootstrap and settings monoliths.
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
use crate::parakeet;
use crate::parakeet::error::ParakeetError;
use crate::parakeet::ParakeetManager;
use crate::whisper;
use crate::whisper::cache::TranscriberCache;
use serde::Serialize;
use tauri::async_runtime::{Mutex as AsyncMutex, RwLock as AsyncRwLock};
use tauri::{AppHandle, Emitter, Manager};
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
use tauri_plugin_store::StoreExt;

pub(crate) async fn startup_whisper(app_handle: AppHandle, current_model: String) {
    log::info!("Attempting to preload model on startup: {}", current_model);

    // Get model path from WhisperManager
    let whisper_state = app_handle.state::<AsyncRwLock<whisper::manager::WhisperManager>>();
    let model_path = {
        let manager = whisper_state.read().await;
        manager.get_model_path(&current_model)
    };

    if let Some(model_path) = model_path {
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        let _local_model_gate = crate::parakeet::onnx::LOCAL_MODEL_GATE.lock().await;
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        let still_selected = || {
            app_handle.store("settings").ok().is_some_and(|store| {
                let engine = store
                    .get("current_model_engine")
                    .and_then(|v| v.as_str().map(str::to_owned));
                let model = store
                    .get("current_model")
                    .and_then(|v| v.as_str().map(str::to_owned));
                crate::parakeet::onnx::selected_model_matches(
                    engine.as_deref(),
                    model.as_deref(),
                    "whisper",
                    &current_model,
                )
            })
        };
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        if !still_selected() {
            return;
        }
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        app_handle
            .state::<parakeet::ParakeetManager>()
            .unload_onnx()
            .await;
        if crate::transcription::engines::warm_whisper_gpu_sidecar_on_model_preload(
            &app_handle,
            &model_path,
        )
        .await
        {
            #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
            if !still_selected() {
                app_handle
                    .state::<crate::whisper::gpu_sidecar::GpuSidecarClient>()
                    .abort_active_process()
                    .await;
                return;
            }
            log::info!(
                "Successfully preloaded model '{}' in Vulkan sidecar",
                current_model
            );
        } else {
            let preload_result = {
                let cache_state = app_handle.state::<AsyncMutex<TranscriberCache>>();
                let mut cache = cache_state.lock().await;
                let speed_mode = crate::commands::settings::read_whisper_speed_mode(&app_handle);
                let result = cache.get_or_create(&model_path, speed_mode).map(|_| ());
                #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
                if !still_selected() {
                    cache.clear();
                    return;
                }
                result
            };

            match preload_result {
                Ok(()) => {
                    log::info!(
                        "Successfully preloaded model '{}' into cache",
                        current_model
                    );
                }
                Err(e) => {
                    log::warn!(
                        "Failed to preload model '{}': {}. App will continue without preloading.",
                        current_model,
                        crate::utils::ring_log::redact_all_paths(&e.to_string())
                    );
                }
            }
        }
    } else {
        log::warn!(
            "Model '{}' not found in models directory, skipping preload",
            current_model
        );
    }
}

/// The newest background load (startup or selection) of a local model, so a
/// window opened at any point shows it. `seq` orders loads, even of one model.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct LoadState {
    seq: u64,
    model: String,
    #[serde(flatten)]
    phase: LoadPhase,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
enum LoadPhase {
    Loading,
    Loaded,
    Failed { reason: String },
}

static LOAD_STATE: std::sync::Mutex<Option<LoadState>> = std::sync::Mutex::new(None);
static LOAD_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) fn load_state() -> Option<LoadState> {
    LOAD_STATE.lock().map(|state| state.clone()).unwrap_or(None)
}

/// Starts a load of `model_name` and returns its sequence number for [`end_load`].
pub(crate) fn begin_load(app: &AppHandle, model_name: &str) -> u64 {
    let state = start(model_name);
    let seq = state.seq;
    let _ = app.emit("model-load-state", state);
    seq
}

/// Ends load `seq`; a newer load that replaced it stays shown.
pub(crate) fn end_load(app: &AppHandle, seq: u64, failure: Option<&ParakeetError>) {
    let phase = match failure {
        None => LoadPhase::Loaded,
        Some(error) => LoadPhase::Failed {
            reason: failure_reason(error),
        },
    };
    if let Some(state) = finish(seq, phase) {
        let _ = app.emit("model-load-state", state);
    }
}

/// A later load of a model whose background load failed (a dictation, a repair)
/// succeeded, so it is loaded after all.
pub(crate) fn loaded_after_failure(app: &AppHandle, model_name: &str) {
    if let Some(state) = recover(model_name) {
        let _ = app.emit("model-load-state", state);
    }
}

fn start(model_name: &str) -> LoadState {
    let state = LoadState {
        seq: LOAD_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1,
        model: model_name.to_owned(),
        phase: LoadPhase::Loading,
    };
    if let Ok(mut current) = LOAD_STATE.lock() {
        *current = Some(state.clone());
    }
    state
}

/// Every change gets a newer `seq`, so a read taken while loading never outranks the result.
fn finish(seq: u64, phase: LoadPhase) -> Option<LoadState> {
    let mut current = LOAD_STATE.lock().ok()?;
    let state = current.as_mut().filter(|state| state.seq == seq)?;
    state.seq = LOAD_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    state.phase = phase;
    Some(state.clone())
}

fn recover(model_name: &str) -> Option<LoadState> {
    let mut current = LOAD_STATE.lock().ok()?;
    let state = current.as_mut().filter(|state| {
        state.model == model_name && matches!(state.phase, LoadPhase::Failed { .. })
    })?;
    state.seq = LOAD_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    state.phase = LoadPhase::Loaded;
    Some(state.clone())
}

fn failure_reason(error: &ParakeetError) -> String {
    let reason = match error {
        ParakeetError::SidecarError { message, .. } => message.clone(),
        other => other.to_string(),
    };
    crate::utils::ring_log::redact_all_paths(&reason)
}

/// The Nano Metal pilot serves this model: Core ML loads on the pilot's first
/// fallback, never ahead, so one model is resident.
pub(crate) fn coreml_preload_skipped<R: tauri::Runtime>(
    app: &AppHandle<R>,
    model_name: &str,
) -> bool {
    app.try_state::<ParakeetManager>()
        .is_some_and(|manager| manager.nano_metal_serves(app, model_name))
}

pub(crate) fn selected_in_background(app_clone: AppHandle, model_name: String) {
    if coreml_preload_skipped(&app_clone, &model_name) {
        return;
    }
    let seq = begin_load(&app_clone, &model_name);
    tokio::spawn(async move {
        let parakeet_manager = app_clone.state::<ParakeetManager>();
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        let load_result = parakeet_manager
            .preload_selected_onnx(&app_clone, &model_name)
            .await;
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
        let load_result = parakeet_manager
            .load_model(&app_clone, &model_name)
            .await
            .map(|()| crate::parakeet::manager::PreloadOutcome::Loaded);
        match load_result {
            Ok(crate::parakeet::manager::PreloadOutcome::Loaded) => {
                log::info!("Successfully preloaded new model: {}", model_name);
                match parakeet_manager.warmup(&app_clone).await {
                    Ok(Some(ms)) => log::info!(
                        "Successfully warmed new Parakeet model '{}' in {}ms",
                        model_name,
                        ms
                    ),
                    Ok(None) => {
                        log::info!("Parakeet warmup skipped for '{}'", model_name)
                    }
                    Err(e) => log::warn!(
                        "Failed to warm new Parakeet model: {}",
                        crate::utils::ring_log::redact_all_paths(&e.to_string())
                    ),
                }
            }
            Ok(crate::parakeet::manager::PreloadOutcome::Superseded) => {}
            Err(ref e) => log::warn!(
                "Failed to preload new model: {}",
                crate::utils::ring_log::redact_all_paths(&e.to_string())
            ),
        }
        end_load(&app_clone, seq, load_result.as_ref().err());
    });
}

pub(crate) fn selected_parakeet_preload_candidate<'a>(
    engine: &str,
    selected_model: &'a str,
    downloaded: bool,
) -> Option<&'a str> {
    if engine != "parakeet" || selected_model.is_empty() || !downloaded {
        return None;
    }
    // A saved explicit selection may warm the lazy DLL, but only after admission.
    // Exercise Windows' portable admission branch in host tests too.
    #[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
    crate::onnx_runtime::require_cpu().ok()?;
    Some(selected_model)
}

pub(crate) async fn recover_downloads(app: &AppHandle) {
    // Startup checks run in a background task. Resolve interrupted downloads
    // before taking the availability snapshot or choosing a model to preload.
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        let onnx_root = app
            .path()
            .app_data_dir()
            .map(|path| path.join("models").join("parakeet-onnx"));
        match onnx_root {
            Ok(root) => {
                let recovery = parakeet::onnx::download::recover_on_startup(
                    &root,
                    &parakeet::onnx::MODEL_OPERATION_LOCK,
                )
                .await;
                // An error can follow an earlier cleanup, so refresh then too.
                if matches!(&recovery, Ok(true) | Err(_)) {
                    if let Err(error) = app.emit(
                        "model-downloaded",
                        serde_json::json!({
                            "model": parakeet::onnx::download::MODEL_ID,
                            "engine": "parakeet",
                            "refreshOnly": true
                        }),
                    ) {
                        log::warn!(
                            "Failed to refresh Parakeet model status after recovery: {error}"
                        );
                    }
                }
                if let Err(error) = recovery {
                    log::warn!("Parakeet download recovery: {error}");
                }
            }
            Err(_) => log::warn!("Cannot locate the Parakeet model directory for recovery"),
        }
    }

    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    let _ = app;
}

#[cfg(test)]
mod load_state_tests {
    use super::{finish, load_state, recover, start, LoadPhase};

    // One test: the state is process-wide.
    #[test]
    fn the_newest_load_wins_and_a_later_success_clears_a_failure() {
        let first_a = start("a").seq;
        let b = start("b").seq;
        let second_a = start("a").seq;
        assert_eq!(finish(first_a, LoadPhase::Loaded), None);
        assert_eq!(finish(b, LoadPhase::Loaded), None);
        assert_eq!(
            load_state().map(|state| state.phase),
            Some(LoadPhase::Loading)
        );

        let failed = LoadPhase::Failed {
            reason: "no Neural Engine".into(),
        };
        let finished = finish(second_a, failed).expect("the newest load finishes");
        assert!(
            finished.seq > second_a,
            "a result outranks a read taken while loading"
        );
        assert_eq!(recover("b"), None);
        let recovered = recover("a").expect("a later load of a clears its failure");
        assert_eq!(recovered.phase, LoadPhase::Loaded);
        assert!(recovered.seq > finished.seq);
    }
}

#[cfg(test)]
mod startup_model_decision_tests {
    use super::selected_parakeet_preload_candidate;

    #[test]
    fn preloads_only_a_downloaded_selected_parakeet_model() {
        let model = "parakeet-tdt-0.6b-v3";
        assert_eq!(
            selected_parakeet_preload_candidate("parakeet", model, true),
            crate::onnx_runtime::require_cpu().ok().map(|()| model)
        );
        assert_eq!(
            selected_parakeet_preload_candidate("parakeet", model, false),
            None
        );
        assert_eq!(
            selected_parakeet_preload_candidate("whisper", model, true),
            None
        );
        assert_eq!(
            selected_parakeet_preload_candidate("parakeet", "", true),
            None
        );
    }

    #[test]
    fn unsupported_cpu_never_admits_selected_parakeet_startup_preload() {
        crate::onnx_runtime::without_cpu(|| {
            assert_eq!(
                selected_parakeet_preload_candidate("parakeet", "parakeet-tdt-0.6b-v3", true),
                None
            );
        });
    }
}

#[cfg(all(test, target_os = "macos", target_arch = "aarch64"))]
mod nano_metal_preload_tests {
    use super::coreml_preload_skipped;
    use crate::parakeet::ParakeetManager;
    use tauri_plugin_store::StoreExt;

    /// Start-up and model-change preloads both ask this before loading Core ML.
    #[test]
    fn flag_on_does_not_preload_coreml() {
        let root = tempfile::tempdir().unwrap();
        let mut context = tauri::test::mock_context(tauri::test::noop_assets());
        context.config_mut().identifier = root.path().to_str().unwrap().into();
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .manage(ParakeetManager::new(root.path().join("parakeet")))
            .build(context)
            .unwrap();
        let app = app.handle();
        let nano = [
            "cohere-transcribe-2-nano-8bit",
            "cohere-transcribe-2-nano-full",
        ];
        for model in nano {
            assert!(!coreml_preload_skipped(app, model), "flag off: as before");
        }
        let store = app.store("settings").unwrap();
        store.set(crate::parakeet::nano_metal::FLAG, true);
        for model in nano {
            assert!(coreml_preload_skipped(app, model), "{model}");
        }
        assert!(!coreml_preload_skipped(app, "parakeet-tdt-0.6b-v3"));
        store.set(crate::parakeet::nano_metal::FLAG, false);
        assert!(!coreml_preload_skipped(app, nano[0]));
    }
}
