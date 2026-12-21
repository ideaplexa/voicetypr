use tauri::{AppHandle, Manager};

use super::failed;

pub(super) fn engine_code(engine: &str) -> Result<&'static str, String> {
    match engine {
        "whisper" => Ok("whisper"),
        "parakeet" => Ok("parakeet"),
        _ => Err("--engine must be whisper or parakeet".into()),
    }
}

/// Whisper Base (English) on the CPU, Parakeet TDT V3 on ONNX Runtime.
pub(super) fn model_for(engine: &str) -> &'static str {
    if engine == "whisper" {
        "base.en"
    } else {
        "parakeet-tdt-0.6b-v3"
    }
}

pub(super) async fn download(app: &AppHandle, engine: &str) -> Result<(), String> {
    let model = model_for(engine);
    if engine == "parakeet" {
        let manager = app.state::<crate::parakeet::ParakeetManager>();
        return manager
            .download_model(app, model, None, |_, _, _| {})
            .await
            .map_err(failed("Parakeet download"));
    }
    let whisper =
        app.state::<tauri::async_runtime::RwLock<crate::whisper::manager::WhisperManager>>();
    if whisper.read().await.get_model_path(model).is_some() {
        return Ok(());
    }
    let (info, path, dir) = {
        let manager = whisper.read().await;
        let (info, path) = manager
            .get_model_info(model)
            .map_err(failed("Whisper catalog"))?;
        (info, path, manager.models_dir())
    };
    crate::whisper::manager::WhisperManager::download_model_file(
        &info,
        &path,
        &dir,
        None,
        |_, _| {},
    )
    .await
    .map_err(failed("Whisper download"))?;
    whisper.write().await.refresh_downloaded_status();
    Ok(())
}
