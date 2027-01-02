use super::*;

/// The captured take's mapping into the shared gate, for a take without live
/// words, paragraphs or opt-ins.
fn eligible(
    provider: CloudProvider,
    config: &RecordingConfig,
    tap: bool,
    engine: bool,
    has_key: bool,
) -> bool {
    sink_eligible(
        provider,
        tap,
        engine,
        config,
        has_key,
        false,
        false,
        LiveOptIns::default(),
    )
}

fn muse_recording_config() -> RecordingConfig {
    RecordingConfig {
        show_pill_widget: true,
        pill_indicator_mode: "when_recording".to_string(),
        ai_enabled: false,
        ai_provider: String::new(),
        ai_model: String::new(),
        current_model: "muse-voice-transcribe-1.0".to_string(),
        current_engine: "muse".to_string(),
        spoken_languages: vec!["en".to_string()],
        auto_router_v2_reroute_enabled: false,
        speech_language: "en".to_string(),
        language: crate::menu::languages::LanguageResolution::Honoured {
            language: "en".to_string(),
        },
        transcription_task: "transcribe".to_string(),
        final_text_language: "en".to_string(),
        show_recording_status: true,
        selected_microphone: None,
        auto_paste_transcription: true,
        loaded_at: std::time::Instant::now(),
    }
}

#[test]
fn muse_stream_sink_eligibility_mirrors_soniox() {
    let mut config = muse_recording_config();
    assert!(eligible(CloudProvider::Muse, &config, true, true, true));
    assert!(!eligible(CloudProvider::Muse, &config, true, true, false));
    assert!(!eligible(CloudProvider::Muse, &config, false, true, true));
    assert!(!eligible(CloudProvider::Muse, &config, true, false, true));

    config.transcription_task = "translate_to_english".to_string();
    assert!(!eligible(CloudProvider::Muse, &config, true, true, true));

    config.transcription_task = "transcribe".to_string();
    for engine in ["soniox", "deepgram", "whisper"] {
        config.current_engine = engine.to_string();
        assert!(!eligible(CloudProvider::Muse, &config, true, true, true));
    }
}

#[test]
fn assemblyai_stream_sink_eligibility_covers_the_32_streaming_languages() {
    let mut config = muse_recording_config();
    config.current_model = "assemblyai-stt-3-7".to_string();
    config.current_engine = "assemblyai".to_string();
    assert!(eligible(
        CloudProvider::AssemblyAi,
        &config,
        true,
        true,
        true
    ));
    assert!(!eligible(
        CloudProvider::AssemblyAi,
        &config,
        true,
        true,
        false
    ));
    assert!(!eligible(
        CloudProvider::AssemblyAi,
        &config,
        false,
        true,
        true
    ));
    assert!(!eligible(
        CloudProvider::AssemblyAi,
        &config,
        true,
        false,
        true
    ));

    config.transcription_task = "translate_to_english".to_string();
    assert!(!eligible(
        CloudProvider::AssemblyAi,
        &config,
        true,
        true,
        true
    ));

    config.transcription_task = "transcribe".to_string();
    for lang in crate::cloud_stt::assemblyai::STREAMING_LANGUAGES {
        config.speech_language = lang.to_string();
        assert!(
            eligible(CloudProvider::AssemblyAi, &config, true, true, true),
            "expected AssemblyAI streaming for supported language {lang:?}"
        );
    }
    for lang in [" EN ", "es-ES", "zh_Hans", "", "auto", "multilingual"] {
        config.speech_language = lang.to_string();
        assert!(
            eligible(CloudProvider::AssemblyAi, &config, true, true, true),
            "expected AssemblyAI streaming for normalized/empty language {lang:?}"
        );
    }

    for lang in ["bn", "pl", "uk", "id", "cs", "el"] {
        config.speech_language = lang.to_string();
        assert!(
            !eligible(CloudProvider::AssemblyAi, &config, true, true, true),
            "expected AssemblyAI REST fallback for unsupported language {lang:?}"
        );
    }

    config.speech_language = "en".to_string();
    for engine in ["soniox", "deepgram", "muse", "whisper"] {
        config.current_engine = engine.to_string();
        assert!(!eligible(
            CloudProvider::AssemblyAi,
            &config,
            true,
            true,
            true
        ));
    }
}

#[test]
fn deepgram_streams_regular_dictation_unless_paragraphs_need_the_upload_path() {
    let config = RecordingConfig {
        current_engine: "deepgram".into(),
        ..muse_recording_config()
    };
    let words = |live_preview, paragraphs| {
        sink_eligible(
            CloudProvider::Deepgram,
            true,
            true,
            &config,
            true,
            live_preview,
            paragraphs,
            LiveOptIns::default(),
        )
    };
    assert!(words(false, false));
    assert!(!words(false, true));
    assert!(words(true, true));
    assert!(!eligible(
        CloudProvider::Deepgram,
        &config,
        true,
        true,
        false
    ));
    assert!(!eligible(
        CloudProvider::Deepgram,
        &config,
        false,
        true,
        true
    ));
}

// ── One provider seam + the OpenAI live opt-in ───────────────────────

fn openai_recording_config() -> RecordingConfig {
    RecordingConfig {
        current_model: "openai".into(),
        current_engine: "openai".into(),
        ..muse_recording_config()
    }
}

#[test]
fn openai_realtime_needs_the_saved_opt_in_and_real_time_words() {
    let config = openai_recording_config();
    for (opted_in, live_preview, streams) in [
        (false, false, false),
        (false, true, false),
        (true, false, false),
        (true, true, true),
    ] {
        let live = LiveOptIns {
            openai: opted_in,
            gemini: true,
        };
        assert_eq!(
            CloudProvider::realtime("openai", live, live_preview).is_some(),
            streams,
            "opted_in={opted_in} live_preview={live_preview}"
        );
        assert_eq!(
            sink_eligible(
                CloudProvider::Openai,
                true,
                true,
                &config,
                true,
                live_preview,
                false,
                live
            ),
            streams
        );
    }
    assert!(!eligible(CloudProvider::Openai, &config, true, true, false));
    assert!(!eligible(CloudProvider::Openai, &config, false, true, true));
    assert!(!eligible(CloudProvider::Openai, &config, true, false, true));
    let translate = RecordingConfig {
        transcription_task: "translate".into(),
        ..config
    };
    assert!(!eligible(
        CloudProvider::Openai,
        &translate,
        true,
        true,
        true
    ));
}

#[test]
fn openai_realtime_rest_fallback_never_sends_the_live_model() {
    let model = CloudProvider::Openai.resolve_model_id(Some(openai_ws::DEFAULT_MODEL));
    assert_eq!(model, "gpt-transcribe");
    assert_eq!(CloudProvider::Openai.default_model().id, "gpt-transcribe");
}

#[test]
fn gemini_stream_uses_capture_format_and_keeps_live_model_out_of_rest() {
    let mut config = RecordingConfig {
        current_model: "gemini-transcribe-1".into(),
        current_engine: "gemini".into(),
        ..muse_recording_config()
    };
    let consent = LiveOptIns {
        gemini: true,
        openai: false,
    };
    let eligible = |config: &RecordingConfig, preview| {
        sink_eligible(
            CloudProvider::Gemini,
            true,
            true,
            config,
            true,
            preview,
            false,
            consent,
        )
    };
    assert!(eligible(&config, true));
    assert!(!eligible(&config, false));
    let word = |phrase: &str, language: &str| crate::writing::CustomWord {
        phrase: phrase.into(),
        language: Some(language.into()),
        enabled: true,
        spoken_form: None,
        scope: Default::default(),
        source: Default::default(),
    };
    let writing = crate::writing::WritingSettings {
        custom_words: vec![word("VoiceTypr", "en"), word("Autre", "fr")],
        ..Default::default()
    };
    config.spoken_languages.push("fr".into());
    let stream = gemini_stream_config(
        String::new(),
        48_000,
        2,
        &config.spoken_languages,
        Some(&writing),
    );
    assert_eq!(stream.languages, ["en", "fr"]);
    assert_eq!(stream.vocabulary, ["VoiceTypr"]);
    assert_eq!((stream.sample_rate, stream.channels), (48_000, 2));
    assert_eq!(stream.model, gemini_ws::DEFAULT_MODEL);
    assert_eq!(
        CloudProvider::Gemini.resolve_model_id(Some(&stream.model)),
        config.current_model
    );
    config.transcription_task = "translate_to_english".into();
    assert!(!eligible(&config, true));
}

#[test]
fn soniox_stream_config_carries_all_declared_languages() {
    let mut config = muse_recording_config();
    config.current_engine = "soniox".into();
    config.current_model = "stt-async-v6".into();
    config.spoken_languages = vec!["en".into(), "bn".into(), "auto".into(), "EN".into()];
    let languages = declared_languages(Some("en"), &config.spoken_languages);
    assert_eq!(languages, ["en", "bn"]);
    let stream = soniox_stream_config(String::new(), 16_000, 1, &languages, None);
    assert_eq!(stream.language_hints, ["en", "bn"]);
    assert_eq!((stream.sample_rate, stream.channels), (16_000, 1));

    assert_eq!(declared_languages(Some("en"), &["en".into()]), ["en"]);
    assert!(declared_languages(Some("auto"), &[]).is_empty());
}

#[tokio::test(start_paused = true)]
async fn gemini_final_or_upload_preserves_dispatch_and_cleanup_provenance() {
    use crate::cloud_stt::{common::SttError, CloudTranscript};
    use crate::transcription::{executor, TranscriptionJob, TranscriptionSource};
    let provider = CloudProvider::Gemini;
    let job = TranscriptionJob::from_legacy_settings(
        TranscriptionSource::DesktopRecording,
        "gemini",
        "gemini",
        Some("en".into()),
        false,
    );
    // The catalog currently offers one model. Inject a distinct SMART-capable
    // selection to catch fallback that accidentally hardcodes the default.
    const SELECTED: &str = "gemini-3.5-transcribe";
    assert_ne!(SELECTED, provider.default_model().id);
    for (final_result, dropped, live) in [
        (Some(Ok("live")), 0, true),
        (Some(Err(SttError::Network)), 0, false),
        (None, 0, false),
        (Some(Ok(" ")), 0, false),
        (Some(Ok("incomplete")), 1, false),
    ] {
        let registry = CloudWsFinalRegistry::new();
        let mut outcome = StreamOutcome {
            session_id: 1,
            revision: Arc::new(AtomicU64::new(0)),
            show_preview: true,
            final_tx: Some(registry.register(1, provider, |_| false)),
        };
        if let Some(result) = final_result {
            outcome.finalize_result(result.map(str::to_owned), dropped, || {}, |_| {});
        }
        let ws_text = registry.take(1, provider).await;
        let mut uploads = Vec::new();
        let result = resolve_or_upload(&job, ws_text, async || {
            executor::execute_cloud_attempt(
                provider,
                &job.model,
                || SELECTED,
                |model| {
                    uploads.push(model);
                    let transcript = CloudTranscript {
                        gemini_smart_cleanup: crate::cloud_stt::gemini::has_native_cleanup(model),
                        ..String::from("upload").into()
                    };
                    Ok::<_, ()>(executor::cloud_transcription_result(&job, transcript))
                },
            )
        })
        .await
        .unwrap();
        assert_eq!(result.model, job.model);
        assert_eq!(result.raw_text, if live { "live" } else { "upload" });
        assert_eq!(uploads, if live { vec![] } else { vec![SELECTED] });
        assert_eq!(result.remove_fillers_locally(true), live);
        assert!(!result.remove_fillers_locally(false));
    }
}
