use super::RecognitionAvailabilitySnapshot;
use crate::remote::settings::{ConnectionStatus, RemoteSettings};
#[test]
fn remote_availability_snapshot_reports_no_active_remote_as_unresolved() {
    let settings = RemoteSettings::default();

    let (remote_selected, remote_status, remote_last_checked, remote_available) =
        super::remote_availability_from_settings(Some(&settings));

    assert!(!remote_selected);
    assert_eq!(remote_status, ConnectionStatus::Unknown);
    assert_eq!(remote_last_checked, 0);
    assert!(!remote_available);
}

#[test]
fn remote_availability_snapshot_reports_structured_remote_state() {
    let mut settings = RemoteSettings::default();
    let conn = settings.add_connection(
        "192.168.1.10".to_string(),
        47842,
        None,
        Some("Remote".to_string()),
        None,
    );
    let conn_id = conn.id.clone();
    settings
        .set_active_connection(Some(conn_id.clone()))
        .unwrap();
    let active = settings
        .saved_connections
        .iter_mut()
        .find(|c| c.id == conn_id)
        .expect("active connection should exist");
    active.status = ConnectionStatus::Unknown;
    active.last_checked = 1_717_000_000_000;

    let (remote_selected, remote_status, remote_last_checked, remote_available) =
        super::remote_availability_from_settings(Some(&settings));

    assert!(remote_selected);
    assert_eq!(remote_status, ConnectionStatus::Unknown);
    assert_eq!(remote_last_checked, 1_717_000_000_000);
    assert!(!remote_available);
}

#[test]
fn any_available_is_true_when_authenticated_remote_is_available() {
    let snapshot = RecognitionAvailabilitySnapshot {
        tinyasr_available: false,
        whisper_available: false,
        parakeet_available: false,
        cloud_selected: false,
        cloud_ready: false,
        remote_selected: true,
        remote_status: ConnectionStatus::Online,
        remote_last_checked: 1,
        remote_available: true,
    };

    assert!(snapshot.any_available());
}

#[test]
fn any_available_is_false_when_remote_is_only_selected() {
    let snapshot = RecognitionAvailabilitySnapshot {
        tinyasr_available: false,
        whisper_available: false,
        parakeet_available: false,
        cloud_selected: false,
        cloud_ready: false,
        remote_selected: true,
        remote_status: ConnectionStatus::Unknown,
        remote_last_checked: 1,
        remote_available: false,
    };

    assert!(!snapshot.any_available());
}

#[test]
fn any_available_is_false_when_nothing_is_ready() {
    let snapshot = RecognitionAvailabilitySnapshot {
        tinyasr_available: false,
        whisper_available: false,
        parakeet_available: false,
        cloud_selected: false,
        cloud_ready: false,
        remote_selected: false,
        remote_status: ConnectionStatus::Unknown,
        remote_last_checked: 0,
        remote_available: false,
    };

    assert!(!snapshot.any_available());
}

#[test]
fn bangla_user_with_parakeet_v3_and_installed_bn_tinyasr_selects_tinyasr() {
    let bn_pack = crate::tinyasr::catalog::pack("bn").expect("bn pack in catalog");
    let parakeet = vec!["parakeet-tdt-0.6b-v3".to_string()];

    // Parakeet V3 does not cover Bangla ("bn"); the installed TinyASR `bn` pack
    // must win instead of being hijacked by language-unaware Parakeet V3.
    let selected = super::choose_auto_selected_model("bn", None, &parakeet, &[], &[bn_pack], None);
    assert_eq!(
        selected,
        Some(("tinyasr".to_string(), "tinyasr".to_string()))
    );

    // Even if Whisper `small` is also downloaded (not in `route.ready` because
    // Whisper `small` fails accuracy for Bangla), installed `bn` TinyASR wins.
    let whisper = vec!["small".to_string()];
    let selected_with_whisper =
        super::choose_auto_selected_model("bn", None, &parakeet, &whisper, &[bn_pack], None);
    assert_eq!(
        selected_with_whisper,
        Some(("tinyasr".to_string(), "tinyasr".to_string()))
    );
}

#[test]
fn bangla_user_with_no_models_installed_gets_offline_tinyasr_recommendation_not_cloud() {
    use crate::recognition::router::{
        language_download_choice, recommendation, route, Choice, Facts, Gpu, LanguageDownload,
        Machine,
    };

    let downloaded = std::collections::BTreeSet::new();
    let facts = Facts {
        machine: Machine::WindowsX64 {
            gpu: Gpu::None,
            parakeet_cpu: true,
        },
        language: "bn",
        spoken: &["bn"],
        downloaded: &downloaded,
        cloud_keys: &[],
        cloud_models: &[],
        cloud_allowed: false,
    };
    let routed = route(&facts);
    assert!(
        matches!(
            language_download_choice(&routed, "bn"),
            LanguageDownload::Model(Choice {
                engine: "tinyasr",
                model: "bn",
                ..
            })
        ),
        "expected offline TinyASR bn pack instead of Cloud, got {:?}",
        language_download_choice(&routed, "bn")
    );
    assert!(
        matches!(
            recommendation(&facts),
            Some(choice) if choice.engine == "tinyasr"
                && choice.model == "bn"
                && choice.packs == vec!["bn"]
        ),
        "expected router recommendation to pick offline TinyASR bn pack, got {:?}",
        recommendation(&facts)
    );
}

#[test]
fn installed_bn_tinyasr_pack_does_not_claim_coverage_for_ja_or_ta_in_auto_selection() {
    let bn_pack = crate::tinyasr::catalog::pack("bn").expect("bn pack in catalog");
    let parakeet = vec!["parakeet-tdt-0.6b-v3".to_string()];

    // With Parakeet V3 + only `bn` TinyASR installed, Japanese ("ja") and
    // Tamil ("ta") must NOT select `tinyasr`.
    for lang in ["ja", "ta"] {
        let with_parakeet =
            super::choose_auto_selected_model(lang, None, &parakeet, &[], &[bn_pack], None);
        assert_ne!(
            with_parakeet.as_ref().map(|(e, _)| e.as_str()),
            Some("tinyasr"),
            "installed bn pack must not claim {lang}"
        );

        let only_bn = super::choose_auto_selected_model(lang, None, &[], &[], &[bn_pack], None);
        assert_eq!(
            only_bn, None,
            "installed bn pack alone must not auto-select for {lang}"
        );
    }

    // Multi-language pack `ta-te-kn-ml` covers Tamil ("ta"), not Bangla ("bn").
    let dravidian = crate::tinyasr::catalog::pack("ta-te-kn-ml").expect("ta-te-kn-ml pack");
    assert_eq!(
        super::choose_auto_selected_model("ta", None, &parakeet, &[], &[dravidian], None),
        Some(("tinyasr".to_string(), "tinyasr".to_string()))
    );
    assert_ne!(
        super::choose_auto_selected_model("bn", None, &parakeet, &[], &[dravidian], None)
            .as_ref()
            .map(|(e, _)| e.as_str()),
        Some("tinyasr")
    );
}

#[test]
fn auto_selection_rank_prefers_active_models_over_retiring_ones() {
    use crate::model_lifecycle::ModelLifecycle;
    let status =
        |name: &str, lifecycle, recommended, accuracy| crate::parakeet::ParakeetModelStatus {
            name: name.into(),
            display_name: name.into(),
            size: 1,
            url: String::new(),
            sha256: String::new(),
            downloaded: true,
            speed_score: 9,
            accuracy_score: accuracy,
            recommended,
            engine: "parakeet".into(),
            supported_languages: Vec::new(),
            runtime: String::new(),
            update_size: None,
            lifecycle,
            successor: None,
        };
    let retiring = status(
        "parakeet-tdt-0.6b-v3",
        ModelLifecycle::LeavingSoon,
        true,
        10,
    );
    let active = status("parakeet-ultra", ModelLifecycle::Active, true, 9);
    assert_eq!(
        super::pick_best_parakeet_model(vec![retiring, active]),
        Some("parakeet-ultra".into())
    );
}

#[test]
fn ku_ky_or_installed_tinyasr_packs_are_not_hijacked_by_parakeet_english_fallback() {
    let parakeet = vec!["parakeet-tdt-0.6b-v3".to_string()];
    let whisper = vec!["large-v3-turbo".to_string()];
    let cases = [
        ("ku", crate::tinyasr::catalog::pack("ku").expect("ku pack")),
        (
            "ky",
            crate::tinyasr::catalog::pack("kk-ky").expect("kk-ky pack"),
        ),
        (
            "or",
            crate::tinyasr::catalog::pack("gu-bn-pa-si-or-as").expect("or pack"),
        ),
    ];

    for (language, pack) in cases {
        let selected =
            super::choose_auto_selected_model(language, None, &parakeet, &whisper, &[pack], None);
        assert_eq!(
            selected,
            Some(("tinyasr".to_string(), "tinyasr".to_string())),
            "Parakeet/Whisper must not hijack {language} via English fallback ahead of installed TinyASR pack {}",
            pack.id
        );
    }
}
