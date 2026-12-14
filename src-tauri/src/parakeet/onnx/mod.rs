//! Windows x64 CPU ONNX backend and platform-neutral lifecycle tests.

#[cfg_attr(
    not(all(target_os = "windows", target_arch = "x86_64")),
    allow(dead_code)
)]
pub mod chunking;
// The model table feeds the platform-neutral catalog; downloads run on Windows only.
pub mod download;
#[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
pub(crate) mod own_v3;
#[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
#[cfg_attr(
    not(all(target_os = "windows", target_arch = "x86_64")),
    allow(dead_code)
)]
pub(crate) mod resident;
#[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
pub(crate) mod runtime;
#[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
pub mod slot;
#[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
mod terminate;
#[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
mod unknown_token;
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
pub static LOCAL_MODEL_GATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
/// Serializes ONNX download and delete without blocking Whisper transcription.
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
pub static MODEL_OPERATION_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
pub mod session;
#[cfg_attr(
    not(all(target_os = "windows", target_arch = "x86_64")),
    allow(dead_code)
)]
pub mod threads;

#[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
pub(crate) fn selected_model_matches(
    engine: Option<&str>,
    model: Option<&str>,
    expected_engine: &str,
    expected_model: &str,
) -> bool {
    engine == Some(expected_engine) && model == Some(expected_model)
}

#[cfg(test)]
mod selection_tests {
    #[test]
    fn only_current_model_can_preload() {
        use super::selected_model_matches as matches;
        assert!(matches(Some("whisper"), Some("base"), "whisper", "base"));
        assert!(!matches(Some("parakeet"), Some("base"), "whisper", "base"));
        assert!(!matches(Some("whisper"), Some("large"), "whisper", "base"));
        assert!(!matches(None, None, "whisper", "base"));
    }
}
