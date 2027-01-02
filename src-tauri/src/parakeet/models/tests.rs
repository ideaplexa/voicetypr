use super::{
    catalog_for_platform, catalog_with_cpu, windows_onnx_catalog, ParakeetModelKind,
    AVAILABLE_MODELS,
};

#[test]
fn apple_silicon_lists_only_active_parakeet_rows_for_new_users() {
    use crate::model_lifecycle::ModelLifecycle;
    let models = catalog_for_platform("macos", "aarch64");
    let fresh: Vec<_> = models
        .iter()
        .filter(|m| m.lifecycle.listed(false))
        .map(|m| m.id)
        .collect();
    assert_eq!(
        fresh,
        [
            "parakeet-ultra",
            "cohere-transcribe-2-nano-8bit",
            "cohere-transcribe-2-8bit"
        ]
    );
    for (id, lifecycle) in [
        ("parakeet-tdt-0.6b-v3", ModelLifecycle::LeavingSoon),
        ("parakeet-unified-640ms", ModelLifecycle::LeavingSoon),
        ("nemotron-multilingual-1120ms", ModelLifecycle::LeavingSoon),
        ("parakeet-tdt-0.6b-v2", ModelLifecycle::Retired),
        ("cohere-transcribe-2-nano-full", ModelLifecycle::Retired),
        ("cohere-transcribe-2-full", ModelLifecycle::Retired),
    ] {
        let model = models.iter().find(|m| m.id == id).expect(id);
        assert_eq!(model.lifecycle, lifecycle, "{id}");
        assert!(!model.lifecycle.listed(false), "{id}");
        assert!(model.lifecycle.listed(true), "{id}");
        if lifecycle == ModelLifecycle::LeavingSoon {
            assert_eq!(
                model.successor.map(|successor| successor.model),
                Some("parakeet-ultra"),
                "{id}"
            );
        }
    }
    assert!(models.iter().all(|m| m.lifecycle.listed(true)));

    let fresh_cohere_rows: Vec<_> = models
        .iter()
        .filter(|m| m.kind.is_cohere() && m.lifecycle.listed(false))
        .map(|m| m.id)
        .collect();
    assert_eq!(
        fresh_cohere_rows,
        ["cohere-transcribe-2-nano-8bit", "cohere-transcribe-2-8bit"]
    );
}

#[test]
fn windows_keeps_parakeet_v3_active_until_ultra_is_measured() {
    use crate::model_lifecycle::ModelLifecycle;
    let models = catalog_with_cpu("windows", "x86_64", || Ok(()));
    let v3 = models
        .iter()
        .find(|model| model.id == "parakeet-tdt-0.6b-v3")
        .expect("Windows Parakeet V3");
    assert_eq!(v3.lifecycle, ModelLifecycle::Active);
    assert_eq!(v3.successor, None);
    let ultra = models
        .iter()
        .find(|model| model.id == "parakeet-ultra")
        .expect("Windows Parakeet Ultra");
    assert_eq!(ultra.lifecycle, ModelLifecycle::Active);
}

#[test]
fn windows_lists_ultra_only_once_it_is_published() {
    let ids = |published: fn(&str) -> bool| {
        windows_onnx_catalog(published)
            .iter()
            .map(|model| model.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(|id| id != "parakeet-ultra"), ["parakeet-tdt-0.6b-v3"]);
    assert_eq!(ids(|_| true), ["parakeet-tdt-0.6b-v3", "parakeet-ultra"]);
    let ultra = windows_onnx_catalog(|_| true)[1];
    assert_eq!(ultra.display_name, "Parakeet Ultra");
    assert_eq!(
        ultra.description,
        "Parakeet V3 retrained by Moondream for higher accuracy"
    );
    assert_eq!(ultra.languages.len(), 25);
    assert!(ultra.recommended);
    assert_eq!(ultra.estimated_size, 948_100_405);
    assert!(ultra.files.is_empty());
}

#[test]
fn windows_catalog_lists_v3_at_its_download_size_and_ultra_once_published() {
    use super::super::onnx::download::{ULTRA, V3};
    let models = catalog_with_cpu("windows", "x86_64", || Ok(()));
    assert_eq!(models[0].id, "parakeet-tdt-0.6b-v3");
    assert_eq!(models[0].kind, ParakeetModelKind::TdtV3);
    assert_eq!(models[0].languages.len(), 25);
    assert!(models[0].recommended);
    assert!(models[0].files.is_empty());
    assert_eq!(V3.size(), 948_100_165);
    assert_eq!(models[0].estimated_size, V3.size());
    assert_eq!(
        models[0].repo_id,
        "ideaplexa/parakeet-tdt-0.6b-v3-onnx-u8-voicetypr"
    );
    assert!(ULTRA.is_available());
    assert_eq!(models.len(), 2);
    assert_eq!(models[1].id, "parakeet-ultra");
    assert!(models[1].recommended);
    assert_eq!(
        models[1].repo_id,
        "ideaplexa/parakeet-ultra-onnx-u8-voicetypr"
    );
    assert!(catalog_for_platform("windows", "aarch64").is_empty());
    assert!(catalog_for_platform("linux", "x86_64").is_empty());
    assert_eq!(
        catalog_for_platform("macos", "aarch64").len(),
        AVAILABLE_MODELS.len()
    );
}

#[test]
fn windows_catalog_and_saved_selection_exclude_cpu_ineligible_models() {
    let denied = catalog_with_cpu("windows", "x86_64", || {
        Err(crate::onnx_runtime::CPU_UNSUPPORTED)
    });
    assert!(denied.is_empty());
    assert!(!denied.iter().any(|m| m.id == "parakeet-tdt-0.6b-v3"));
    // Verify the production entry point uses the existing detector too.
    crate::onnx_runtime::without_cpu(|| {
        assert!(catalog_for_platform("windows", "x86_64").is_empty());
    });
}

#[test]
fn mac_catalog_does_not_use_windows_cpu_admission() {
    assert_eq!(
        catalog_with_cpu("macos", "aarch64", || panic!("Windows-only CPU check")).len(),
        AVAILABLE_MODELS.len()
    );
}

#[test]
fn recommended_rows_follow_the_2026_12_27_bake_off() {
    for (id, recommended) in [
        ("parakeet-ultra", true),
        ("parakeet-tdt-0.6b-v3", true),
        ("cohere-transcribe-2-nano-8bit", true),
        ("parakeet-tdt-0.6b-v2", false),
        ("parakeet-unified-640ms", false),
        ("nemotron-multilingual-1120ms", false),
        ("cohere-transcribe-2-nano-full", false),
        ("cohere-transcribe-2-8bit", false),
        ("cohere-transcribe-2-full", false),
    ] {
        let model = AVAILABLE_MODELS
            .iter()
            .find(|model| model.id == id)
            .expect(id);
        assert_eq!(model.recommended, recommended, "{id}");
    }
}

#[test]
fn cohere_rows_match_the_sidecar_folders_and_only_nano_8bit_is_recommended() {
    for (id, folder) in [
        (
            "cohere-transcribe-2-nano-8bit",
            "voicetypr/cohere-transcribe-2.0-nano/q8",
        ),
        (
            "cohere-transcribe-2-nano-full",
            "voicetypr/cohere-transcribe-2.0-nano/f16",
        ),
        (
            "cohere-transcribe-2-8bit",
            "voicetypr/cohere-transcribe-2.0/q8",
        ),
        (
            "cohere-transcribe-2-full",
            "voicetypr/cohere-transcribe-2.0/f16",
        ),
    ] {
        let model = AVAILABLE_MODELS
            .iter()
            .find(|model| model.id == id)
            .expect(id);
        assert_eq!(model.cache_subdir, folder);
        assert_eq!(model.recommended, id == "cohere-transcribe-2-nano-8bit");
        assert!(model.kind.is_cohere());
        let nano = model.kind.is_cohere_nano();
        assert_eq!(model.kind.has_streaming_decode(), nano);
        assert_eq!(super::model_supports_live_preview(model.id), nano);
        // Even though Nano can feed the desktop preview, LAN streaming keeps its
        // committed-prefix/full-duplex contract and must not advertise Cohere.
        assert!(!super::model_streams(model.id));
        assert_eq!(model.languages.len(), 14);

        let pin = model.pin.expect("Cohere rows carry an exact pin");
        let pin_top_levels = pin
            .files
            .iter()
            .map(|file| file.filename.split('/').next().expect("pinned filename"))
            .collect::<std::collections::BTreeSet<_>>();
        let catalog_files = model
            .files
            .iter()
            .map(|file| file.filename)
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(catalog_files, pin_top_levels, "{} catalog files", model.id);
    }

    let full_8bit = AVAILABLE_MODELS
        .iter()
        .find(|model| model.id == "cohere-transcribe-2-8bit")
        .expect("Cohere 8-bit full model");
    assert_eq!(
        full_8bit.repo_id,
        "ideaplexa/cohere-transcribe-2.0-coreml-voicetypr"
    );
    assert_eq!(
        full_8bit.description,
        "Cohere's full 2B multilingual model, 8-bit, no live preview"
    );
    assert_eq!(full_8bit.speed_score, 6);
    assert_eq!(full_8bit.accuracy_score, 10);
    assert_eq!(full_8bit.estimated_size, 2_262_420_058);
    assert!(!full_8bit.apple_silicon_only);

    let full = AVAILABLE_MODELS
        .iter()
        .find(|model| model.id == "cohere-transcribe-2-full")
        .expect("Cohere full model");
    assert_eq!(full.repo_id, "FluidInference/cohere-transcribe-2.0-coreml");
    assert_eq!(
        full.description,
        "Cohere's full 2B multilingual model, full precision (FP16), no live preview"
    );
    assert_eq!(full.speed_score, 5);
    assert_eq!(full.accuracy_score, 10);
    assert_eq!(full.estimated_size, 4_255_175_806);
    assert!(!full.apple_silicon_only);

    for (id, description) in [
        (
            "cohere-transcribe-2-nano-8bit",
            "Cohere's compact multilingual model, 8-bit, tentative live preview",
        ),
        (
            "cohere-transcribe-2-nano-full",
            "Cohere's compact multilingual model, full precision, tentative live preview",
        ),
    ] {
        let nano = AVAILABLE_MODELS
            .iter()
            .find(|model| model.id == id)
            .expect(id);
        assert_eq!(nano.description, description);
    }
}

#[test]
fn native_streaming_models_are_in_the_catalog() {
    let unified = AVAILABLE_MODELS
        .iter()
        .find(|model| model.id == "parakeet-unified-640ms")
        .expect("Unified model");
    assert_eq!(unified.kind, ParakeetModelKind::UnifiedEnglish640);
    assert_eq!(unified.languages, &["en"]);

    let multilingual = AVAILABLE_MODELS
        .iter()
        .find(|model| model.id == "nemotron-multilingual-1120ms")
        .expect("Nemotron multilingual model");
    assert_eq!(
        multilingual.kind,
        ParakeetModelKind::NemotronMultilingual1120
    );
    assert_eq!(multilingual.languages.first(), Some(&"en"));
    assert_eq!(multilingual.languages.len(), 28);
    assert!(multilingual.languages.contains(&"ja"));
    assert!(multilingual.languages.contains(&"vi"));
    assert!(multilingual.languages.contains(&"no"));
    for undocumented in ["af", "he", "th", "nn", "sw"] {
        assert!(!multilingual.languages.contains(&undocumented));
    }
}

#[test]
fn missing_legacy_cohere_install_keeps_its_label() {
    assert_eq!(
        super::display_label("cohere-transcribe-2-full"),
        "Cohere Transcribe 2 (full)"
    );
    assert_eq!(super::display_label("unknown"), "unknown");
}
