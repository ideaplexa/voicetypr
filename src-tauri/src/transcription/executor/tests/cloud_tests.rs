use super::ensure_cloud_task_supported;
use super::test_support::sample_job;
use crate::transcription::error::TranscriptionErrorCode;
use crate::transcription::{TranscriptionJob, TranscriptionSource};

#[test]
fn beta5_4c_cloud_hint_provenance_reaches_sanitizer_for_every_source() {
    use crate::cloud_stt::CloudTranscript;
    use crate::writing::{sanitize_transcript, WHISPER_STYLE_HINT};
    let text = format!("{WHISPER_STYLE_HINT} Send it now.");
    for source in [
        TranscriptionSource::DesktopRecording,
        TranscriptionSource::AudioFile,
        TranscriptionSource::AudioBytes,
        TranscriptionSource::RemoteServer,
    ] {
        for (engine, hint_sent) in [
            ("openai", true),
            ("groq", true),
            ("openai", false),
            ("groq", false),
            ("deepgram", false),
            ("soniox", false),
            ("cohere", false),
            ("gemini", false),
            ("muse", false),
            ("assemblyai", false),
        ] {
            let job = TranscriptionJob {
                source,
                engine: engine.to_string(),
                ..sample_job()
            };
            let mut transcript = CloudTranscript::from(text.clone());
            transcript.whisper_style_hint_sent = hint_sent;
            let result = super::cloud_transcription_result(&job, transcript);
            assert_eq!(result.whisper_style_hint_sent, hint_sent);
            assert_eq!(
                sanitize_transcript(&result.raw_text, result.whisper_style_hint_sent),
                if hint_sent { "Send it now." } else { &text },
                "engine: {engine}, source: {source:?}"
            );
        }
    }
}

#[test]
fn cloud_translate_to_english_rejected_for_unsupported_engines() {
    use crate::cloud_stt::CloudProvider;

    // No curated cloud provider supports translation; each must reject a
    // translate-to-English request instead of returning source-language
    // text that TranscriptionResult::new would mislabel as English.
    for provider in CloudProvider::ALL {
        let err = ensure_cloud_task_supported(*provider, true, TranscriptionSource::AudioFile)
            .expect_err("translate-to-English must be rejected on cloud");
        assert_eq!(err.code, TranscriptionErrorCode::EngineUnavailable);
        assert!(
            !err.retryable,
            "an unsupported task must not be flagged retryable"
        );
        assert!(
            err.user_message.contains("translate to English"),
            "message should name the unsupported task: {}",
            err.user_message
        );
        assert!(
            err.user_message.contains(provider.display_name()),
            "message should name the provider: {}",
            err.user_message
        );
    }

    // A plain transcribe task is always accepted on every cloud provider.
    for provider in CloudProvider::ALL {
        ensure_cloud_task_supported(*provider, false, TranscriptionSource::AudioFile)
            .expect("transcribe task must be accepted on cloud");
    }
}
