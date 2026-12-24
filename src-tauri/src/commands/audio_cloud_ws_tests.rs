use super::*;
// ── Cloud WS-final authority (plans 043b + 044) ──────────────────────
// All tests below touch the global CLOUD_WS_FINAL map, so they serialize and
// use disjoint generation keys as belt-and-braces.
static CLOUD_WS_FINAL_GUARD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn insert_ws_final(generation: u64, rx: oneshot::Receiver<Result<String, SttError>>) {
    super::CLOUD_WS_FINAL
        .lock()
        .unwrap()
        .insert(generation, (CloudProvider::Soniox, rx));
}

#[tokio::test]
async fn ws_final_returns_text_on_matching_generation() {
    let _guard = CLOUD_WS_FINAL_GUARD.lock().await;
    let (tx, rx) = oneshot::channel();
    let _ = tx.send(Ok("hello".to_string()));
    insert_ws_final(42, rx);
    let result = super::take_cloud_ws_final(42, CloudProvider::Soniox).await;
    assert_eq!(result.as_deref(), Some("hello"));
    // Entry consumed by take.
    assert!(!super::CLOUD_WS_FINAL.lock().unwrap().contains_key(&42));
}

#[tokio::test]
async fn ws_final_mismatched_take_never_consumes_another_generations_entry() {
    // Codex 043b finding: a delayed OLDER task must not consume-and-discard a
    // NEWER recording's receiver. take(200) leaves generation 100's entry alone.
    let _guard = CLOUD_WS_FINAL_GUARD.lock().await;
    let (tx, rx) = oneshot::channel();
    insert_ws_final(100, rx);
    assert_eq!(
        super::take_cloud_ws_final(200, CloudProvider::Soniox).await,
        None
    );
    assert!(
        super::CLOUD_WS_FINAL.lock().unwrap().contains_key(&100),
        "generation 100's receiver must survive a mismatched take"
    );
    // And generation 100 can still take its own WS final afterwards.
    let _ = tx.send(Ok("still mine".to_string()));
    assert_eq!(
        super::take_cloud_ws_final(100, CloudProvider::Soniox)
            .await
            .as_deref(),
        Some("still mine")
    );
}

#[tokio::test]
async fn ws_final_none_on_error_result() {
    let _guard = CLOUD_WS_FINAL_GUARD.lock().await;
    let (tx, rx) = oneshot::channel();
    let _ = tx.send(Err(SttError::Network));
    insert_ws_final(7, rx);
    assert_eq!(
        super::take_cloud_ws_final(7, CloudProvider::Soniox).await,
        None
    );
}

#[tokio::test]
async fn ws_final_none_on_whitespace_only_text() {
    let _guard = CLOUD_WS_FINAL_GUARD.lock().await;
    let (tx, rx) = oneshot::channel();
    let _ = tx.send(Ok("   ".to_string()));
    insert_ws_final(9, rx);
    assert_eq!(
        super::take_cloud_ws_final(9, CloudProvider::Soniox).await,
        None
    );
}

#[tokio::test]
async fn ws_final_from_another_provider_is_rejected() {
    let _guard = CLOUD_WS_FINAL_GUARD.lock().await;
    let (tx, rx) = oneshot::channel();
    let _ = tx.send(Ok("soniox text".to_string()));
    insert_ws_final(13, rx);
    assert_eq!(
        super::take_cloud_ws_final(13, CloudProvider::Deepgram).await,
        None
    );
    assert!(!super::CLOUD_WS_FINAL.lock().unwrap().contains_key(&13));
}

#[tokio::test]
async fn ws_final_none_quickly_when_sender_dropped() {
    let _guard = CLOUD_WS_FINAL_GUARD.lock().await;
    let (tx, rx) = oneshot::channel();
    insert_ws_final(11, rx);
    drop(tx);
    let start = std::time::Instant::now();
    let result = super::take_cloud_ws_final(11, CloudProvider::Soniox).await;
    let elapsed = start.elapsed();
    assert_eq!(result, None);
    // oneshot close resolves immediately — must NOT wait the full 4s timeout.
    assert!(
        elapsed < std::time::Duration::from_secs(2),
        "ws_final took {elapsed:?} on dropped sender; expected near-instant"
    );
}

#[tokio::test(start_paused = true)]
async fn handoff_timeout_rejects_late_final() {
    let _guard = CLOUD_WS_FINAL_GUARD.lock().await;
    let (tx, rx) = oneshot::channel();
    insert_ws_final(301, rx);
    let start = tokio::time::Instant::now();
    assert_eq!(take_cloud_ws_final(301, CloudProvider::Soniox).await, None);
    assert_eq!(start.elapsed(), std::time::Duration::from_secs(4));
    assert!(tx.send(Ok("late".into())).is_err());
}

#[test]
fn dropped_frames_allow_only_a_cosmetic_final_after_partial_revisions() {
    let (tx, mut rx) = oneshot::channel();
    let mut outcome = StreamOutcome {
        session_id: 17,
        revision: Arc::new(AtomicU64::new(4)),
        show_preview: true,
        final_tx: Some(tx),
    };
    let mut events = Vec::new();
    outcome.finalize_result(Ok("prefix".into()), 1, |event| events.push(event));
    assert!(matches!(
        events.as_slice(),
        [TranscriptionStreamEvent::Final {
            session_id: 17,
            revision: 5,
            ..
        }]
    ));
    assert!(matches!(rx.try_recv(), Ok(Err(SttError::Network))));
}

#[test]
fn cloud_stream_sink_without_preview_resolves_final_without_events() {
    let (tx, mut rx) = oneshot::channel();
    let mut outcome = StreamOutcome {
        session_id: 1,
        revision: Arc::new(AtomicU64::new(0)),
        show_preview: false,
        final_tx: Some(tx),
    };
    let mut events = Vec::new();
    assert_eq!(
        outcome.finalize_result(Ok("hello".to_string()), 0, |event| events.push(event)),
        Some("hello".to_string())
    );
    assert_eq!(rx.try_recv().unwrap().unwrap(), "hello");
    assert!(events.is_empty());

    let (tx, mut rx) = oneshot::channel();
    outcome.final_tx = Some(tx);
    assert_eq!(
        outcome.finalize_result(Ok("incomplete".to_string()), 1, |event| events.push(event)),
        Some("incomplete".to_string())
    );
    assert!(rx.try_recv().unwrap().is_err());
    assert!(events.is_empty());

    let (tx, mut rx) = oneshot::channel();
    outcome.final_tx = Some(tx);
    assert_eq!(
        outcome.finalize_result(Err(SttError::Network), 0, |event| events.push(event),),
        None
    );
    assert!(rx.try_recv().unwrap().is_err());
    assert!(events.is_empty());

    let (tx, mut rx) = oneshot::channel();
    outcome.final_tx = Some(tx);
    outcome.cancel(|event| events.push(event));
    assert!(matches!(
        rx.try_recv(),
        Err(oneshot::error::TryRecvError::Closed)
    ));
    assert!(events.is_empty());
}

#[test]
fn cloud_stream_sink_with_preview_keeps_final_error_cancelled_events() {
    use crate::transcription::stream::TranscriptionStreamEvent;

    let (tx, mut rx) = oneshot::channel();
    let mut outcome = StreamOutcome {
        session_id: 1,
        revision: Arc::new(AtomicU64::new(0)),
        show_preview: true,
        final_tx: Some(tx),
    };
    let mut events = Vec::new();
    outcome.finalize_result(Ok("hello".to_string()), 0, |event| events.push(event));
    assert_eq!(rx.try_recv().unwrap().unwrap(), "hello");
    assert!(matches!(events[0], TranscriptionStreamEvent::Final { .. }));

    let (tx, mut rx) = oneshot::channel();
    outcome.final_tx = Some(tx);
    outcome.finalize_result(Err(SttError::Network), 0, |event| events.push(event));
    assert!(rx.try_recv().unwrap().is_err());
    assert!(matches!(events[1], TranscriptionStreamEvent::Error { .. }));

    outcome.cancel(|event| events.push(event));
    assert!(matches!(
        events[2],
        TranscriptionStreamEvent::Cancelled { .. }
    ));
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

/// The seam and the static stream capabilities are two views of one list.
#[test]
fn openai_realtime_opt_in_is_the_only_difference_from_the_static_capabilities() {
    use crate::transcription::stream::EngineStreamCapabilities;
    for &provider in CloudProvider::ALL {
        let engine =
            crate::provider_capabilities::ProviderEngine::from_engine_str(provider.id()).unwrap();
        let streams = EngineStreamCapabilities::for_engine(engine).supports_streaming;
        assert_eq!(
            CloudProvider::realtime(provider.id(), false).is_some(),
            streams,
            "{provider:?}"
        );
        assert_eq!(
            CloudProvider::realtime(provider.id(), true).is_some(),
            streams || provider == CloudProvider::Openai,
            "{provider:?}"
        );
        assert_eq!(
            provider.can_stream(),
            CloudProvider::realtime(provider.id(), true).is_some()
        );
    }
    assert_eq!(CloudProvider::realtime("whisper", true), None);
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

#[tokio::test]
async fn openai_realtime_final_is_authoritative_only_when_clean_and_complete() {
    let _guard = CLOUD_WS_FINAL_GUARD.lock().await;
    let cases = [
        (Ok("live words".to_string()), 0, Some("live words")),
        (Ok("live words".to_string()), 1, None),
        (Ok("  ".to_string()), 0, None),
        (Err(SttError::Network), 0, None),
        (Err(SttError::Timeout), 0, None),
    ];
    for (index, (result, dropped_frames, expected)) in cases.into_iter().enumerate() {
        let generation = 901 + index as u64;
        let mut outcome = StreamOutcome {
            session_id: generation,
            revision: Arc::new(AtomicU64::new(0)),
            show_preview: false,
            final_tx: Some(register(generation, CloudProvider::Openai)),
        };
        outcome.finalize_result(result, dropped_frames, |_| {});
        assert_eq!(
            take_cloud_ws_final(generation, CloudProvider::Openai)
                .await
                .as_deref(),
            expected,
            "case {index}"
        );
    }
}
