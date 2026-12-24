use super::*;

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
        loaded_at: std::time::Instant::now(),
    }
}

#[test]
fn muse_stream_sink_eligibility_mirrors_soniox() {
    let mut config = muse_recording_config();
    assert!(muse_stream_sink_eligible(true, true, &config, true));
    assert!(!muse_stream_sink_eligible(true, true, &config, false));
    assert!(!muse_stream_sink_eligible(false, true, &config, true));
    assert!(!muse_stream_sink_eligible(true, false, &config, true));

    config.transcription_task = "translate_to_english".to_string();
    assert!(!muse_stream_sink_eligible(true, true, &config, true));

    config.transcription_task = "transcribe".to_string();
    for engine in ["soniox", "deepgram", "whisper"] {
        config.current_engine = engine.to_string();
        assert!(!muse_stream_sink_eligible(true, true, &config, true));
    }
}

#[test]
fn assemblyai_stream_sink_eligibility_covers_the_32_streaming_languages() {
    let mut config = muse_recording_config();
    config.current_model = "assemblyai-stt-3-7".to_string();
    config.current_engine = "assemblyai".to_string();
    assert!(assemblyai_stream_sink_eligible(true, true, &config, true));
    assert!(!assemblyai_stream_sink_eligible(true, true, &config, false));
    assert!(!assemblyai_stream_sink_eligible(false, true, &config, true));
    assert!(!assemblyai_stream_sink_eligible(true, false, &config, true));

    config.transcription_task = "translate_to_english".to_string();
    assert!(!assemblyai_stream_sink_eligible(true, true, &config, true));

    config.transcription_task = "transcribe".to_string();
    for lang in crate::cloud_stt::assemblyai::STREAMING_LANGUAGES {
        config.speech_language = lang.to_string();
        assert!(
            assemblyai_stream_sink_eligible(true, true, &config, true),
            "expected AssemblyAI streaming for supported language {lang:?}"
        );
    }
    for lang in [" EN ", "es-ES", "zh_Hans", "", "auto", "multilingual"] {
        config.speech_language = lang.to_string();
        assert!(
            assemblyai_stream_sink_eligible(true, true, &config, true),
            "expected AssemblyAI streaming for normalized/empty language {lang:?}"
        );
    }

    for lang in ["bn", "pl", "uk", "id", "cs", "el"] {
        config.speech_language = lang.to_string();
        assert!(
            !assemblyai_stream_sink_eligible(true, true, &config, true),
            "expected AssemblyAI REST fallback for unsupported language {lang:?}"
        );
    }

    config.speech_language = "en".to_string();
    for engine in ["soniox", "deepgram", "muse", "whisper"] {
        config.current_engine = engine.to_string();
        assert!(!assemblyai_stream_sink_eligible(true, true, &config, true));
    }
}

#[test]
fn deepgram_streams_regular_dictation_unless_paragraphs_need_the_upload_path() {
    let config = RecordingConfig {
        current_engine: "deepgram".into(),
        ..muse_recording_config()
    };
    let eligible = |live_preview, paragraphs| {
        deepgram_stream_sink_eligible(true, true, &config, true, live_preview, paragraphs)
    };
    assert!(eligible(false, false));
    assert!(!eligible(false, true));
    assert!(eligible(true, true));
    assert!(!deepgram_stream_sink_eligible(
        true, true, &config, false, false, false
    ));
    assert!(!deepgram_stream_sink_eligible(
        false, true, &config, true, false, false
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
        let live = CloudProvider::openai_live(opted_in, live_preview);
        assert_eq!(
            CloudProvider::realtime("openai", live).is_some(),
            streams,
            "opted_in={opted_in} live_preview={live_preview}"
        );
        assert_eq!(
            openai_stream_sink_eligible(true, true, &config, true, live),
            streams
        );
    }
    assert!(!openai_stream_sink_eligible(
        true, true, &config, false, true
    ));
    assert!(!openai_stream_sink_eligible(
        false, true, &config, true, true
    ));
    assert!(!openai_stream_sink_eligible(
        true, false, &config, true, true
    ));
    let translate = RecordingConfig {
        transcription_task: "translate".into(),
        ..config
    };
    assert!(!openai_stream_sink_eligible(
        true, true, &translate, true, true
    ));
}

#[test]
fn openai_realtime_rest_fallback_never_sends_the_live_model() {
    let model = CloudProvider::Openai.resolve_model_id(Some(openai_ws::DEFAULT_MODEL));
    assert_eq!(model, "gpt-transcribe");
    assert_eq!(CloudProvider::Openai.default_model().id, "gpt-transcribe");
}
