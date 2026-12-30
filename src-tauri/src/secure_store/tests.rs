use super::*;
use std::fs;
use tauri::plugin::{Plugin, TauriPlugin};
use tauri::test::{mock_builder, mock_context, noop_assets, MockRuntime};
use tauri_plugin_store::StoreExt;
use tempfile::TempDir;

pub(super) fn mock_store_app(dir: &TempDir) -> (tauri::App<MockRuntime>, TauriPlugin<MockRuntime>) {
    mock_store_app_at(dir.path())
}

fn mock_store_app_at(dir: &std::path::Path) -> (tauri::App<MockRuntime>, TauriPlugin<MockRuntime>) {
    let mut context = mock_context(noop_assets());
    // The path resolver joins the identifier to the platform data directory.
    // An absolute temporary identifier isolates each test without changing
    // process-wide environment variables or touching the user's app data.
    context.config_mut().identifier = dir.to_str().unwrap().to_string();
    let app = mock_builder().build(context).unwrap();
    let mut plugin = tauri_plugin_store::Builder::default().build();
    plugin
        .initialize(app.handle(), serde_json::Value::Null)
        .unwrap();
    assert_eq!(
        resolve_store_path(app.handle(), SECURE_STORE_FILE).unwrap(),
        dir.join(SECURE_STORE_FILE)
    );
    (app, plugin)
}

#[test]
fn sharing_identity_survives_reopening_secure_store() {
    initialize_encryption_key().unwrap();
    let dir = TempDir::new().unwrap();
    let open = || {
        let (app, _plugin) = mock_store_app(&dir);
        crate::tls::sharing::identity(Some(app.handle())).unwrap().1
    };
    assert_eq!(open(), open());
}

#[test]
fn compare_and_set_restores_a_value_only_while_it_is_still_the_expected_one() {
    initialize_encryption_key().unwrap();
    let dir = TempDir::new().unwrap();
    let (app, _plugin) = mock_store_app(&dir);
    let app = app.handle();

    secure_set(app, "password", "mine").unwrap();
    assert!(secure_compare_and_set(app, "password", Some("mine"), Some("before")).unwrap());
    assert_eq!(
        secure_get(app, "password").unwrap().as_deref(),
        Some("before")
    );

    secure_set(app, "password", "mine").unwrap();
    secure_set(app, "password", "newer").unwrap();
    assert!(!secure_compare_and_set(app, "password", Some("mine"), Some("before")).unwrap());
    assert_eq!(
        secure_get(app, "password").unwrap().as_deref(),
        Some("newer")
    );

    secure_delete(app, "password").unwrap();
    assert!(!secure_compare_and_set(app, "password", Some("mine"), Some("before")).unwrap());
    assert_eq!(secure_get(app, "password").unwrap(), None);

    assert!(secure_compare_and_set(app, "password", None, Some("before")).unwrap());
    assert!(secure_compare_and_set(app, "password", Some("before"), None).unwrap());
    assert_eq!(secure_get(app, "password").unwrap(), None);
}

#[test]
fn malformed_store_rejects_access_without_registration_or_exit_overwrite() {
    initialize_encryption_key().unwrap();
    for bytes in [b"{ not valid json".as_slice(), b"null", b"[]"] {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join(SECURE_STORE_FILE);
        fs::write(&path, bytes).unwrap();
        let (app, mut plugin) = mock_store_app(&dir);

        for result in [
            secure_get(app.handle(), "license").map(|_| ()),
            secure_set(app.handle(), "unrelated_api_key", "replacement"),
            secure_delete(app.handle(), "unrelated_api_key"),
            secure_set(app.handle(), "license", "replacement"),
            secure_delete(app.handle(), "license"),
        ] {
            assert!(result.unwrap_err().starts_with("Secure store"));
            assert!(app.get_store(SECURE_STORE_FILE).is_none());
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }

        // Exercise the plugin's actual exit callback, which saves every
        // registered store, even stores that have not been mutated.
        plugin.on_event(app.handle(), &tauri::RunEvent::Exit);
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
}

#[test]
fn unreadable_entry_survives_other_writes_and_allows_explicit_replacement() {
    initialize_encryption_key().unwrap();
    let dir = TempDir::new().unwrap();
    let unreadable = tamper_ciphertext(&encrypt_value("license", "old-license").unwrap());
    let path = write_store_file(&dir, &serde_json::json!({"license": unreadable}));
    let (app, mut plugin) = mock_store_app(&dir);

    assert!(secure_get(app.handle(), "license")
        .unwrap_err()
        .contains("Decryption failed"));
    secure_set(app.handle(), "api_key", "secret").unwrap();
    secure_delete(app.handle(), "api_key").unwrap();
    plugin.on_event(app.handle(), &tauri::RunEvent::Exit);
    let disk = read_store_file(&path).unwrap().unwrap();
    assert_eq!(disk.get("license").unwrap(), &unreadable);
    assert!(secure_get(app.handle(), "license").is_err());

    secure_set(app.handle(), "license", "recovered-license").unwrap();
    assert_eq!(
        secure_get(app.handle(), "license").unwrap().as_deref(),
        Some("recovered-license")
    );
    plugin.on_event(app.handle(), &tauri::RunEvent::Exit);
    let disk = read_store_file(&path).unwrap().unwrap();
    assert_eq!(
        decrypt_raw_entry("license", disk.get("license"))
            .unwrap()
            .as_deref(),
        Some("recovered-license")
    );

    // A same-process readback alone can hide persistence bugs. A new app
    // must read the replacement from disk, not the old in-memory cache.
    drop(plugin);
    drop(app);
    let (restarted, _plugin) = mock_store_app(&dir);
    assert_eq!(
        secure_get(restarted.handle(), "license")
            .unwrap()
            .as_deref(),
        Some("recovered-license")
    );
}

// Two mock apps on one data folder stand in for the app and a CLI run:
// each has its own plugin and stores, as two processes do.

#[test]
fn a_key_one_process_saved_survives_the_other_processes_later_writes_and_exit() {
    initialize_encryption_key().unwrap();
    let dir = TempDir::new().unwrap();
    let (gui, _gui_plugin) = mock_store_app(&dir);
    let (cli, mut cli_plugin) = mock_store_app(&dir);
    secure_set(cli.handle(), "trial_clock_latest", "1").unwrap();

    secure_set(gui.handle(), "license", "VT-NEW").unwrap();
    secure_set(cli.handle(), "trial_clock_latest", "2").unwrap();
    cli_plugin.on_event(cli.handle(), &tauri::RunEvent::Exit);

    assert_eq!(
        secure_get(gui.handle(), "license").unwrap().as_deref(),
        Some("VT-NEW")
    );
    assert_eq!(
        secure_get(cli.handle(), "license").unwrap().as_deref(),
        Some("VT-NEW")
    );
    assert_eq!(
        secure_get(gui.handle(), "trial_clock_latest")
            .unwrap()
            .as_deref(),
        Some("2")
    );
}

#[test]
fn a_key_one_process_removed_is_gone_for_the_other_and_never_put_back() {
    initialize_encryption_key().unwrap();
    let dir = TempDir::new().unwrap();
    let (gui, mut gui_plugin) = mock_store_app(&dir);
    let (cli, _cli_plugin) = mock_store_app(&dir);
    secure_set(gui.handle(), "license", "VT-OLD").unwrap();
    secure_set(gui.handle(), "openai_api_key", "sk-1").unwrap();

    secure_delete(cli.handle(), "license").unwrap();

    assert_eq!(secure_get(gui.handle(), "license").unwrap(), None);
    secure_set(gui.handle(), "openai_api_key", "sk-2").unwrap();
    gui_plugin.on_event(gui.handle(), &tauri::RunEvent::Exit);
    let file = read_store_file(&dir.path().join(SECURE_STORE_FILE))
        .unwrap()
        .unwrap();
    assert!(!file.contains_key("license"));
    assert_eq!(
        secure_get(cli.handle(), "openai_api_key")
            .unwrap()
            .as_deref(),
        Some("sk-2")
    );
}

// A real second process: this test binary run again for one test, which
// does its part when these variables name a folder and a role.
const CHILD_DIR: &str = "VOICETYPR_SECURE_STORE_CHILD_DIR";
const CHILD_ROLE: &str = "VOICETYPR_SECURE_STORE_CHILD_ROLE";
const CHILD_CLOCK: &str = "VOICETYPR_SECURE_STORE_CHILD_CLOCK";

fn spawn_child(dir: &std::path::Path, role: &str) -> std::process::Child {
    std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "secure_store::tests::second_process",
            "--exact",
            "--test-threads=1",
        ])
        .env(CHILD_DIR, dir)
        .env(CHILD_ROLE, role)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap()
}

fn wait_for(path: &std::path::Path) {
    let started = std::time::Instant::now();
    while !path.exists() {
        assert!(started.elapsed() < std::time::Duration::from_secs(30));
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn second_process() {
    let (Ok(dir), Ok(role)) = (std::env::var(CHILD_DIR), std::env::var(CHILD_ROLE)) else {
        return;
    };
    initialize_encryption_key().unwrap();
    let dir = std::path::PathBuf::from(dir);
    let (app, _plugin) = mock_store_app_at(&dir);
    match role.as_str() {
        "write" => {
            fs::write(dir.join("ready"), b"").unwrap();
            wait_for(&dir.join("go"));
            for i in 0..20 {
                secure_set(app.handle(), &format!("cli_{i}"), "v").unwrap();
            }
        }
        "count" => {
            fs::write(dir.join("ready"), b"").unwrap();
            wait_for(&dir.join("go"));
            for _ in 0..20 {
                secure_update_checked(app.handle(), "count", |n| {
                    Some((n.map_or(0, |n| n.parse::<u32>().unwrap()) + 1).to_string())
                })
                .unwrap();
            }
        }
        "clock" => {
            let saved: i64 = std::env::var(CHILD_CLOCK).unwrap().parse().unwrap();
            crate::license::trial_clock::observe_at(app.handle(), saved);
        }
        "clock-recovers" => {
            let path = dir.join(SECURE_STORE_FILE);
            let aside = dir.join("aside");
            fs::rename(&path, &aside).unwrap();
            fs::create_dir(&path).unwrap();
            crate::license::trial_clock::observe(app.handle());
            assert!(crate::license::trial_clock::is_untrusted());
            fs::remove_dir(&path).unwrap();
            fs::rename(&aside, &path).unwrap();
            crate::license::trial_clock::observe(app.handle());
            assert!(!crate::license::trial_clock::is_untrusted());
        }
        "clock-damaged" => {
            crate::license::trial_clock::observe(app.handle());
            assert!(crate::license::trial_clock::is_untrusted());
            secure_delete(app.handle(), "trial_clock_latest").unwrap();
            crate::license::trial_clock::observe(app.handle());
            assert!(crate::license::trial_clock::is_untrusted());
        }
        "held" => {
            assert_eq!(secure_delete(app.handle(), "license").unwrap_err(), BUSY);
            assert_eq!(
                secure_set(app.handle(), "license", "VT-OTHER").unwrap_err(),
                BUSY
            );
        }
        other => panic!("unknown role {other}"),
    }
}

#[test]
fn two_processes_saving_at_once_lose_nothing() {
    initialize_encryption_key().unwrap();
    let dir = TempDir::new().unwrap();
    let (gui, _gui_plugin) = mock_store_app(&dir);
    let mut cli = spawn_child(dir.path(), "write");
    wait_for(&dir.path().join("ready"));
    fs::write(dir.path().join("go"), b"").unwrap();
    for i in 0..20 {
        secure_set(gui.handle(), &format!("gui_{i}"), "v").unwrap();
    }
    assert!(cli.wait().unwrap().success());

    let file = read_store_file(&dir.path().join(SECURE_STORE_FILE))
        .unwrap()
        .unwrap();
    assert_eq!(file.len(), 40);
}

#[test]
fn an_update_in_two_processes_at_once_counts_every_change() {
    initialize_encryption_key().unwrap();
    let dir = TempDir::new().unwrap();
    let (gui, _gui_plugin) = mock_store_app(&dir);
    let mut cli = spawn_child(dir.path(), "count");
    wait_for(&dir.path().join("ready"));
    fs::write(dir.path().join("go"), b"").unwrap();
    for _ in 0..20 {
        secure_update_checked(gui.handle(), "count", |n| {
            Some((n.map_or(0, |n| n.parse::<u32>().unwrap()) + 1).to_string())
        })
        .unwrap();
    }
    assert!(cli.wait().unwrap().success());

    assert_eq!(
        secure_get(gui.handle(), "count").unwrap().as_deref(),
        Some("40")
    );
}

#[test]
fn a_later_trial_time_another_process_saved_is_never_written_back() {
    initialize_encryption_key().unwrap();
    let dir = TempDir::new().unwrap();
    let (gui, _gui_plugin) = mock_store_app(&dir);
    let day = 86_400;
    let now = chrono::Utc::now().timestamp();
    crate::license::trial_clock::observe_at(gui.handle(), now - 10 * day);

    let cli_saw = now - day;
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "secure_store::tests::second_process",
            "--exact",
            "--test-threads=1",
        ])
        .env(CHILD_DIR, dir.path())
        .env(CHILD_ROLE, "clock")
        .env(CHILD_CLOCK, cli_saw.to_string())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());

    crate::license::trial_clock::observe_at(gui.handle(), now - 5 * day);

    assert_eq!(
        secure_get(gui.handle(), "trial_clock_latest").unwrap(),
        Some(cli_saw.to_string())
    );
}

#[test]
fn a_damaged_trial_clock_stays_untrusted_after_its_entry_is_removed() {
    initialize_encryption_key().unwrap();
    let dir = TempDir::new().unwrap();
    write_store_file(
        &dir,
        &serde_json::json!({"trial_clock_latest": "not encrypted"}),
    );

    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "secure_store::tests::second_process",
            "--exact",
            "--test-threads=1",
        ])
        .env(CHILD_DIR, dir.path())
        .env(CHILD_ROLE, "clock-damaged")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn a_trial_clock_that_could_not_be_read_is_trusted_again_once_it_can() {
    initialize_encryption_key().unwrap();
    let dir = TempDir::new().unwrap();
    let (gui, _gui_plugin) = mock_store_app(&dir);
    let saved = chrono::Utc::now().timestamp() - 86_400;
    secure_set(gui.handle(), "trial_clock_latest", &saved.to_string()).unwrap();

    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "secure_store::tests::second_process",
            "--exact",
            "--test-threads=1",
        ])
        .env(CHILD_DIR, dir.path())
        .env(CHILD_ROLE, "clock-recovers")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn a_change_while_another_process_holds_the_file_too_long_fails_and_changes_nothing() {
    initialize_encryption_key().unwrap();
    let dir = TempDir::new().unwrap();
    let (gui, _gui_plugin) = mock_store_app(&dir);
    secure_set(gui.handle(), "license", "VT-KEPT").unwrap();
    let path = dir.path().join(SECURE_STORE_FILE);
    let held = crate::store_lock::acquire_blocking(&path, LOCK_WAIT, BUSY).unwrap();
    let before = read_back(&path);

    assert!(spawn_child(dir.path(), "held").wait().unwrap().success());

    assert_eq!(read_back(&path), before);
    drop(held);
    secure_delete(gui.handle(), "license").unwrap();
    assert_eq!(secure_get(gui.handle(), "license").unwrap(), None);
}

#[test]
fn an_update_says_when_the_value_or_the_file_is_damaged() {
    initialize_encryption_key().unwrap();
    let dir = TempDir::new().unwrap();
    let path = write_store_file(
        &dir,
        &serde_json::json!({"trial_clock_latest": "not encrypted"}),
    );
    let (gui, _gui_plugin) = mock_store_app(&dir);
    let damaged = |gui: &tauri::App<MockRuntime>| {
        secure_update_checked(gui.handle(), "trial_clock_latest", |_| Some("1".into()))
            .unwrap_err()
            .0
    };

    assert_eq!(damaged(&gui), Some(ReadFailure::Damaged));
    fs::write(&path, b"{ not json").unwrap();
    assert_eq!(damaged(&gui), Some(ReadFailure::Damaged));
}

#[test]
fn an_update_that_cannot_read_the_current_value_changes_nothing() {
    initialize_encryption_key().unwrap();
    let dir = TempDir::new().unwrap();
    let path = write_store_file(
        &dir,
        &serde_json::json!({"trial_clock_latest": "not encrypted"}),
    );
    let (gui, _gui_plugin) = mock_store_app(&dir);
    let before = read_back(&path);

    assert!(
        secure_update_checked(gui.handle(), "trial_clock_latest", |_| Some("1".into())).is_err()
    );
    assert_eq!(read_back(&path), before);
}

#[test]
fn test_encryption_decryption() {
    initialize_encryption_key().unwrap();

    let original = "my-secret-api-key";
    let encrypted = encrypt_value("api_key", original).unwrap();
    assert!(encrypted.starts_with(V2_PREFIX));
    let decrypted = decrypt_value("api_key", &encrypted).unwrap();

    assert_eq!(original, decrypted);
    assert_ne!(original, encrypted);
}

#[test]
fn test_different_encryptions() {
    initialize_encryption_key().unwrap();

    let original = "test-value";
    let encrypted1 = encrypt_value("test_key", original).unwrap();
    let encrypted2 = encrypt_value("test_key", original).unwrap();

    // Different nonces should produce different ciphertexts
    assert_ne!(encrypted1, encrypted2);

    // But both should decrypt to the same value
    assert_eq!(decrypt_value("test_key", &encrypted1).unwrap(), original);
    assert_eq!(decrypt_value("test_key", &encrypted2).unwrap(), original);
}

#[test]
fn test_decrypt_with_corrupted_data() {
    initialize_encryption_key().unwrap();

    // Test with invalid base64 (legacy and v2)
    let result = decrypt_value("test_key", "not-valid-base64!");
    assert!(result.is_err());
    assert!(result.unwrap_err().contains("Failed to decode"));

    let result = decrypt_value("test_key", "v2:not-valid-base64!");
    assert!(result.is_err());
    assert!(result.unwrap_err().contains("Failed to decode"));

    // Test with valid base64 but corrupted data
    let result = decrypt_value("test_key", "dGVzdA=="); // Just "test" in base64
    assert!(result.is_err());
    let result = decrypt_value("test_key", "v2:dGVzdA==");
    assert!(result.is_err());
}

/// Flip one ciphertext byte (after the 12-byte nonce): same payload
/// length, but AES-GCM authentication now fails — the same signature a
/// wrong key derivation or on-disk corruption produces.
pub(super) fn tamper_ciphertext(encrypted: &str) -> String {
    let (prefix, payload) = encrypted
        .strip_prefix(V2_PREFIX)
        .map_or(("", encrypted), |rest| (V2_PREFIX, rest));
    let mut combined = general_purpose::STANDARD.decode(payload).unwrap();
    let last = combined.len() - 1;
    combined[last] ^= 0xFF;
    format!("{prefix}{}", general_purpose::STANDARD.encode(&combined))
}

pub(super) fn write_store_file(dir: &TempDir, contents: &serde_json::Value) -> std::path::PathBuf {
    let path = dir.path().join(SECURE_STORE_FILE);
    fs::write(&path, serde_json::to_vec(contents).unwrap()).unwrap();
    path
}

pub(super) fn read_back(path: &std::path::Path) -> Vec<u8> {
    fs::read(path).unwrap()
}

#[test]
fn tamper_is_a_valid_length_gcm_auth_failure_not_a_decode_error() {
    initialize_encryption_key().unwrap();
    let tampered = tamper_ciphertext(&encrypt_value("license", "VTLICENSE-ABCD-1234").unwrap());

    let err = decrypt_value("license", &tampered).unwrap_err();

    assert_eq!(err, "Decryption failed", "auth failure, not base64/length");
}

#[test]
fn missing_store_file_reads_as_absent_fresh_install() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join(SECURE_STORE_FILE); // never created

    assert_eq!(read_store_file(&path).unwrap(), None);
}

#[test]
fn unreadable_store_file_is_distinct_from_missing_entry() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join(SECURE_STORE_FILE);
    fs::write(&path, b"{ not valid json").unwrap();

    let result = read_store_file(&path);

    assert!(result.is_err(), "corrupt file must not read as absent");
    assert!(result.unwrap_err().contains("Secure store"));
}

#[test]
fn parse_error_never_discloses_file_payload() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join(SECURE_STORE_FILE);
    // A scalar top-level payload (e.g. a mistakenly pasted secret) must
    // never appear in the returned error: serde_json's `invalid type`
    // text would embed it verbatim.
    let secret = "VTPASTED-SECRET-KEY-9f8e7d6c";
    fs::write(&path, serde_json::to_string(&secret).unwrap()).unwrap();

    let message = read_store_file(&path).unwrap_err();

    assert!(
        message.contains("Secure store"),
        "unexpected message: {message}"
    );
    assert!(
        !message.contains(secret),
        "payload leaked into error: {message}"
    );
    assert!(
        !message.contains("invalid type"),
        "raw serde error leaked: {message}"
    );
}

#[test]
fn a_damaged_secret_is_reported_without_naming_its_key() {
    initialize_encryption_key().unwrap();
    let key = "stt_api_key_soniox";
    let tampered = tamper_ciphertext(&encrypt_value(key, "secret").unwrap());
    for saved in [serde_json::json!(tampered), serde_json::json!(42)] {
        let dir = TempDir::new().unwrap();
        write_store_file(&dir, &serde_json::json!({ key: saved }));
        let (app, _plugin) = mock_store_app(&dir);

        let errors = [
            secure_get(app.handle(), key).unwrap_err(),
            secure_update_checked(app.handle(), key, |current| current)
                .unwrap_err()
                .1,
            secure_update_without_waiting(app.handle(), key, |current| current).unwrap_err(),
        ];
        for error in errors {
            assert!(
                error.contains("saved secret"),
                "unexpected message: {error}"
            );
            assert!(!error.contains(key), "key named in error: {error}");
            assert!(!error.contains("soniox"), "key named in error: {error}");
        }
    }
}

#[test]
fn corrupt_value_read_preserves_saved_record_and_reports_error() {
    initialize_encryption_key().unwrap();
    let dir = TempDir::new().unwrap();
    let tampered = tamper_ciphertext(&encrypt_value("license", "VTLICENSE-ABCD-1234").unwrap());
    let path = write_store_file(&dir, &serde_json::json!({ "license": tampered }));
    let before = read_back(&path);

    let disk = read_store_file(&path).unwrap().expect("file parses");
    let result = decrypt_raw_entry("license", disk.get("license"));

    assert!(result.is_err(), "corrupt value must not read as absent");
    let message = result.unwrap_err();
    assert!(
        message.contains("could not be decrypted") && message.contains("preserved"),
        "unexpected message: {message}"
    );
    // The saved record is byte-identical after the failed read.
    assert_eq!(read_back(&path), before);
}

#[test]
fn repeat_read_keeps_preserved_record_and_same_error() {
    initialize_encryption_key().unwrap();
    let dir = TempDir::new().unwrap();
    let tampered = tamper_ciphertext(&encrypt_value("license", "VTLICENSE-ABCD-1234").unwrap());
    let path = write_store_file(&dir, &serde_json::json!({ "license": tampered }));
    let before = read_back(&path);

    let first_disk = read_store_file(&path).unwrap().expect("file parses");
    let first = decrypt_raw_entry("license", first_disk.get("license")).unwrap_err();
    let second_disk = read_store_file(&path).unwrap().expect("file parses");
    let second = decrypt_raw_entry("license", second_disk.get("license")).unwrap_err();

    assert_eq!(first, second);
    assert_eq!(read_back(&path), before);
}

#[test]
fn invalid_value_type_preserves_saved_record() {
    let dir = TempDir::new().unwrap();
    let path = write_store_file(&dir, &serde_json::json!({ "license": 12345 }));
    let before = read_back(&path);

    let disk = read_store_file(&path).unwrap().expect("file parses");
    let result = decrypt_raw_entry("license", disk.get("license"));

    assert!(result.is_err(), "invalid type must not read as absent");
    assert!(result.unwrap_err().contains("unexpected format"));
    assert_eq!(read_back(&path), before);
}

#[test]
fn valid_license_roundtrip_reads_back_from_file() {
    initialize_encryption_key().unwrap();
    let dir = TempDir::new().unwrap();
    let encrypted = encrypt_value("license", "VTLICENSE-ABCD-1234").unwrap();
    let path = write_store_file(&dir, &serde_json::json!({ "license": encrypted }));

    let disk = read_store_file(&path).unwrap().expect("file parses");

    assert_eq!(
        decrypt_raw_entry("license", disk.get("license")).unwrap(),
        Some("VTLICENSE-ABCD-1234".to_string())
    );
    // A key that is not in the file reads as absent, not as an error.
    assert_eq!(
        decrypt_raw_entry("other_key", disk.get("other_key")).unwrap(),
        None
    );
}
