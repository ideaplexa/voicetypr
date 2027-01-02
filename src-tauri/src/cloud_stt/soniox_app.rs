//! Tauri application adapter around the pure Soniox protocol implementation.
//! Owns secure-store key lookup, dashboard progress/limit events, vocabulary
//! compilation, and recording-generation capture before the first await.

use super::{common, soniox, CloudProvider, CloudTranscript};
use std::path::Path;
use tauri::AppHandle;

pub(crate) use soniox::{SonioxCleanupResult, SonioxStorageCounts};

fn stored_key(app: &AppHandle) -> Result<String, String> {
    crate::secure_store::secure_get(app, CloudProvider::Soniox.key_name())?
        .ok_or_else(|| "Soniox API key not set".to_string())
}

pub(crate) async fn storage_counts(app: &AppHandle) -> Result<SonioxStorageCounts, String> {
    let key = stored_key(app)?;
    soniox::storage_counts_with_key(&key).await
}

pub(crate) async fn cleanup_stored(app: &AppHandle) -> Result<SonioxCleanupResult, String> {
    use tauri::Emitter;

    let key = stored_key(app)?;
    let report = |done: u64, total: u64| {
        let _ = app.emit(
            "soniox-cleanup-progress",
            serde_json::json!({ "deleted": done, "total": total }),
        );
    };
    soniox::cleanup_stored_with_key(&key, Some(&report)).await
}

pub(super) async fn transcribe_typed(
    app: &AppHandle,
    key: &str,
    model: &str,
    wav_path: &Path,
    language: Option<&str>,
    spoken_languages: &[String],
    vocabulary: &crate::writing::WritingSettings,
) -> Result<String, common::SttError> {
    let generation = crate::commands::audio::current_recording_generation();
    let soniox_context = crate::writing::compile_soniox_context(vocabulary, language);
    let result = soniox::transcribe_typed(
        key,
        model,
        wav_path,
        language,
        spoken_languages,
        soniox_context,
    )
    .await;
    if matches!(result, Err(common::SttError::LimitExceeded { .. })) {
        notify_storage_limit(app, generation).await;
    }
    result
}

pub(super) async fn transcribe_typed_diarized(
    app: &AppHandle,
    key: &str,
    model: &str,
    wav_path: &Path,
    language: Option<&str>,
    spoken_languages: &[String],
) -> Result<CloudTranscript, common::SttError> {
    let generation = crate::commands::audio::current_recording_generation();
    let soniox_context = crate::writing::compile_soniox_context(
        &crate::writing::vocabulary_scope::load(app, None).unwrap_or_default(),
        language,
    );
    let result = soniox::transcribe_typed_diarized(
        key,
        model,
        wav_path,
        language,
        spoken_languages,
        soniox_context,
    )
    .await;
    if matches!(result, Err(common::SttError::LimitExceeded { .. })) {
        notify_storage_limit(app, generation).await;
    }
    result
}

/// Content-free island blocker; dashboard feedback only if already visible.
async fn notify_storage_limit(app: &AppHandle, generation: u64) {
    use tauri::{Emitter, Manager};
    crate::outcome::present(
        app,
        crate::outcome::Scope::take(generation),
        crate::outcome::Outcome::Refused(crate::outcome::Refusal::SonioxStorageFull),
    );
    if !app
        .get_webview_window("main")
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false)
    {
        return;
    }
    let _ = app.emit(
        "soniox-storage-limit",
        serde_json::json!({
            "title": "Soniox storage limit reached",
            "message": "Automatic cleanup could not free enough space. Sources → Cloud → Clean up stored files retries records from this app session. Manage older or other-client records in the Soniox console.",
            "autoHealed": false,
        }),
    );
}
