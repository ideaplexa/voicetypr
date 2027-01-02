//! Soniox cloud STT: async Files + Transcriptions + poll flow.

use super::common::{self, AuthScheme};

mod cleanup;
mod ownership;
mod payload;
mod storage;
mod transcribe;

const BASE: &str = "https://api.soniox.com/v1";
const MANAGEMENT_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
const CLEANUP_DEADLINE: std::time::Duration = std::time::Duration::from_secs(60);
const CLEANUP_TIMEOUT_MESSAGE: &str = "Soniox cleanup timed out. Some records may already have been removed. Refresh storage counts and retry cleanup.";
const CLEANUP_ALREADY_RUNNING_MESSAGE: &str =
    "Soniox cleanup is already running. Wait for it to finish, then refresh storage counts.";

pub async fn validate_key(key: &str) -> Result<(), String> {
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

pub use cleanup::cleanup_stored_with_key;
pub use storage::{storage_counts_with_key, SonioxCleanupResult, SonioxStorageCounts};
pub use transcribe::{transcribe_typed, transcribe_typed_diarized};

/// ISO 639-1 codes Soniox STT accepts in `language_hints`.
const SUPPORTED_LANGUAGE_HINTS: &[&str] = &[
    "af", "sq", "ar", "az", "eu", "be", "bn", "bs", "bg", "ca", "zh", "hr", "cs", "da", "nl", "en",
    "et", "fi", "fr", "gl", "de", "el", "gu", "he", "hi", "hu", "is", "id", "it", "ja", "kn", "kk",
    "ko", "lv", "lt", "mk", "ms", "ml", "mr", "no", "fa", "pl", "pt", "pa", "ro", "ru", "sr", "sk",
    "sl", "es", "su", "sw", "sv", "tl", "ta", "te", "th", "tr", "uk", "ur", "uz", "vi", "cy",
];

/// Normalize hints to Soniox's ISO 639-1 table: trim, lowercase, take the base
/// language of a region tag, drop `auto`/unsupported codes, dedupe, keep order.
pub(crate) fn sanitize_language_hints<'a>(hints: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for raw in hints {
        let normalized = raw.trim().to_ascii_lowercase();
        let code = normalized.split(['-', '_']).next().unwrap_or_default();
        if SUPPORTED_LANGUAGE_HINTS.contains(&code) && !kept.iter().any(|hint| hint == code) {
            kept.push(code.to_string());
        }
    }
    kept
}

/// Primary language first when concrete, then every declared language.
pub(crate) fn language_hints(primary: Option<&str>, spoken: &[String]) -> Vec<String> {
    sanitize_language_hints(primary.into_iter().chain(spoken.iter().map(String::as_str)))
}

#[cfg(test)]
mod tests;
