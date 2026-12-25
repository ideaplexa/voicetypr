use super::*;

#[test]
fn soniox_v5_selection_resolves_to_v6() {
    let soniox = CloudProvider::Soniox;
    assert_eq!(
        soniox.resolve_model_id(Some("stt-async-v5")),
        "stt-async-v6"
    );
    assert_eq!(
        soniox.resolve_model_id(Some(" stt-async-v5 ")),
        "stt-async-v6"
    );
    assert_eq!(
        soniox.model_by_id("stt-async-v5"),
        soniox.model_by_id("stt-async-v6")
    );
    assert!(CloudProvider::Openai.model_by_id("stt-async-v5").is_none());
}

#[test]
fn a_saved_first_generation_cohere_model_runs_as_transcribe_2() {
    let cohere = CloudProvider::Cohere;
    assert_eq!(cohere.resolve_model_id(None), "cohere-transcribe-2.0");
    for saved in ["cohere-transcribe-03-2026", " cohere-transcribe-03-2026 "] {
        assert_eq!(
            cohere.resolve_model_id(Some(saved)),
            "cohere-transcribe-2.0"
        );
    }
    assert_eq!(
        cohere.resolve_model_id(Some("cohere-transcribe-2.0-nano")),
        "cohere-transcribe-2.0-nano",
        "Nano is a choice of its own, not an alias"
    );
    assert_eq!(
        cohere.execution_model_id("cohere-transcribe-03-2026", || "cohere-transcribe-2.0-nano"),
        "cohere-transcribe-2.0",
        "a request pinned to the old id runs Transcribe 2"
    );
    assert_eq!(
        cohere.execution_model_id(" cohere-transcribe-2.0-nano ", || "cohere-transcribe-2.0"),
        "cohere-transcribe-2.0-nano",
        "a pinned Nano runs Nano, not the saved model"
    );
    assert_eq!(
        cohere.execution_model_id("cohere", || "cohere-transcribe-2.0-nano"),
        "cohere-transcribe-2.0-nano"
    );
    assert_eq!(
        cohere.canonical_model_id("cohere-transcribe-03-2026"),
        "cohere-transcribe-2.0",
        "a pinned old id is reported as the model that ran"
    );
    assert_eq!(cohere.canonical_model_id("cohere"), "cohere");
    assert!(CloudProvider::Deepgram
        .model_by_id("cohere-transcribe-03-2026")
        .is_none());
}

#[test]
fn legacy_gemini_selection_resolves_to_transcribe_1() {
    let gemini = CloudProvider::Gemini;
    assert_eq!(gemini.resolve_model_id(None), "gemini-transcribe-1");
    assert_eq!(
        gemini.resolve_model_id(Some(" gemini-3.5-transcribe ")),
        "gemini-transcribe-1"
    );
    assert_eq!(
        gemini.canonical_model_id("gemini-3.5-transcribe"),
        "gemini-transcribe-1"
    );
    assert!(CloudProvider::Muse
        .model_by_id("gemini-3.5-transcribe")
        .is_none());
}

#[tokio::test]
async fn settings_save_moves_a_saved_cohere_model_to_transcribe_2_and_keeps_nano() {
    let dir = tempfile::tempdir().unwrap();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .build(tauri::test::mock_context(tauri::test::noop_assets()))
        .unwrap();
    for (saved, expected) in [
        ("cohere-transcribe-03-2026", "cohere-transcribe-2.0"),
        ("cohere-transcribe-2.0-nano", "cohere-transcribe-2.0-nano"),
    ] {
        let path = dir.path().join(format!("settings-{expected}"));
        let store = tauri_plugin_store::StoreBuilder::new(app.handle(), &path)
            .build()
            .unwrap();
        store.set(
            CLOUD_STT_MODELS_BY_PROVIDER_KEY,
            serde_json::json!({
                "cohere": saved,
                "soniox": "stt-async-v5",
                "gemini": "gemini-3.5-transcribe",
                "assemblyai": "universal-3-pro"
            }),
        );
        crate::commands::settings::persist_generic_settings(&store)
            .await
            .unwrap();
        let written: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(
            written[CLOUD_STT_MODELS_BY_PROVIDER_KEY],
            serde_json::json!({
                "cohere": expected,
                "soniox": "stt-async-v6",
                "gemini": "gemini-transcribe-1",
                "assemblyai": "assemblyai-stt-3-7"
            })
        );
    }
}

#[test]
fn requested_cloud_model_wins_over_the_saved_one() {
    let deepgram = CloudProvider::Deepgram;
    assert_eq!(deepgram.execution_model_id("nova-2", || "nova-3"), "nova-2");
    assert_eq!(
        deepgram.execution_model_id("deepgram", || "nova-2"),
        "nova-2"
    );
}

#[tokio::test]
async fn settings_save_migrates_soniox_even_when_another_provider_is_active() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings");
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .build(tauri::test::mock_context(tauri::test::noop_assets()))
        .unwrap();
    let store = tauri_plugin_store::StoreBuilder::new(app.handle(), &path)
        .build()
        .unwrap();
    store.set("current_model", serde_json::json!("openai"));
    store.set("current_model_engine", serde_json::json!("openai"));
    store.set(
        CLOUD_STT_MODELS_BY_PROVIDER_KEY,
        serde_json::json!({
            "soniox": "stt-async-v5", "openai": "gpt-4o-mini-transcribe", "future": "custom"
        }),
    );
    let history_path = dir.path().join("history.json");
    let history = br#"[{"model":"stt-async-v5","text":"historical"}]"#;
    std::fs::write(&history_path, history).unwrap();
    assert_eq!(
        CloudProvider::Soniox.resolve_model_id(
            stored_models_by_provider(&store)
                .get("soniox")
                .map(String::as_str)
        ),
        "stt-async-v6"
    );
    // Reading the old selection does not mutate the store.
    assert_eq!(
        store.get(CLOUD_STT_MODELS_BY_PROVIDER_KEY).unwrap()["soniox"],
        "stt-async-v5"
    );
    crate::commands::settings::persist_generic_settings(&store)
        .await
        .unwrap();
    crate::commands::settings::persist_generic_settings(&store)
        .await
        .unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(
        saved[CLOUD_STT_MODELS_BY_PROVIDER_KEY],
        serde_json::json!({
            "soniox": "stt-async-v6", "openai": "gpt-4o-mini-transcribe", "future": "custom"
        })
    );
    assert_eq!(saved["current_model"], "openai");
    assert_eq!(saved["current_model_engine"], "openai");
    assert_eq!(std::fs::read(history_path).unwrap(), history);
}

#[test]
fn from_id_round_trips_all_providers() {
    for provider in CloudProvider::ALL {
        assert_eq!(CloudProvider::from_id(provider.id()), Some(*provider));
    }
}

#[test]
fn from_id_is_case_insensitive_and_trims() {
    assert_eq!(
        CloudProvider::from_id("  Deepgram "),
        Some(CloudProvider::Deepgram)
    );
    assert_eq!(
        CloudProvider::from_id("COHERE"),
        Some(CloudProvider::Cohere)
    );
    assert_eq!(CloudProvider::from_id("whisper"), None);
    assert_eq!(CloudProvider::from_id(""), None);
}

#[test]
fn key_names_are_namespaced_and_unique() {
    let mut seen = std::collections::HashSet::new();
    for provider in CloudProvider::ALL {
        assert_eq!(
            provider.key_name(),
            format!("stt_api_key_{}", provider.id())
        );
        assert!(seen.insert(provider.key_name()), "duplicate key name");
    }
}

#[test]
fn base_origin_covers_each_provider() {
    assert_eq!(
        CloudProvider::Soniox.base_origin(),
        "https://api.soniox.com"
    );
    assert_eq!(
        CloudProvider::Openai.base_origin(),
        "https://api.openai.com"
    );
    assert_eq!(CloudProvider::Groq.base_origin(), "https://api.groq.com");
    assert_eq!(
        CloudProvider::Deepgram.base_origin(),
        "https://api.deepgram.com"
    );
    assert_eq!(
        CloudProvider::Cohere.base_origin(),
        "https://api.cohere.com"
    );
    assert_eq!(
        CloudProvider::Gemini.base_origin(),
        "https://generativelanguage.googleapis.com"
    );
    assert_eq!(CloudProvider::Muse.base_origin(), "https://api.meta.ai");
    assert_eq!(
        CloudProvider::AssemblyAi.base_origin(),
        "https://api.assemblyai.com"
    );
}

#[test]
fn catalog_first_entry_is_default_for_every_provider() {
    for provider in CloudProvider::ALL {
        let models = provider.available_models();
        assert!(!models.is_empty(), "{} catalog is empty", provider.id());
        assert_eq!(provider.default_model().id, models[0].id);
    }
}

#[test]
fn catalog_contains_only_the_curated_models() {
    assert_eq!(
        CloudProvider::Soniox
            .available_models()
            .iter()
            .map(|m| (m.id, m.display_name))
            .collect::<Vec<_>>(),
        vec![("stt-async-v6", "Soniox v6")]
    );
    assert_eq!(
        CloudProvider::Openai
            .available_models()
            .iter()
            .map(|m| (m.id, m.display_name))
            .collect::<Vec<_>>(),
        vec![("gpt-transcribe", "GPT Transcribe")]
    );
    assert_eq!(
        CloudProvider::Groq
            .available_models()
            .iter()
            .map(|m| (m.id, m.display_name))
            .collect::<Vec<_>>(),
        vec![
            ("whisper-large-v3-turbo", "Whisper Large v3 Turbo"),
            ("whisper-large-v3", "Whisper Large v3"),
        ]
    );
    assert_eq!(
        CloudProvider::Deepgram
            .available_models()
            .iter()
            .map(|m| (m.id, m.display_name))
            .collect::<Vec<_>>(),
        vec![("nova-3", "Nova 3"), ("nova-2", "Nova 2")]
    );
    assert_eq!(
        CloudProvider::Cohere
            .available_models()
            .iter()
            .map(|m| (m.id, m.display_name))
            .collect::<Vec<_>>(),
        vec![
            ("cohere-transcribe-2.0", "Cohere Transcribe 2"),
            ("cohere-transcribe-2.0-nano", "Cohere Transcribe 2 Nano"),
        ]
    );
    assert_eq!(
        CloudProvider::Gemini
            .available_models()
            .iter()
            .map(|m| (m.id, m.display_name))
            .collect::<Vec<_>>(),
        vec![("gemini-transcribe-1", "Gemini Transcribe 1")]
    );
    assert_eq!(
        CloudProvider::Muse
            .available_models()
            .iter()
            .map(|m| (m.id, m.display_name))
            .collect::<Vec<_>>(),
        vec![("muse-voice-transcribe-1.0", "Muse Voice Transcribe 1.0")]
    );
    assert_eq!(
        CloudProvider::AssemblyAi
            .available_models()
            .iter()
            .map(|m| (m.id, m.display_name))
            .collect::<Vec<_>>(),
        vec![
            ("assemblyai-stt-3-7", "AssemblyAI 3.7"),
            ("universal-2", "Universal-2"),
        ]
    );
}

#[test]
fn lookup_accepts_only_exact_catalog_ids() {
    assert_eq!(
        CloudProvider::Openai
            .model_by_id("gpt-transcribe")
            .map(|m| m.id),
        Some("gpt-transcribe")
    );
    assert_eq!(
        CloudProvider::Openai.model_by_id("gpt-4o-mini-transcribe"),
        None
    );
    assert_eq!(CloudProvider::Openai.model_by_id("GPT-transcribe"), None);
    assert_eq!(CloudProvider::Openai.model_by_id("gpt-4o-transcribe"), None);
    assert_eq!(
        CloudProvider::Groq.model_by_id("whisper-large-v3"),
        Some(&GROQ_MODELS[1])
    );
    assert_eq!(
        CloudProvider::Deepgram.model_by_id("nova-2").map(|m| m.id),
        Some("nova-2")
    );
    assert_eq!(CloudProvider::Deepgram.model_by_id("nova-3-general"), None);
    assert_eq!(
        CloudProvider::Gemini.model_by_id("gemini-3.5-transcribe"),
        Some(&GEMINI_MODELS[0])
    );
    assert_eq!(
        CloudProvider::Muse
            .model_by_id("muse-voice-transcribe-1.0")
            .map(|m| m.id),
        Some("muse-voice-transcribe-1.0")
    );
    assert_eq!(
        CloudProvider::AssemblyAi
            .model_by_id("universal-2")
            .map(|m| m.id),
        Some("universal-2")
    );
    assert_eq!(
        CloudProvider::AssemblyAi
            .model_by_id("universal-3-pro")
            .map(|m| m.id),
        Some("assemblyai-stt-3-7"),
        "the retired REST model resolves to its 3.7 successor"
    );
    assert_eq!(CloudProvider::AssemblyAi.model_by_id("universal-3"), None);
}

#[test]
fn resolve_falls_back_to_first_entry_for_missing_or_invalid() {
    let openai = CloudProvider::Openai;
    assert_eq!(openai.resolve_model_id(None), "gpt-transcribe");
    assert_eq!(openai.resolve_model_id(Some("")), "gpt-transcribe");
    assert_eq!(openai.resolve_model_id(Some("   ")), "gpt-transcribe");
    assert_eq!(
        openai.resolve_model_id(Some("gpt-4o-transcribe")),
        "gpt-transcribe"
    );
    assert_eq!(
        openai.resolve_model_id(Some("gpt-4o-mini-transcribe")),
        "gpt-transcribe"
    );
    assert_eq!(
        openai.resolve_model_id(Some("  gpt-4o-mini-transcribe  ")),
        "gpt-transcribe"
    );
    assert_eq!(
        CloudProvider::Groq.resolve_model_id(Some("whisper-large-v3")),
        "whisper-large-v3"
    );
    assert_eq!(
        CloudProvider::Deepgram.resolve_model_id(Some("nova-1")),
        "nova-3"
    );
}

#[test]
fn http_request_timeout_never_preempts_executor_budget() {
    let max_budget = crate::commands::audio::transcription_watchdog_budget(Some(u64::MAX));
    assert!(
        common::REQUEST_TIMEOUT >= max_budget,
        "HTTP request timeout ({:?}) must be >= the max executor budget ({max_budget:?})",
        common::REQUEST_TIMEOUT
    );
}

#[test]
fn openai_vocab_compilation_separates_gpt_transcribe_keywords_from_prompt() {
    let settings = crate::writing::WritingSettings {
        custom_words: vec![crate::writing::CustomWord {
            phrase: "Voicetypr".to_string(),
            spoken_form: Some("voice typer".to_string()),
            language: Some("en".to_string()),
            enabled: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    let (prompt, keywords) =
        adapters::compile_openai_vocab("gpt-transcribe", &settings, Some("en"));
    assert!(prompt.is_none());
    assert_eq!(keywords, vec!["Voicetypr", "voice typer"]);

    let (prompt, keywords) = adapters::compile_openai_vocab("whisper-1", &settings, Some("en"));
    assert!(keywords.is_empty());
    assert!(prompt
        .as_deref()
        .is_some_and(|p| p.starts_with(crate::writing::WHISPER_STYLE_HINT)));
}

#[test]
fn whisper_style_hint_budget_matches_cloud_prompt_max_bytes() {
    use crate::writing::{with_whisper_style_hint, WHISPER_STYLE_HINT};
    let budget = common::TRANSCRIPTION_PROMPT_MAX_BYTES;
    assert!(with_whisper_style_hint(
        Some("x".repeat(budget - WHISPER_STYLE_HINT.len() - 1)),
        Some("en"),
        budget,
    )
    .as_deref()
    .is_some_and(|p| p.starts_with(WHISPER_STYLE_HINT)));
    assert!(!with_whisper_style_hint(
        Some("x".repeat(budget - WHISPER_STYLE_HINT.len())),
        Some("en"),
        budget,
    )
    .as_deref()
    .is_some_and(|p| p.starts_with(WHISPER_STYLE_HINT)));
}

#[test]
fn soniox_words_group_into_speaker_lines_and_rt_folders_satisfy_stream_gate() {
    use crate::transcription::stream::StreamSessionGate;
    let words = vec![
        crate::transcription::TranscriptionWord {
            text: "Hello".into(),
            start_ms: Some(0),
            end_ms: Some(20),
            speaker_id: Some("Speaker 1".into()),
            confidence: None,
        },
        crate::transcription::TranscriptionWord {
            text: " fellow".into(),
            start_ms: Some(10),
            end_ms: Some(20),
            speaker_id: Some("Speaker 1".into()),
            confidence: None,
        },
        crate::transcription::TranscriptionWord {
            text: "Bye.".into(),
            start_ms: Some(20),
            end_ms: Some(40),
            speaker_id: Some("Speaker 2".into()),
            confidence: None,
        },
    ];
    assert_eq!(
        crate::commands::audio::group_words_into_speaker_text(&words),
        "Speaker 1: Hello fellow\n\nSpeaker 2: Bye."
    );
    assert!(StreamSessionGate::assert_committed_monotonic(
        "Hello",
        "Hello world"
    ));
}

#[tokio::test]
async fn muse_app_adapter_checks_submission_before_normalizing_audio() {
    // A refused submission guard must fail with SourceChanged before touching
    // file_jobs::normalize (even when audio_path does not exist).
    let err = common::guard_submissions(
        || false,
        adapters::muse_transcribe_typed_at(
            None,
            "k",
            std::path::Path::new("/nonexistent-muse-guard-test.mp3"),
            Some("en"),
            None,
        ),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, common::SttError::SourceChanged));
}

#[tokio::test]
async fn muse_app_adapter_normalizes_audio_and_sends_scoped_keywords() {
    use futures_util::{SinkExt, StreamExt};
    use serde_json::json;
    use tokio_tungstenite::tungstenite::{
        http::header::AUTHORIZATION, protocol::frame::coding::CloseCode, Message,
    };

    const KEY: &str = "muse-adapter-test-secret";
    let audio = tempfile::Builder::new().suffix(".wav").tempfile().unwrap();
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 8_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(audio.path(), spec).unwrap();
    for sample in 0..800i16 {
        writer.write_sample(sample).unwrap();
    }
    writer.finalize().unwrap();
    assert!(!muse::is_muse_wav(audio.path()));

    let settings = crate::writing::WritingSettings {
        custom_words: vec![
            crate::writing::CustomWord {
                phrase: "Voicetypr".into(),
                enabled: true,
                ..Default::default()
            },
            crate::writing::CustomWord {
                phrase: "Hidden".into(),
                enabled: false,
                ..Default::default()
            },
            crate::writing::CustomWord {
                phrase: "French Only".into(),
                language: Some("fr".into()),
                enabled: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("ws://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_hdr_async(
            stream,
            |req: &tokio_tungstenite::tungstenite::handshake::server::Request, resp| {
                assert_eq!(
                    req.headers().get(AUTHORIZATION).unwrap().to_str().unwrap(),
                    format!("Bearer {KEY}")
                );
                Ok(resp)
            },
        )
        .await
        .unwrap();
        let handshake: serde_json::Value = match socket.next().await.unwrap().unwrap() {
            Message::Text(text) => serde_json::from_str(&text).unwrap(),
            other => panic!("expected text handshake, got {other:?}"),
        };
        assert_eq!(
            handshake,
            json!({
                "authorization": {"accessToken": format!("Bearer {KEY}")},
                "audioEncoding": "PCM_16KHZ",
                "model": muse::MODEL,
                "mode": "ENDPOINTING",
                "languageBias": ["English"],
                "keywords": ["Voicetypr"]
            })
        );
        socket
            .send(Message::Text(
                json!({"sessionId":"mock"}).to_string().into(),
            ))
            .await
            .unwrap();
        let mut binary_frames = 0usize;
        let end: serde_json::Value = loop {
            match socket.next().await.unwrap().unwrap() {
                Message::Binary(bytes) if !bytes.is_empty() => binary_frames += 1,
                Message::Text(text) => break serde_json::from_str(&text).unwrap(),
                other => panic!("expected audio or endStream, got {other:?}"),
            }
        };
        assert!(binary_frames >= 1);
        assert_eq!(end, json!({"type":"endStream"}));
        socket
            .send(Message::Text(
                json!({"type":"speechComplete","turnId":1,"transcript":"hello"})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
        let _ = socket
            .close(Some(tokio_tungstenite::tungstenite::protocol::CloseFrame {
                code: CloseCode::Normal,
                reason: "done".into(),
            }))
            .await;
    });

    let transcript = adapters::muse_transcribe_typed_at(
        Some(&endpoint),
        KEY,
        audio.path(),
        Some("en"),
        Some(&settings),
    )
    .await
    .unwrap();
    assert_eq!(transcript.text, "hello");
    assert!(!transcript.whisper_style_hint_sent);
    server.await.unwrap();
}

#[test]
fn rest_polling_budget_covers_the_full_executor_budget() {
    let max_budget = crate::transcription::engines::transcription_watchdog_budget(Some(u64::MAX));
    assert!(
        assemblyai::POLL_TIMEOUT >= max_budget,
        "polling budget ({:?}) must cover the executor ceiling ({max_budget:?})",
        assemblyai::POLL_TIMEOUT
    );
    assert!(assemblyai::POLL_TIMEOUT.as_secs() >= 180);
}
