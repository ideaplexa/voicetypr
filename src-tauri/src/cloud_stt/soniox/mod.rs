//! Soniox cloud STT: async Files + Transcriptions + poll flow.

use super::common::{self, AuthScheme};
use tauri::AppHandle;

mod cleanup;
mod ownership;
mod storage;
mod transcribe;

const BASE: &str = "https://api.soniox.com/v1";
const MANAGEMENT_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
const CLEANUP_DEADLINE: std::time::Duration = std::time::Duration::from_secs(60);
const CLEANUP_TIMEOUT_MESSAGE: &str = "Soniox cleanup timed out. Some records may already have been removed. Refresh storage counts and retry cleanup.";
const CLEANUP_ALREADY_RUNNING_MESSAGE: &str =
    "Soniox cleanup is already running. Wait for it to finish, then refresh storage counts.";

pub(super) async fn validate_key(key: &str) -> Result<(), String> {
    common::get_validate(
        "https://api.soniox.com/v1/models",
        AuthScheme::Bearer,
        key,
        "Soniox",
    )
    .await
    .map_err(|e| e.message("Soniox"))
}

/// API base for the async Files + Transcriptions flow. Tests override this
/// via [`set_base_url_override`] to point the whole flow at a wiremock server.
fn base_url() -> String {
    BASE_OVERRIDE.with(|cell| {
        cell.borrow()
            .as_ref()
            .cloned()
            .unwrap_or_else(|| BASE.to_string())
    })
}

thread_local! {
    static BASE_OVERRIDE: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn set_base_url_override(base: Option<String>) {
    BASE_OVERRIDE.with(|cell| *cell.borrow_mut() = base);
}

fn stored_key(app: &AppHandle) -> Result<String, String> {
    crate::secure_store::secure_get(app, crate::cloud_stt::CloudProvider::Soniox.key_name())?
        .ok_or_else(|| "Soniox API key not set".to_string())
}

pub(crate) use cleanup::cleanup_stored;
pub(crate) use storage::{storage_counts, SonioxCleanupResult, SonioxStorageCounts};
pub(super) use transcribe::{transcribe_typed, transcribe_typed_diarized};

#[cfg(test)]
mod tests;
