//! Remote "paste at cursor" helpers for password-gated sharing servers.

use std::sync::atomic::{AtomicBool, Ordering};

pub use voicetypr_core::remote_protocol::remote_paste_allowed;

static REMOTE_PASTE_ENABLED: AtomicBool = AtomicBool::new(false);

/// Runtime opt-in, mirrored from `RemoteServerConfig::allow_remote_paste`.
pub fn set_remote_paste_enabled(enabled: bool) {
    REMOTE_PASTE_ENABLED.store(enabled, Ordering::SeqCst);
}

pub fn is_remote_paste_enabled() -> bool {
    REMOTE_PASTE_ENABLED.load(Ordering::SeqCst)
}

/// Only local text stages. No Polish, History, recording state or UI events.
pub(crate) fn prepare(
    take: &crate::transcription::TranscriptionResult,
    settings: &crate::writing::WritingSettings,
    format: crate::writing::FormatStageSettings,
) -> String {
    use crate::writing::{
        apply_final_restoration_guard, effective_transcript_language, format_for_transcription,
        protected_terms, run_deterministic_stages, should_run_format_stage,
    };
    let language = effective_transcript_language(take);
    let language = language.as_deref();
    let library = run_deterministic_stages(
        &take.raw_text,
        take.whisper_style_hint_sent,
        language,
        settings,
        &mut Vec::new(),
    );
    let formatted = if should_run_format_stage(library.literal_locked, false) {
        format_for_transcription(
            &library.text,
            take,
            language,
            format,
            &protected_terms(settings, language),
        )
    } else {
        None
    };
    apply_final_restoration_guard(
        formatted.as_deref().unwrap_or(&library.text),
        &library.provenance,
        library.literal_locked,
        false,
    )
    .0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_toggle_round_trips() {
        set_remote_paste_enabled(true);
        assert!(is_remote_paste_enabled());
        set_remote_paste_enabled(false);
        assert!(!is_remote_paste_enabled());
    }
}
