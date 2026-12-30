//! Regression tests for backend hot-path config caching and focus settle rules.
use super::*;

#[test]
fn focus_settle_skips_non_activating_panel_and_keeps_focus_affecting_windows() {
    assert_eq!(focus_settle_after_hide(false), None);
    assert_eq!(focus_settle_after_hide_for(true, true), None);
    assert_eq!(
        focus_settle_after_hide_for(true, false),
        Some(std::time::Duration::from_millis(20))
    );
    #[cfg(target_os = "macos")]
    assert_eq!(focus_settle_after_hide(true), None);
    #[cfg(not(target_os = "macos"))]
    assert_eq!(
        focus_settle_after_hide(true),
        Some(std::time::Duration::from_millis(20))
    );
}

#[tokio::test]
async fn recording_config_caches_selected_microphone_and_auto_paste_and_invalidates() {
    use tauri_plugin_store::StoreExt;
    let root = tempfile::tempdir().unwrap();
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = root.path().to_str().unwrap().into();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .manage(crate::AppState::new())
        .build(context)
        .unwrap();

    let store = app.store("settings").unwrap();
    store.set("selected_microphone", serde_json::json!("Studio Mic"));
    store.set("auto_paste_transcription", serde_json::json!(false));

    let loaded = get_recording_config(app.handle()).await.unwrap();
    assert_eq!(loaded.selected_microphone.as_deref(), Some("Studio Mic"));
    assert!(!loaded.auto_paste_transcription);

    // Mutating the store without invalidation still returns cached values.
    store.set("selected_microphone", serde_json::json!("USB Mic"));
    store.set("auto_paste_transcription", serde_json::json!(true));
    let cached = get_recording_config(app.handle()).await.unwrap();
    assert_eq!(cached.selected_microphone.as_deref(), Some("Studio Mic"));
    assert!(!cached.auto_paste_transcription);

    // After invalidation, fresh values are loaded.
    invalidate_recording_config_cache(app.handle()).await;
    let refreshed = get_recording_config(app.handle()).await.unwrap();
    assert_eq!(refreshed.selected_microphone.as_deref(), Some("USB Mic"));
    assert!(refreshed.auto_paste_transcription);
}
