//! AssemblyAI speech-to-text over the v2 batch API and v3 realtime WebSocket.

pub(crate) mod rest;
pub mod ws;

pub use rest::POLL_TIMEOUT;
pub use rest::{
    drain_pending_deletes, drain_pending_deletes_within, transcribe_diarized_typed,
    transcribe_typed, validate_key,
};

pub const DEFAULT_BASE_URL: &str = "https://api.assemblyai.com";
pub(crate) const DEFAULT_WS_ENDPOINT: &str = "wss://streaming.assemblyai.com/v3/ws";
pub const DEFAULT_MODEL: &str = "assemblyai-stt-3-7";
pub const UNIVERSAL_2_MODEL: &str = "universal-2";
pub(crate) const ASSEMBLYAI_37_RT_AGENT_MODEL: &str = "assemblyai-stt-3-7-realtime-agent";
pub(crate) const ASSEMBLYAI_37_RT_MODEL: &str = "assemblyai-stt-3-7-realtime";

/// Exact language codes AssemblyAI's 3.7 streaming models accept.
pub const STREAMING_LANGUAGES: &[&str] = &[
    "af", "ar", "yue", "ca", "da", "nl", "en", "et", "fi", "fr", "gl", "de", "he", "hi", "it",
    "ja", "ko", "zh", "mr", "no", "nn", "fa", "pt", "ro", "ru", "es", "sv", "tr", "ur", "vi", "xh",
    "zu",
];

/// Normalize a user/BCP-47-ish language spelling to the single streaming code
/// AssemblyAI accepts (`en-US`/`en_US` stream as `en`). Empty and unsupported
/// languages have no streaming code.
pub fn normalize_streaming_language(language: &str) -> Option<String> {
    let normalized = language.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return None;
    }
    let base = normalized
        .split(['-', '_'])
        .next()
        .filter(|base| !base.is_empty())?;
    STREAMING_LANGUAGES.contains(&base).then(|| base.to_owned())
}

pub fn supports_streaming_language(language: &str) -> bool {
    normalize_streaming_language(language).is_some()
}

/// Empty/auto/multilingual sessions use the realtime model's native detection
/// and code-switching rather than a single-language steering hint.
pub fn uses_streaming_language_detection(language: &str) -> bool {
    matches!(
        language.trim().to_ascii_lowercase().as_str(),
        "" | "auto" | "multilingual"
    )
}

fn is_loopback_host(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host == "localhost"
        || host == "::1"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

#[cfg(test)]
mod tests;
