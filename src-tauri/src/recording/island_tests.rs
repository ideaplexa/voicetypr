#[test]
fn every_recovery_kind_is_in_the_observability_vocabulary() {
    use super::RecoveryKind::*;
    let all = [
        Unknown,
        CloudFailed,
        NetworkOffline,
        ModelMissing,
        RemoteOffline,
        NoSpeech,
        NoAudio,
        Integrity,
        MicDroppedEmpty,
        EngineTimedOut,
        EngineFailed,
        KeyRejected,
        Incomplete,
    ];
    for kind in all {
        // A new kind fails to compile here until it is listed above.
        match kind {
            Unknown | CloudFailed | NetworkOffline | ModelMissing | RemoteOffline | NoSpeech
            | Integrity | MicDroppedEmpty | EngineTimedOut | EngineFailed | KeyRejected
            | NoAudio | Incomplete => {}
        }
        let value = serde_json::to_value(kind).unwrap();
        assert!(
            crate::observability::RECOVERY.contains(&value.as_str().unwrap()),
            "{value} missing from observability::RECOVERY"
        );
    }
}

use super::*;
#[test]
fn dictation_paths_never_focus_the_dashboard() {
    for source in [
        include_str!("../commands/audio.rs"),
        include_str!("../commands/audio_start_command.rs"),
        include_str!("../commands/audio_stop_command.rs"),
        include_str!("../commands/audio_config.rs"),
        crate::recording::audio_history_source_tests::AUDIO_HISTORY_SOURCE,
        include_str!("../commands/audio_lifecycle.rs"),
        include_str!("../commands/audio_outcomes.rs"),
        include_str!("../commands/audio_stop.rs"),
        include_str!("../commands/audio_stop_exec.rs"),
        include_str!("../commands/audio_stop_exec/execution.rs"),
        include_str!("../commands/audio_stop_exec/preparation.rs"),
        include_str!("../commands/audio_stop_exec/transcription_task.rs"),
        include_str!("../commands/audio_stop_exec/delivery.rs"),
        include_str!("../commands/audio_stop_exec/transcription_failure.rs"),
        include_str!("../commands/audio_lan.rs"),
        include_str!("../commands/audio_upload.rs"),
        include_str!("../commands/audio_upload/types.rs"),
        include_str!("../commands/audio_upload/diarization.rs"),
        include_str!("../commands/audio_upload/pipeline.rs"),
        include_str!("../commands/audio_upload/commands.rs"),
        include_str!("delivery.rs"),
        include_str!("../cloud_stt/soniox_app.rs"),
        include_str!("../../crates/voicetypr-cloud-stt/src/soniox/mod.rs"),
        include_str!("../../crates/voicetypr-cloud-stt/src/soniox/ownership.rs"),
        include_str!("../../crates/voicetypr-cloud-stt/src/soniox/storage.rs"),
        include_str!("../../crates/voicetypr-cloud-stt/src/soniox/cleanup.rs"),
        include_str!("../../crates/voicetypr-cloud-stt/src/soniox/transcribe.rs"),
    ] {
        assert!(!source.contains("focus_main_window"));
    }
}
#[test]
fn polish_failures_and_all_note_shapes_use_closed_codes() {
    use crate::ai::error::AiProviderError;
    for (error, reason) in [
        (AiProviderError::Timeout, "timeout"),
        (AiProviderError::RateLimited, "rate_limited"),
        (AiProviderError::Network, "network"),
        (AiProviderError::BadResponse, "error"),
        (
            AiProviderError::OutputGuard(crate::ai::output_guard::OutputGuardReason::Answered),
            "guard",
        ),
        (
            AiProviderError::OutputGuard(crate::ai::output_guard::OutputGuardReason::ChangedNumber),
            "changed_number",
        ),
        (
            AiProviderError::OutputGuard(
                crate::ai::output_guard::OutputGuardReason::ChangedNegation,
            ),
            "changed_negation",
        ),
        (
            AiProviderError::OutputGuard(
                crate::ai::output_guard::OutputGuardReason::ChangedLanguage,
            ),
            "changed_language",
        ),
        (
            AiProviderError::OutputGuard(
                crate::ai::output_guard::OutputGuardReason::ChangedContent,
            ),
            "changed_content",
        ),
        (
            AiProviderError::OutputGuard(
                crate::ai::output_guard::OutputGuardReason::ChangedSentences,
            ),
            "changed_content",
        ),
        (
            AiProviderError::OutputGuard(
                crate::ai::output_guard::OutputGuardReason::LongUnpunctuated,
            ),
            "long_unpunctuated",
        ),
    ] {
        assert_eq!(serde_json::to_value(polish_reason(&error)).unwrap(), reason);
    }
    for note in [
        Note::MicSilent,
        Note::StorageFailed,
        Note::TranslateFailed,
        Note::ModelFallback {
            engine_short: "Whisper Large".into(),
            alt_engine_short: "Whisper Tiny".into(),
        },
        Note::GpuFallback {
            engine_short: "Whisper".into(),
        },
        Note::PolishSkipped {
            reason: PolishReason::Guard,
        },
        Note::CommandSkipped {
            reason: crate::insertion::voice_keys::SkipReason::TypedSince,
        },
        Note::SendSkipped {
            reason: crate::insertion::send::SendSkipped::FocusChanged,
        },
        Note::AgentNoteOffer,
        Note::ParakeetPreparing,
        Note::MicSwitched,
    ] {
        let value = serde_json::to_value(NoteEvent {
            generation: 42,
            note,
        })
        .unwrap();
        assert!(value.as_object().unwrap().keys().all(|key| matches!(
            key.as_str(),
            "generation" | "kind" | "reason" | "engine_short" | "alt_engine_short"
        )));
    }
}

#[test]
fn note_payload_is_closed_and_content_free() {
    let value = serde_json::to_value(NoteEvent {
        generation: 42,
        note: Note::MicDropped { captured_ms: 1000 },
    })
    .unwrap();
    assert_eq!(
        value,
        serde_json::json!({"generation":42,"kind":"mic_dropped","captured_ms":1000})
    );
    assert_eq!(
        serde_json::to_value(PolishReason::RateLimited).unwrap(),
        "rate_limited"
    );
}
