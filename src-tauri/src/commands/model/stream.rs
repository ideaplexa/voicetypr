use crate::commands::settings::{
    normalize_transcription_mode, Settings, TRANSCRIPTION_MODE_LIVE_PREVIEW,
    TRANSCRIPTION_MODE_REGULAR,
};
use crate::emit_to_all;
use crate::parakeet::manager::ParakeetEouModelStatus;
use crate::parakeet::ParakeetManager;
use crate::provider_capabilities::effective_stream_capabilities;
use crate::provider_capabilities::parakeet_preview_admitted;
use crate::provider_capabilities::ProviderEngine;
use crate::remote::settings::RemoteSettings;
use crate::transcription::stream::EngineStreamCapabilities;
use serde_json::json;
use tauri::async_runtime::Mutex as AsyncMutex;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_store::StoreExt;

const DEFAULT_EOU_CHUNK_MS: u16 = 320;
const EOU_MODEL_ID: &str = "parakeet-eou-live-preview";
// Used again when Parakeet's native EOU activation returns (upstream broken; plans 042/051).
#[allow(dead_code)]
const EOU_MODEL_SIZE_BYTES: u64 = 250 * 1024 * 1024;

#[derive(Debug, Clone, serde::Serialize)]
pub struct ActiveStreamCapabilities {
    pub active_engine: String,
    pub capabilities: EngineStreamCapabilities,
    pub eou_model_downloaded: bool,
    pub eou_model_path: Option<String>,
    pub eou_chunk_ms: u16,
    pub transcription_mode: String,
}

fn provider_engine_from_settings(engine: &str) -> ProviderEngine {
    ProviderEngine::from_engine_str(engine).unwrap_or(ProviderEngine::Whisper)
}

/// The saved model, language and opt-in, before the runtime checks. An opted-in
/// live model reads as streaming with Real-time words off, so it can be turned on.
fn saved_model_capabilities(
    engine: ProviderEngine,
    settings: &Settings,
) -> EngineStreamCapabilities {
    effective_stream_capabilities(
        engine,
        &settings.current_model,
        &settings.speech_language,
        std::env::consts::OS,
        crate::provider_capabilities::LiveOptIns {
            openai: settings.openai_realtime_streaming,
            gemini: settings.gemini_live_streaming,
        },
    )
}

/// What live words the active model offers right now. Adds the runtime checks
/// (LAN peer, installed Nano runtime) to [`effective_stream_capabilities`].
async fn active_model_capabilities(
    app: &AppHandle,
    engine: ProviderEngine,
) -> Result<EngineStreamCapabilities, String> {
    if engine == ProviderEngine::Remote {
        let remote = app.state::<AsyncMutex<RemoteSettings>>();
        if !remote
            .lock()
            .await
            .get_active_connection()
            .is_some_and(crate::remote::stream_client::eligible)
        {
            return Ok(EngineStreamCapabilities::FINAL_ONLY);
        }
    }
    if engine == ProviderEngine::Parakeet
        && !parakeet_preview_admitted(
            std::env::consts::OS,
            std::env::consts::ARCH,
            crate::onnx_runtime::require_cpu,
        )
    {
        return Ok(EngineStreamCapabilities::FINAL_ONLY);
    }
    let settings = crate::commands::settings::get_settings(app.clone()).await?;
    let model = settings.current_model.as_str();
    let capabilities = saved_model_capabilities(engine, &settings);
    if capabilities == EngineStreamCapabilities::COHERE_NANO_PREVIEW {
        let Some(manager) = app.try_state::<ParakeetManager>() else {
            return Ok(EngineStreamCapabilities::FINAL_ONLY);
        };
        if manager.cohere_install_is_legacy(model) || manager.nano_metal_serves(app, model) {
            return Ok(EngineStreamCapabilities::FINAL_ONLY);
        }
    }
    Ok(capabilities)
}

async fn resolve_active_engine(app: &AppHandle) -> Result<String, String> {
    if let Some(remote_state) = app.try_state::<AsyncMutex<RemoteSettings>>() {
        let settings = remote_state.lock().await;
        if settings.get_active_connection().is_some() {
            return Ok("remote".to_string());
        }
    }

    let settings = crate::commands::settings::get_settings(app.clone()).await?;
    Ok(settings.current_model_engine)
}

fn persist_transcription_mode(app: &AppHandle, mode: &str) -> Result<(), String> {
    let store = app.store("settings").map_err(|error| error.to_string())?;
    store.set(
        "transcription_mode",
        json!(normalize_transcription_mode(Some(mode))),
    );
    store.save().map_err(|error| error.to_string())?;
    let _ = app.emit("settings-changed", json!({ "key": "transcription_mode" }));
    Ok(())
}

#[tauri::command]
pub async fn get_active_stream_capabilities(
    app: AppHandle,
    parakeet_manager: State<'_, ParakeetManager>,
) -> Result<ActiveStreamCapabilities, String> {
    let active_engine = resolve_active_engine(&app).await?;
    let provider_engine = provider_engine_from_settings(&active_engine);
    let capabilities = active_model_capabilities(&app, provider_engine).await?;
    let settings = crate::commands::settings::get_settings(app.clone()).await?;
    let eou_status = if provider_engine == ProviderEngine::Parakeet
        && cfg!(target_os = "macos")
        && !capabilities.final_only
    {
        parakeet_manager
            .eou_model_status(&app, DEFAULT_EOU_CHUNK_MS)
            .await
            .map_err(|error| error.to_string())?
    } else {
        ParakeetEouModelStatus {
            chunk_ms: DEFAULT_EOU_CHUNK_MS,
            downloaded: false,
            path: None,
        }
    };

    Ok(ActiveStreamCapabilities {
        active_engine,
        capabilities,
        eou_model_downloaded: eou_status.downloaded,
        eou_model_path: eou_status.path,
        eou_chunk_ms: eou_status.chunk_ms,
        transcription_mode: settings.transcription_mode,
    })
}

/// The newest background load of a local model: loading, loaded or failed.
#[tauri::command]
pub fn get_model_load_state() -> Option<crate::parakeet::preload::LoadState> {
    crate::parakeet::preload::load_state()
}

#[tauri::command]
pub async fn eou_model_status(
    app: AppHandle,
    chunk_ms: Option<u16>,
    parakeet_manager: State<'_, ParakeetManager>,
) -> Result<ParakeetEouModelStatus, String> {
    parakeet_manager
        .eou_model_status(&app, chunk_ms.unwrap_or(DEFAULT_EOU_CHUNK_MS))
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn download_eou_model(
    app: AppHandle,
    chunk_ms: Option<u16>,
    parakeet_manager: State<'_, ParakeetManager>,
) -> Result<(), String> {
    let chunk_ms = chunk_ms.unwrap_or(DEFAULT_EOU_CHUNK_MS);
    let app_for_progress = app.clone();
    parakeet_manager
        .download_eou_model(&app, chunk_ms, move |downloaded, total, phase| {
            let progress = if total == 0 {
                0.0
            } else {
                (downloaded as f64 / total as f64) * 100.0
            };
            let _ = emit_to_all(
                &app_for_progress,
                "download-progress",
                json!({
                    "model": EOU_MODEL_ID,
                    "engine": "parakeet",
                    "downloaded": downloaded,
                    "total": total,
                    "progress": progress,
                    "requestId": null,
                    "phase": phase.as_deref(),
                }),
            );
        })
        .await?;
    let _ = emit_to_all(
        &app,
        "model-downloaded",
        json!({
            "model": EOU_MODEL_ID,
            "engine": "parakeet",
            "requestId": null
        }),
    );
    Ok(())
}

#[tauri::command]
pub async fn activate_live_preview(
    app: AppHandle,
    parakeet_manager: State<'_, ParakeetManager>,
) -> Result<ActiveStreamCapabilities, String> {
    persist_transcription_mode(&app, TRANSCRIPTION_MODE_REGULAR)?;

    let active_engine = resolve_active_engine(&app).await?;
    let provider_engine = provider_engine_from_settings(&active_engine);
    let capabilities = active_model_capabilities(&app, provider_engine).await?;
    if !capabilities.supports_streaming {
        return Err("Live preview requires a streaming-capable engine.".to_string());
    }

    // Every streaming engine now enables instantly: Whisper and Parakeet decode-ahead
    // (plans 032/051) reuse the already-loaded transcription model, and the cloud WS
    // engines need only their API key. The Parakeet EOU download+warmup that used to
    // live here returns when upstream FluidAudio fixes EOU (empty transcripts,
    // retested broken on 0.15.5 — plans/042 + 051).
    persist_transcription_mode(&app, TRANSCRIPTION_MODE_LIVE_PREVIEW)?;
    get_active_stream_capabilities(app, parakeet_manager).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gemini_opt_in_unlocks_real_time_words_before_activation() {
        let settings = Settings {
            gemini_live_streaming: true,
            ..Settings::default()
        };
        assert_eq!(
            saved_model_capabilities(ProviderEngine::Gemini, &settings),
            EngineStreamCapabilities::MANUAL_LIVE
        );
        assert_eq!(
            saved_model_capabilities(ProviderEngine::Openai, &settings),
            EngineStreamCapabilities::FINAL_ONLY
        );
    }

    #[test]
    fn assemblyai_offers_live_words_only_for_languages_it_can_stream() {
        for (language, expected) in [
            ("en", EngineStreamCapabilities::ASSEMBLYAI),
            ("auto", EngineStreamCapabilities::ASSEMBLYAI),
            ("bn", EngineStreamCapabilities::FINAL_ONLY),
        ] {
            let settings = Settings {
                speech_language: language.to_string(),
                ..Settings::default()
            };
            assert_eq!(
                saved_model_capabilities(ProviderEngine::AssemblyAi, &settings),
                expected,
                "{language}"
            );
        }
    }
}
