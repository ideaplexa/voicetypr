use super::*;

#[test]
fn catalog_size_names_only_a_catalog_model_in_the_models_folder() {
    let dir = tempfile::tempdir().unwrap();
    let manager = WhisperManager::new_for_test(dir.path().to_path_buf());
    assert_eq!(
        manager.catalog_size(&dir.path().join("large-v3.bin")),
        Some(2048)
    );
    for other in [
        dir.path().join("custom.bin"),
        dir.path().join("elsewhere").join("large-v3.bin"),
        dir.path().join("large-v3.gguf"),
    ] {
        assert_eq!(manager.catalog_size(&other), None);
    }
}

#[test]
fn moi_1533_t1_small_catalog_is_pinned_and_windows_x64_only() {
    let dir = tempfile::tempdir().unwrap();
    let catalog = |os, arch| {
        WhisperManager::new_for_platform(dir.path().to_path_buf(), os, arch).get_models_status()
    };
    let windows = catalog("windows", "x86_64");
    let small = windows.get("small").expect("Windows x64 offers Small");
    assert_eq!(small.size, 487_601_967);
    assert_eq!(
        small.sha256,
        "1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b"
    );
    assert_eq!(
        small.url,
        "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-small.bin"
    );
    for (os, arch) in [
        ("macos", "aarch64"),
        ("macos", "x86_64"),
        ("windows", "aarch64"),
    ] {
        assert!(!catalog(os, arch).contains_key("small"), "{os} {arch}");
    }
}

#[test]
fn macos_hides_small_en_unless_downloaded() {
    assert!(!is_model_listed("small.en", false, true));
    assert!(is_model_listed("small.en", true, true));
    assert!(is_model_listed("base.en", false, true));
}

#[test]
fn windows_always_lists_small_en() {
    assert!(is_model_listed("small.en", false, false));
    assert!(is_model_listed("small.en", true, false));
}

#[test]
fn listed_models_follow_platform_for_undownloaded_small_en() {
    let dir = tempfile::tempdir().unwrap();
    let manager = WhisperManager::new(dir.path().to_path_buf());
    let listed = manager.get_listed_models();
    assert_eq!(listed.contains_key("small.en"), !cfg!(target_os = "macos"));
    assert!(manager.get_models_status().contains_key("small.en"));
}
