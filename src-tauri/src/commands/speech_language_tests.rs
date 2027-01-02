use super::*;
#[test]
fn the_suggested_source_honours_the_language_and_is_the_most_accurate_ready_one() {
    let local = vec![
        (
            "parakeet".to_string(),
            "parakeet-tdt-0.6b-v3".to_string(),
            "Parakeet V3".to_string(),
            9,
        ),
        (
            "whisper".to_string(),
            "base.en".to_string(),
            "Base (English)".to_string(),
            10,
        ),
        (
            "whisper".to_string(),
            "large-v3-turbo".to_string(),
            "Large v3 Turbo".to_string(),
            8,
        ),
        (
            "whisper".to_string(),
            "large-v3".to_string(),
            "Large v3".to_string(),
            9,
        ),
    ];
    let pick = super::best_alternative("de", false, &[], &local).unwrap();
    assert_eq!(
        pick.model, "large-v3",
        "an English-only Whisper never qualifies"
    );
    let soniox = vec![(
        "soniox".to_string(),
        "Soniox v6".to_string(),
        "stt-async-v6".to_string(),
    )];
    assert_eq!(
        super::best_alternative("de", false, &soniox, &local)
            .unwrap()
            .engine,
        "soniox",
        "a cloud user is offered the most accurate source"
    );
    assert_eq!(
        super::best_alternative("de", true, &soniox, &local)
            .unwrap()
            .model,
        "large-v3",
        "an on-device user stays on the device when a ready model can"
    );
    assert_eq!(
        super::best_alternative("ja", true, &soniox, &local[1..2])
            .unwrap()
            .engine,
        "soniox",
        "and is offered the cloud only when no ready model speaks the language"
    );
    let only_cohere = vec![(
        "cohere".to_string(),
        "Cohere".to_string(),
        "cohere-transcribe-2.0".to_string(),
    )];
    assert_eq!(
        super::best_alternative("hi", false, &only_cohere, &[]),
        None,
        "Cohere has no Hindi"
    );
    let nova_2 = vec![(
        "deepgram".to_string(),
        "Deepgram".to_string(),
        "nova-2".to_string(),
    )];
    assert_eq!(
        super::best_alternative("ar", false, &nova_2, &[]),
        None,
        "Deepgram's selected model decides, and Nova 2 has no Arabic"
    );
}

#[test]
fn equally_accurate_whisper_models_always_suggest_the_same_one() {
    let tied = |first: &str, second: &str| {
        vec![
            (
                "whisper".to_string(),
                first.to_string(),
                first.to_string(),
                9,
            ),
            (
                "whisper".to_string(),
                second.to_string(),
                second.to_string(),
                9,
            ),
        ]
    };
    for local in [
        tied("large-v3", "large-v3-turbo"),
        tied("large-v3-turbo", "large-v3"),
    ] {
        assert_eq!(
            super::best_alternative("de", false, &[], &local)
                .unwrap()
                .model,
            "large-v3"
        );
    }
}

#[test]
fn a_blocked_cloud_provider_is_never_suggested() {
    let soniox = vec![(
        "soniox".to_string(),
        "Soniox".to_string(),
        "stt-async-v6".to_string(),
    )];
    assert!(best_alternative("de", false, &soniox, &[]).is_some());
    let _policy =
        crate::enterprise_policy::override_for_test(crate::enterprise_policy::EnterprisePolicy {
            local_only: true,
            ..Default::default()
        });
    assert_eq!(best_alternative("de", false, &soniox, &[]), None);
}

#[test]
fn only_downloaded_models_that_can_transcribe_the_language_are_compatible() {
    let model = |name: &str, accuracy: u8, downloaded: bool| {
        (
            "whisper".to_string(),
            name.to_string(),
            name.to_string(),
            accuracy,
            downloaded,
        )
    };
    let local = [
        model("base.en", 9, true),
        model("large-v3", 9, false),
        model("base", 5, true),
        model("large-v3-turbo", 8, true),
    ];
    assert_eq!(compatible_local("de", &local), ["large-v3-turbo", "base"]);
    assert!(compatible_local("de", &local[..2]).is_empty());
}

#[test]
fn manually_selected_cohere_2b_stays_in_local_compatible_on_8gb_mac() {
    let low_mem = crate::recognition::router::Machine::MacAppleSilicon { high_memory: false };
    let entry = |id: &str| ("parakeet".into(), id.into(), id.into(), 10, true);
    let local = vec![
        entry("cohere-transcribe-2-8bit"),
        entry("cohere-transcribe-2-full"),
        entry("cohere-transcribe-2-nano-8bit"),
    ];
    assert_eq!(
        compatible_local_for_machine("ja", &local, low_mem, "whisper", "large-v3-turbo"),
        ["cohere-transcribe-2-nano-8bit"]
    );
    assert_eq!(
        compatible_local_for_machine(
            "ja",
            &local,
            low_mem,
            "parakeet",
            "cohere-transcribe-2-8bit"
        ),
        ["cohere-transcribe-2-8bit", "cohere-transcribe-2-nano-8bit"]
    );
}

#[tokio::test]
async fn remote_language_is_not_restricted_by_the_inactive_local_model() {
    let app = tauri::test::mock_app();
    app.manage(Mutex::new(RemoteSettings::default()));
    assert_eq!(
        normalize_for_active_source(app.handle(), "whisper", "small.en", "ja").await,
        "en"
    );
    {
        let state = app.state::<Mutex<RemoteSettings>>();
        let mut settings = state.lock().await;
        let connection = settings.add_connection(
            "127.0.0.1".into(),
            47842,
            None,
            None,
            Some("large-v3".into()),
        );
        settings.set_active_connection(Some(connection.id)).unwrap();
    }
    for (engine, model) in [
        ("whisper", "small.en"),
        ("parakeet", "parakeet-tdt-0.6b-v2"),
        ("parakeet", "parakeet-tdt-0.6b-v3"),
    ] {
        assert_eq!(
            normalize_for_active_source(app.handle(), engine, model, "ja").await,
            "ja"
        );
    }
    assert_eq!(
        normalize_for_active_source(app.handle(), "whisper", "small.en", "invalid").await,
        "en",
        "remote selection must not bypass language validation"
    );
}
