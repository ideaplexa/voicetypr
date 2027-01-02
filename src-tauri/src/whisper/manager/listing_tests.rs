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

fn platform_listing(os: &str, arch: &str) -> HashMap<String, ModelInfo> {
    let dir = tempfile::tempdir().unwrap();
    WhisperManager::new_for_platform(dir.path().to_path_buf(), os, arch).get_listed_models()
}

#[test]
fn apple_silicon_hides_retiring_whisper_rows_and_names_their_successors() {
    let listed = platform_listing("macos", "aarch64");
    assert_eq!(listed.keys().collect::<Vec<_>>(), vec!["large-v3-turbo"]);
    let dir = tempfile::tempdir().unwrap();
    let all = WhisperManager::new_for_platform(dir.path().to_path_buf(), "macos", "aarch64")
        .get_models_status();
    assert_eq!(all["base.en"].lifecycle, ModelLifecycle::LeavingSoon);
    assert_eq!(
        all["base.en"].successor,
        Some(crate::model_lifecycle::PARAKEET_ULTRA_SUCCESSOR)
    );
    assert_eq!(all["large-v3"].lifecycle, ModelLifecycle::LeavingSoon);
    assert_eq!(
        all["large-v3"].successor,
        Some(crate::model_lifecycle::WHISPER_TURBO_SUCCESSOR)
    );
    assert_eq!(all["small.en"].lifecycle, ModelLifecycle::Retired);
    assert_eq!(all["large-v3-turbo"].lifecycle, ModelLifecycle::Active);
}

#[test]
fn windows_keeps_base_en_and_small_en_active_and_large_v3_leaving_soon() {
    let listed = platform_listing("windows", "x86_64");
    assert!(listed.contains_key("base.en"));
    assert!(listed.contains_key("small.en"));
    assert!(listed.contains_key("small"));
    assert!(listed.contains_key("large-v3-turbo"));
    assert!(!listed.contains_key("large-v3"));
}

#[test]
fn intel_mac_keeps_base_en_and_small_en_active() {
    let listed = platform_listing("macos", "x86_64");
    assert!(listed.contains_key("base.en"));
    assert!(listed.contains_key("small.en"));
    assert!(listed.contains_key("large-v3-turbo"));
    assert!(!listed.contains_key("large-v3"));
}

#[test]
fn installed_retiring_whisper_rows_stay_listed_and_partial_files_do_not() {
    let dir = tempfile::tempdir().unwrap();
    let sizes = WhisperManager::new_for_platform(dir.path().to_path_buf(), "macos", "aarch64")
        .get_models_status();
    for name in ["base.en", "large-v3", "small.en"] {
        let file = std::fs::File::create(dir.path().join(format!("{name}.bin"))).unwrap();
        file.set_len(sizes[name].size).unwrap();
    }
    let listed = WhisperManager::new_for_platform(dir.path().to_path_buf(), "macos", "aarch64")
        .get_listed_models();
    for name in ["base.en", "large-v3", "small.en", "large-v3-turbo"] {
        assert!(listed.contains_key(name), "{name}");
    }

    let dir = tempfile::tempdir().unwrap();
    let file = std::fs::File::create(dir.path().join("large-v3.bin")).unwrap();
    file.set_len(sizes["large-v3"].size - 1).unwrap();
    let listed = WhisperManager::new_for_platform(dir.path().to_path_buf(), "macos", "aarch64")
        .get_listed_models();
    assert!(!listed.contains_key("large-v3"));
}

const Q8_FILE: &str = "large-v3-turbo-q8_0.bin";
const Q8_SIZE: u64 = 874_188_075;
const F16_FILE: &str = "large-v3-turbo.bin";
const F16_SIZE: u64 = 1_624_555_275;

/// A models folder holding sparse files of the given sizes.
fn turbo_folder(files: &[(&str, u64)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, size) in files {
        let file = std::fs::File::create(dir.path().join(name)).unwrap();
        file.set_len(*size).unwrap();
    }
    dir
}

fn manager_in(dir: &tempfile::TempDir) -> WhisperManager {
    WhisperManager::new(dir.path().to_path_buf())
}

#[test]
fn a_new_turbo_install_downloads_the_8_bit_file() {
    let dir = turbo_folder(&[]);
    let manager = manager_in(&dir);
    assert!(!manager.get_models_status()["large-v3-turbo"].downloaded);
    assert_eq!(manager.get_model_path("large-v3-turbo"), None);
    let (info, path) = manager.get_model_info("large-v3-turbo").unwrap();
    assert_eq!(
        (info.size, path),
        (Q8_SIZE, dir.path().join("large-v3-turbo-q8_0.bin"))
    );
    assert!(info.url.ends_with("/ggml-large-v3-turbo-q8_0.bin"));
}

#[test]
fn an_installed_f16_turbo_keeps_working_without_a_new_download() {
    let dir = turbo_folder(&[(F16_FILE, F16_SIZE)]);
    let manager = manager_in(&dir);
    let f16 = dir.path().join(F16_FILE);
    let listed = &manager.get_listed_models()["large-v3-turbo"];
    assert!(listed.downloaded && listed.recommended);
    assert_eq!(listed.size, F16_SIZE);
    assert_eq!(manager.get_downloaded_model_names(), ["large-v3-turbo"]);
    assert_eq!(manager.get_model_path("large-v3-turbo"), Some(f16.clone()));
    assert_eq!(manager.catalog_size(&f16), Some(F16_SIZE));
    // A download request re-checks that same file against its own checksum.
    let (info, path) = manager.get_model_info("large-v3-turbo").unwrap();
    assert_eq!((info.size, path), (F16_SIZE, f16));
    assert!(info.sha256.starts_with("1fc70f77"));
}

#[test]
fn an_installed_8_bit_turbo_resolves_to_its_own_file() {
    // The 8-bit file wins over an interrupted f16 download and over a complete
    // legacy f16 file left behind by an OS lock after the swap.
    for f16_size in [1_000, F16_SIZE] {
        let dir = turbo_folder(&[(Q8_FILE, Q8_SIZE), (F16_FILE, f16_size)]);
        let manager = manager_in(&dir);
        let q8 = dir.path().join(Q8_FILE);
        assert_eq!(manager.get_model_path("large-v3-turbo"), Some(q8.clone()));
        assert_eq!(manager.catalog_size(&q8), Some(Q8_SIZE));
    }
}

#[test]
fn deleting_turbo_removes_whichever_files_are_installed() {
    let q8_partial = "large-v3-turbo-q8_0.bin.partial";
    let f16_partial = "large-v3-turbo.bin.partial";
    for files in [
        &[(F16_FILE, F16_SIZE)][..],
        &[(Q8_FILE, Q8_SIZE)],
        &[(F16_FILE, F16_SIZE), (Q8_FILE, Q8_SIZE)],
        &[(Q8_FILE, Q8_SIZE), (f16_partial, 500), (q8_partial, 250)],
        &[(q8_partial, 250)],
    ] {
        let dir = turbo_folder(files);
        std::fs::write(dir.path().join("large-v3.bin"), b"other model").unwrap();
        let mut manager = manager_in(&dir);
        manager.delete_model_file("large-v3-turbo").unwrap();
        let left: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(left, ["large-v3.bin"]);
        assert!(!manager.get_models_status()["large-v3-turbo"].downloaded);
        // The next install is the 8-bit file, also after deleting f16.
        let (info, path) = manager.get_model_info("large-v3-turbo").unwrap();
        assert_eq!((info.size, path), (Q8_SIZE, dir.path().join(Q8_FILE)));
        assert!(manager.delete_model_file("large-v3-turbo").is_err());
    }
}

#[test]
fn an_f16_file_removed_behind_the_app_is_replaced_by_the_8_bit_download() {
    let dir = turbo_folder(&[(F16_FILE, F16_SIZE)]);
    let manager = manager_in(&dir);
    std::fs::remove_file(dir.path().join(F16_FILE)).unwrap();
    let (info, path) = manager.get_model_info("large-v3-turbo").unwrap();
    assert_eq!((info.size, path), (Q8_SIZE, dir.path().join(Q8_FILE)));
}

#[test]
fn installing_the_8_bit_turbo_clears_only_unusable_f16_leftovers() {
    let partial = "large-v3-turbo.bin.partial";
    let dir = turbo_folder(&[(F16_FILE, 1_000), (partial, 500), (Q8_FILE, Q8_SIZE)]);
    let (q8, _) = manager_in(&dir).get_model_info("large-v3-turbo").unwrap();
    turbo::remove_unusable_legacy(&q8, dir.path());
    assert!(!dir.path().join(F16_FILE).exists());
    assert!(!dir.path().join(partial).exists());
    assert!(dir.path().join(Q8_FILE).exists());

    // A complete f16 file is the user's model and is never touched.
    let dir = turbo_folder(&[(F16_FILE, F16_SIZE)]);
    turbo::remove_unusable_legacy(&q8, dir.path());
    assert!(dir.path().join(F16_FILE).exists());
}

#[test]
fn turbo_update_size_is_offered_only_for_a_legacy_f16_install() {
    let dir = turbo_folder(&[(F16_FILE, F16_SIZE)]);
    let manager = manager_in(&dir);
    assert_eq!(manager.update_size("large-v3-turbo"), Some(Q8_SIZE));
    assert_eq!(manager.get_listed_models()["large-v3-turbo"].size, F16_SIZE);

    for files in [&[(Q8_FILE, Q8_SIZE)][..], &[], &[(F16_FILE, 1_000)]] {
        let dir = turbo_folder(files);
        assert_eq!(manager_in(&dir).update_size("large-v3-turbo"), None);
    }

    // Both files: the 8-bit file already serves Turbo, so no update is offered.
    let dir = turbo_folder(&[(F16_FILE, F16_SIZE), (Q8_FILE, Q8_SIZE)]);
    assert_eq!(manager_in(&dir).update_size("large-v3-turbo"), None);
}

#[test]
fn updating_a_legacy_f16_turbo_targets_the_8_bit_file() {
    let dir = turbo_folder(&[(F16_FILE, F16_SIZE)]);
    let manager = manager_in(&dir);
    let (info, path) = manager.get_download_info("large-v3-turbo").unwrap();
    assert_eq!((info.size, path), (Q8_SIZE, dir.path().join(Q8_FILE)));
    assert!(info.url.ends_with("/ggml-large-v3-turbo-q8_0.bin"));
    assert!(info.sha256.starts_with("317eb69c"));
}

#[test]
fn retiring_the_legacy_file_lets_turbo_resolve_to_the_8_bit_file() {
    // Without the 8-bit file, the legacy file is untouched.
    let dir = turbo_folder(&[(F16_FILE, F16_SIZE)]);
    turbo::retire_legacy_after_swap(&turbo::catalog_entry(), dir.path());
    assert!(dir.path().join(F16_FILE).exists());

    // With both files, Turbo serves the 8-bit file and retiring frees f16.
    let dir = turbo_folder(&[(F16_FILE, F16_SIZE), (Q8_FILE, Q8_SIZE)]);
    let manager = manager_in(&dir);
    assert_eq!(
        manager.get_model_path("large-v3-turbo"),
        Some(dir.path().join(Q8_FILE))
    );
    assert_eq!(manager.update_size("large-v3-turbo"), None);
    turbo::retire_legacy_after_swap(&turbo::catalog_entry(), dir.path());
    assert!(!dir.path().join(F16_FILE).exists());
    let listed = &manager_in(&dir).get_listed_models()["large-v3-turbo"];
    assert!(listed.downloaded);
    assert_eq!(listed.size, Q8_SIZE);
}

fn swap_model_info(url: String, sha256: String, size: u64) -> ModelInfo {
    let mut info = turbo::catalog_entry();
    info.size = size;
    info.url = url;
    info.sha256 = sha256;
    info
}

fn swap_body() -> Vec<u8> {
    vec![7u8; 10 * 1024 * 1024]
}

#[tokio::test]
async fn swapping_to_the_8_bit_file_removes_f16_only_after_verification() {
    use sha2::{Digest, Sha256};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let body = swap_body();
    let sha256 = format!("{:x}", Sha256::digest(&body));
    let dir = turbo_folder(&[(F16_FILE, F16_SIZE)]);
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/ggml-large-v3-turbo-q8_0.bin"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(body.clone()))
        .mount(&server)
        .await;
    let model = swap_model_info(
        format!("{}/ggml-large-v3-turbo-q8_0.bin", server.uri()),
        sha256,
        body.len() as u64,
    );
    let output = dir.path().join(Q8_FILE);
    WhisperManager::download_model_file(
        &model,
        &output,
        &dir.path().to_path_buf(),
        None,
        |_, _| assert!(dir.path().join(F16_FILE).exists()),
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(&output).unwrap(), body);
    assert!(!dir.path().join(F16_FILE).exists());
    assert!(!dir.path().join("large-v3-turbo.bin.partial").exists());
}

#[tokio::test]
async fn a_failed_turbo_swap_leaves_the_f16_file_working() {
    use sha2::{Digest, Sha256};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let body = swap_body();
    let sha256 = format!("{:x}", Sha256::digest(&body));
    let dir = turbo_folder(&[(F16_FILE, F16_SIZE)]);
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/ggml-large-v3-turbo-q8_0.bin"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let model = swap_model_info(
        format!("{}/ggml-large-v3-turbo-q8_0.bin", server.uri()),
        sha256,
        body.len() as u64,
    );
    let error = WhisperManager::download_model_file(
        &model,
        &dir.path().join(Q8_FILE),
        &dir.path().to_path_buf(),
        None,
        |_, _| {},
    )
    .await
    .unwrap_err();
    assert!(!error.is_empty());
    assert_eq!(
        std::fs::metadata(dir.path().join(F16_FILE)).unwrap().len(),
        F16_SIZE
    );
    assert!(!dir.path().join(Q8_FILE).exists());
    assert!(!dir.path().join("large-v3-turbo-q8_0.bin.partial").exists());
    let manager = manager_in(&dir);
    assert!(manager.get_models_status()["large-v3-turbo"].downloaded);
    assert_eq!(
        manager.get_model_path("large-v3-turbo"),
        Some(dir.path().join(F16_FILE))
    );
}

#[tokio::test]
async fn a_cancelled_turbo_swap_leaves_the_f16_file_working() {
    use sha2::{Digest, Sha256};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let body = swap_body();
    let sha256 = format!("{:x}", Sha256::digest(&body));
    let dir = turbo_folder(&[(F16_FILE, F16_SIZE)]);
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/ggml-large-v3-turbo-q8_0.bin"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(body.clone()))
        .mount(&server)
        .await;
    let model = swap_model_info(
        format!("{}/ggml-large-v3-turbo-q8_0.bin", server.uri()),
        sha256,
        body.len() as u64,
    );
    let cancel = Arc::new(AtomicBool::new(false));
    let active: ActiveDownloads = Mutex::new(HashMap::from([(
        "large-v3-turbo".to_string(),
        Arc::clone(&cancel),
    )]));
    let error = WhisperManager::download_model_file(
        &model,
        &dir.path().join(Q8_FILE),
        &dir.path().to_path_buf(),
        Some(&active),
        |downloaded, total| {
            if downloaded == total {
                cancel.store(true, Ordering::Relaxed);
            }
        },
    )
    .await
    .unwrap_err();
    assert!(error.contains("cancelled"), "{error}");
    assert_eq!(
        std::fs::metadata(dir.path().join(F16_FILE)).unwrap().len(),
        F16_SIZE
    );
    assert!(!dir.path().join(Q8_FILE).exists());
    assert!(!dir.path().join("large-v3-turbo-q8_0.bin.partial").exists());
    let manager = manager_in(&dir);
    assert_eq!(
        manager.get_model_path("large-v3-turbo"),
        Some(dir.path().join(F16_FILE))
    );
}

#[tokio::test]
async fn an_existing_verified_8_bit_file_finishes_the_swap() {
    use sha2::{Digest, Sha256};

    let body = swap_body();
    let sha256 = format!("{:x}", Sha256::digest(&body));
    let dir = turbo_folder(&[(F16_FILE, F16_SIZE)]);
    std::fs::write(dir.path().join(Q8_FILE), &body).unwrap();
    let model = swap_model_info(
        "http://127.0.0.1:9/should-not-download.bin".to_string(),
        sha256,
        body.len() as u64,
    );
    WhisperManager::download_model_file(
        &model,
        &dir.path().join(Q8_FILE),
        &dir.path().to_path_buf(),
        None,
        |_, _| {},
    )
    .await
    .unwrap();
    assert!(dir.path().join(Q8_FILE).exists());
    assert!(!dir.path().join(F16_FILE).exists());
}
