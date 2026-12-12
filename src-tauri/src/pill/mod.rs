pub mod context;
pub mod geometry;
pub mod hit_test;
pub mod icons;
pub mod level;
pub mod native;
pub mod positioning;

#[tauri::command(rename = "stop_recording")]
pub(crate) async fn stop_recording_from_window(
    window: tauri::WebviewWindow,
    generation: Option<u64>,
) -> Result<String, String> {
    use crate::commands::audio::{self, RecorderState};
    use crate::{AppState, RecordingState};
    use tauri::Manager;

    let app = window.app_handle();
    let recorder = app.state::<RecorderState>();
    let Some(generation) = generation else {
        if window.label() == "pill" {
            return Err("Recording generation required".into());
        }
        return audio::stop_recording(app.clone(), recorder).await;
    };
    let state = app.state::<AppState>();
    let (current, phase) = state.pending_start.current_take(&state);
    if generation == 0
        || generation != current
        || !matches!(phase, RecordingState::Starting | RecordingState::Recording)
    {
        return Ok(String::new());
    }
    audio::stop_take(
        app.clone(),
        recorder,
        crate::audio::recorder::STOP_POST_ROLL,
        std::time::Instant::now(),
        None,
        phase,
        generation,
        false,
    )
    .await
}

#[tauri::command]
pub fn pill_get_geometry(window: tauri::WebviewWindow) -> Result<geometry::Geometry, String> {
    use tauri::Manager;
    use tauri_plugin_store::StoreExt;
    if window.label() != "pill" {
        return Err("Pill window required".into());
    }
    let store = window
        .app_handle()
        .store("settings")
        .map_err(|e| e.to_string())?;
    let position = store.get("pill_indicator_position");
    Ok(geometry::Geometry::new(
        position
            .as_ref()
            .and_then(|v| v.as_str())
            .unwrap_or("bottom-center"),
    ))
}
