//! The engine wired to the app: its settings store and data directory.

use super::super::client::AccountError;
use super::engine::{ProfileStore, ProfileSyncEngine, ResetGuard, SyncNowSummary};
use super::mapper::ProfileSnapshot;
use super::state::STATE_FILE;
use crate::ai::prompts::{self, EnhancementOptions};
use crate::commands::settings;
use crate::writing::{load_writing_settings, save_writing_settings};
use serde_json::json;
use std::path::PathBuf;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_store::StoreExt;

pub(super) struct AppProfile<'a>(pub(super) &'a AppHandle);

impl ProfileStore for AppProfile<'_> {
    fn load(&self) -> Result<ProfileSnapshot, AccountError> {
        let store = self
            .0
            .store("settings")
            .map_err(|_| AccountError::Storage)?;
        let ai_enabled = store
            .get("ai_enabled")
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        let polish_preset = if ai_enabled {
            let options = match store.get("enhancement_options") {
                Some(value) => prompts::parse_enhancement_options_from_value(&value, true)
                    .map_err(|_| AccountError::Storage)?,
                None => EnhancementOptions::default_for_ai_enabled(true),
            };
            Some(options.preset)
        } else {
            None
        };
        Ok(ProfileSnapshot {
            // An unreadable dictionary stops the sync: it is not an empty one.
            writing: load_writing_settings(self.0).map_err(|_| AccountError::Storage)?,
            writing_saved: store.get("writing_settings").is_some(),
            remove_fillers: settings::transcript_remove_fillers(&store),
            auto_paragraphs: settings::read_transcript_paragraphs(self.0),
            polish_preset,
        })
    }

    fn save(&self, before: &ProfileSnapshot, after: &ProfileSnapshot) -> Result<(), AccountError> {
        if after.writing != before.writing {
            save_writing_settings(self.0, &after.writing).map_err(|_| AccountError::Storage)?;
        }
        let store = self
            .0
            .store("settings")
            .map_err(|_| AccountError::Storage)?;
        if after.remove_fillers != before.remove_fillers {
            store.set("transcript_remove_fillers", json!(after.remove_fillers));
        }
        if after.auto_paragraphs != before.auto_paragraphs {
            store.set("transcript_paragraphs", json!(after.auto_paragraphs));
        }
        if let Some(preset) = after.polish_preset {
            if after.polish_preset != before.polish_preset {
                store.set("enhancement_options", json!({ "preset": preset }));
            }
        }
        store.save().map_err(|_| AccountError::Storage)
    }
}

fn engine(app: &AppHandle) -> State<'_, ProfileSyncEngine> {
    if app.try_state::<ProfileSyncEngine>().is_none() {
        // A second `manage` of the same type is ignored, so there is one lock.
        app.manage(ProfileSyncEngine::default());
    }
    app.state()
}

fn state_path(app: &AppHandle) -> Result<PathBuf, AccountError> {
    let data = app.path().app_data_dir();
    Ok(data.map_err(|_| AccountError::Storage)?.join(STATE_FILE))
}

pub(crate) async fn sync_now(app: &AppHandle) -> Result<SyncNowSummary, AccountError> {
    crate::account::ensure_allowed()?;
    let session = super::super::manager(app)?;
    let summary = engine(app)
        .sync_now(&session, &state_path(app)?, &AppProfile(app))
        .await?;
    if summary.applied > 0 {
        crate::commands::audio::invalidate_recording_config_cache(app).await;
        crate::menu::runtime::refresh(app);
        for event in [
            "settings-changed",
            // The webview reloads its writing settings, or it would save over these.
            "dictionary-changed",
            "polish-options-changed",
        ] {
            let _ = app.emit(event, ());
        }
    }
    Ok(summary)
}

/// Call after a sign-in ends. A failure is only logged: the sign-out stands.
pub(crate) async fn forget_account(app: &AppHandle) {
    let cleared = match state_path(app) {
        Ok(path) => engine(app).forget(&path, &AppProfile(app)).await,
        Err(error) => Err(error),
    };
    if let Err(error) = cleared {
        log::warn!("Profile sync state was not cleared: {error}");
    }
}

/// Call after a sign-in. A failure is only logged: the next sync claims the state.
pub(crate) async fn account_signed_in(app: &AppHandle, account_id: &str) {
    let claimed = match state_path(app) {
        Ok(path) => {
            let engine = engine(app);
            engine.signed_in(&path, &AppProfile(app), account_id).await
        }
        Err(error) => Err(error),
    };
    if let Err(error) = claimed {
        log::warn!("Profile sync state was not handed over: {error}");
    }
}

/// For an app data reset: the emptied settings must not read as deletions, and
/// a sync in flight must not bring the data back. Keep the guard until the
/// reset is done.
pub(crate) async fn reset(app: &AppHandle) -> (ResetGuard, Result<(), AccountError>) {
    let engine = engine(app);
    let guard = engine.invalidate();
    let erased = match state_path(app) {
        Ok(path) => engine.erase(&path).await,
        Err(error) => Err(error),
    };
    (guard, erased)
}
