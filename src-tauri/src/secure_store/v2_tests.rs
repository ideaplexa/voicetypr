//! Tests for v2 OS-protected master key encryption, AES-256-GCM key-name AAD,
//! non-destructive legacy migration, Unix `0600` file permissions, zeroization,
//! protected keyfile persistence, and `secure_get_many` batch reads.

use super::tests::{mock_store_app, read_back, tamper_ciphertext, write_store_file};
use super::*;
use std::fs;
use tempfile::TempDir;

/// Encrypt using the process's real legacy key (matching historical v1 entries).
fn encrypt_legacy_for_test(value: &str) -> String {
    #[cfg(target_os = "windows")]
    let key = windows_identity::keys().unwrap()[0].clone();
    #[cfg(not(target_os = "windows"))]
    let key = derive_legacy_key(&crate::license::device::get_device_hash().unwrap()).unwrap();
    encrypt_value_with_key(value, key.as_bytes()).unwrap()
}

#[test]
fn v2_ciphertext_swap_attack_fails_aad_authentication() {
    initialize_encryption_key().unwrap();
    let dir = TempDir::new().unwrap();
    let (app, _plugin) = mock_store_app(&dir);

    secure_set(app.handle(), "key_a", "secret-for-a").unwrap();
    secure_set(app.handle(), "key_b", "secret-for-b").unwrap();

    let path = dir.path().join(SECURE_STORE_FILE);
    let mut disk = read_store_file(&path).unwrap().unwrap();
    let cipher_a = disk.get("key_a").unwrap().as_str().unwrap().to_string();
    let cipher_b = disk.get("key_b").unwrap().as_str().unwrap().to_string();
    assert!(cipher_a.starts_with(V2_PREFIX));
    assert!(cipher_b.starts_with(V2_PREFIX));

    // Swap ciphertexts across keys on disk.
    disk.insert("key_a".to_string(), serde_json::Value::String(cipher_b));
    disk.insert("key_b".to_string(), serde_json::Value::String(cipher_a));
    fs::write(&path, serde_json::to_vec(&disk).unwrap()).unwrap();
    let swapped_bytes = read_back(&path);

    // AES-GCM AAD verification MUST reject both swapped entries and preserve disk.
    assert!(secure_get(app.handle(), "key_a")
        .unwrap_err()
        .contains("Decryption failed"));
    assert!(secure_get(app.handle(), "key_b")
        .unwrap_err()
        .contains("Decryption failed"));
    assert_eq!(read_back(&path), swapped_bytes);

    // Direct crypto-level check with explicit v2 key.
    let key = [0x42u8; 32];
    let v2 = encrypt_v2_with_key("license", "VT-REAL", &key).unwrap();
    assert_eq!(
        decrypt_v2_with_key("license", &v2, &key).unwrap(),
        "VT-REAL"
    );
    assert_eq!(
        decrypt_v2_with_key("openai_api_key", &v2, &key).unwrap_err(),
        "Decryption failed"
    );
}

#[test]
fn legacy_entries_read_cleanly_and_migrate_non_destructively_preserving_unreadable() {
    initialize_encryption_key().unwrap();
    let dir = TempDir::new().unwrap();
    let legacy_license = encrypt_legacy_for_test("VT-LEGACY-LICENSE");
    let legacy_openai = encrypt_legacy_for_test("sk-legacy-openai");
    let existing_v2 = encrypt_value("soniox_api_key", "sx-already-v2").unwrap();
    let unreadable_legacy = tamper_ciphertext(&encrypt_legacy_for_test("corrupted-value"));
    assert!(!legacy_license.starts_with(V2_PREFIX));
    assert!(!legacy_openai.starts_with(V2_PREFIX));
    assert!(existing_v2.starts_with(V2_PREFIX));

    let path = write_store_file(
        &dir,
        &serde_json::json!({
            "license": legacy_license,
            "openai_api_key": legacy_openai,
            "soniox_api_key": existing_v2,
            "corrupt_legacy": unreadable_legacy,
            "non_string_entry": 999,
        }),
    );
    let (app, _plugin) = mock_store_app(&dir);

    // Legacy entries are readable before migration.
    assert_eq!(
        secure_get(app.handle(), "license").unwrap().as_deref(),
        Some("VT-LEGACY-LICENSE")
    );
    assert_eq!(
        secure_get(app.handle(), "openai_api_key")
            .unwrap()
            .as_deref(),
        Some("sk-legacy-openai")
    );

    // Non-destructive migration re-encrypts only readable legacy entries.
    let migrated = migrate_legacy_entries_to_v2(app.handle()).unwrap();
    assert_eq!(migrated, 2);

    let disk = read_store_file(&path).unwrap().unwrap();
    let migrated_license = disk.get("license").unwrap().as_str().unwrap();
    let migrated_openai = disk.get("openai_api_key").unwrap().as_str().unwrap();
    assert!(migrated_license.starts_with(V2_PREFIX));
    assert!(migrated_openai.starts_with(V2_PREFIX));
    // Already-v2, unreadable legacy, and non-string entries are untouched.
    assert_eq!(
        disk.get("soniox_api_key").unwrap().as_str().unwrap(),
        existing_v2
    );
    assert_eq!(
        disk.get("corrupt_legacy").unwrap().as_str().unwrap(),
        unreadable_legacy
    );
    assert_eq!(
        disk.get("non_string_entry").unwrap(),
        &serde_json::json!(999)
    );

    // Migrated values decrypt cleanly under their own keys and reject wrong AAD.
    assert_eq!(
        secure_get(app.handle(), "license").unwrap().as_deref(),
        Some("VT-LEGACY-LICENSE")
    );
    assert_eq!(
        secure_get(app.handle(), "openai_api_key")
            .unwrap()
            .as_deref(),
        Some("sk-legacy-openai")
    );
    assert_eq!(
        secure_get(app.handle(), "soniox_api_key")
            .unwrap()
            .as_deref(),
        Some("sx-already-v2")
    );
    assert!(decrypt_value("openai_api_key", migrated_license).is_err());

    // Second migration pass is a no-op.
    assert_eq!(migrate_legacy_entries_to_v2(app.handle()).unwrap(), 0);
}

#[test]
fn unavailable_v2_key_skips_migration_and_preserves_v2_entries() {
    initialize_encryption_key().unwrap();
    let dir = TempDir::new().unwrap();
    let legacy_val = encrypt_legacy_for_test("legacy-secret");
    let v2_val = encrypt_value("v2_key", "v2-secret").unwrap();
    let path = write_store_file(
        &dir,
        &serde_json::json!({
            "legacy_key": legacy_val,
            "v2_key": v2_val,
        }),
    );
    let before = read_back(&path);
    let (app, _plugin) = mock_store_app(&dir);

    master_key::with_test_master_key(None, || {
        assert_eq!(migrate_legacy_entries_to_v2(app.handle()).unwrap(), 0);
        assert_eq!(read_back(&path), before);
        // Legacy entry still decrypts; v2 entry fails closed and stays preserved.
        assert_eq!(
            secure_get(app.handle(), "legacy_key").unwrap().as_deref(),
            Some("legacy-secret")
        );
        assert!(secure_get(app.handle(), "v2_key").is_err());
        assert_eq!(read_back(&path), before);
    });
}

#[cfg(unix)]
#[test]
fn secure_dat_uses_0600_permissions_on_write_and_tightens_existing_files() {
    use std::os::unix::fs::PermissionsExt;

    initialize_encryption_key().unwrap();
    let dir = TempDir::new().unwrap();
    let (app, _plugin) = mock_store_app(&dir);
    let path = dir.path().join(SECURE_STORE_FILE);

    // Fresh write creates 0600 file.
    secure_set(app.handle(), "api_key", "secret").unwrap();
    let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "secure.dat must be created with 0600 mode");

    // Loosening permissions to 0644 is tightened back to 0600 on subsequent write.
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    secure_set(app.handle(), "api_key", "secret-2").unwrap();
    let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "secure.dat must tighten 0644 back to 0600");

    // Even when 0 entries need migration, initialize_secure_store tightens 0644 to 0600.
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(initialize_secure_store(app.handle()).unwrap(), 0);
    let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        mode, 0o600,
        "migration pass must tighten already-v2 secure.dat to 0600"
    );
}

#[test]
fn protected_keyfile_roundtrips_preserves_corrupt_and_respects_read_only() {
    let dir = TempDir::new().unwrap();
    let key_path = dir.path().join("secure-master-key.bin");
    let protect = |plain: &[u8]| Ok(zeroize::ZeroizingBytes::new(plain.to_vec()));
    let unprotect = |stored: &[u8]| Ok(zeroize::ZeroizingBytes::new(stored.to_vec()));

    // Read-only mode never creates a missing keyfile.
    assert!(
        master_key::load_or_create_protected_keyfile(&key_path, false, protect, unprotect)
            .unwrap()
            .is_none()
    );
    assert!(!key_path.exists());

    // Write mode generates and persists a 32-byte key.
    let created = master_key::load_or_create_protected_keyfile(&key_path, true, protect, unprotect)
        .unwrap()
        .expect("key should be created");
    assert!(key_path.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&key_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    #[cfg(target_os = "macos")]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let c_path = CString::new(key_path.as_os_str().as_bytes()).unwrap();
        let c_name = CString::new(master_key::MACOS_BACKUP_EXCLUDE_XATTR).unwrap();
        let mut buf = vec![0u8; 128];
        // SAFETY: Valid NUL-terminated path/name and writable output buffer.
        let size = unsafe {
            libc::getxattr(
                c_path.as_ptr(),
                c_name.as_ptr(),
                buf.as_mut_ptr().cast(),
                buf.len(),
                0,
                0,
            )
        };
        if size >= 0 {
            assert_eq!(
                &buf[..size as usize],
                master_key::MACOS_BACKUP_EXCLUDE_BPLIST,
                "macOS Time Machine exclude xattr must contain the backupd binary plist"
            );
        } else {
            let err = std::io::Error::last_os_error();
            assert!(
                matches!(err.raw_os_error(), Some(libc::ENOTSUP | libc::EOPNOTSUPP)),
                "unexpected getxattr failure on macOS: {err}"
            );
        }
    }

    // Subsequent loads return the exact same key.
    let reloaded =
        master_key::load_or_create_protected_keyfile(&key_path, false, protect, unprotect)
            .unwrap()
            .expect("key should reload");
    assert_eq!(created.as_bytes(), reloaded.as_bytes());

    // Corrupted/wrong-size keyfile fails closed and is preserved untouched.
    let corrupt_dir = TempDir::new().unwrap();
    let corrupt_path = corrupt_dir.path().join("secure-master-key.bin");
    fs::write(&corrupt_path, b"short-corrupt-key").unwrap();
    assert!(
        master_key::load_or_create_protected_keyfile(&corrupt_path, true, protect, unprotect)
            .is_err()
    );
    assert_eq!(fs::read(&corrupt_path).unwrap(), b"short-corrupt-key");
}

#[test]
fn zeroize_slice_scrubs_all_bytes() {
    let mut buf = [0xAAu8; 32];
    zeroize::zeroize_slice(&mut buf);
    assert_eq!(buf, [0u8; 32]);
}

#[test]
fn secure_get_many_handles_present_missing_unreadable_and_fresh_install() {
    initialize_encryption_key().unwrap();

    // Fresh install (no secure.dat): all requested keys return None.
    let fresh_dir = TempDir::new().unwrap();
    let (fresh_app, _plugin) = mock_store_app(&fresh_dir);
    let empty_keys = secure_get_many(fresh_app.handle(), &[]).unwrap();
    assert!(empty_keys.is_empty());
    let fresh_map = secure_get_many(fresh_app.handle(), &["license", "openai_api_key"]).unwrap();
    assert_eq!(fresh_map.len(), 2);
    assert_eq!(fresh_map.get("license"), Some(&None));
    assert_eq!(fresh_map.get("openai_api_key"), Some(&None));

    // Mixed v2, legacy, missing, and unreadable entries.
    let dir = TempDir::new().unwrap();
    let v2_openai = encrypt_value("openai_api_key", "sk-v2").unwrap();
    let legacy_groq = encrypt_legacy_for_test("gsk-legacy");
    let unreadable = tamper_ciphertext(&encrypt_value("corrupt_key", "bad").unwrap());
    let path = write_store_file(
        &dir,
        &serde_json::json!({
            "openai_api_key": v2_openai,
            "groq_api_key": legacy_groq,
            "corrupt_key": unreadable,
        }),
    );
    let before = read_back(&path);
    let (app, _plugin) = mock_store_app(&dir);

    // Unreadable UNREQUESTED key does not break batch read of valid + missing keys.
    let batch = secure_get_many(
        app.handle(),
        &["openai_api_key", "groq_api_key", "missing_key"],
    )
    .unwrap();
    assert_eq!(
        batch.get("openai_api_key"),
        Some(&Some("sk-v2".to_string()))
    );
    assert_eq!(
        batch.get("groq_api_key"),
        Some(&Some("gsk-legacy".to_string()))
    );
    assert_eq!(batch.get("missing_key"), Some(&None));
    assert_eq!(read_back(&path), before);

    // Requesting an unreadable key MUST return Err (Plan 061) and preserve disk.
    let err = secure_get_many(app.handle(), &["openai_api_key", "corrupt_key"]).unwrap_err();
    assert!(err.contains("could not be decrypted") && err.contains("preserved"));
    assert_eq!(read_back(&path), before);

    // Malformed store file returns Err.
    fs::write(&path, b"{ malformed").unwrap();
    assert!(secure_get_many(app.handle(), &["openai_api_key"])
        .unwrap_err()
        .starts_with("Secure store"));
}

#[test]
fn transient_master_key_unavailability_reports_unavailable_not_damaged() {
    initialize_encryption_key().unwrap();
    let dir = TempDir::new().unwrap();
    let (app, _plugin) = mock_store_app(&dir);
    let path = dir.path().join(SECURE_STORE_FILE);

    secure_set(app.handle(), "trial_clock_latest", "1700000000").unwrap();
    let before = read_back(&path);

    // Transient OS master key lock/unavailability MUST surface ReadFailure::Unavailable
    // (never ReadFailure::Damaged) on both read and update paths so trial_clock
    // does not set its sticky UNREADABLE lockout flag.
    master_key::with_test_master_key(None, || {
        assert_eq!(
            secure_read(app.handle(), "trial_clock_latest"),
            Err(ReadFailure::Unavailable)
        );
        let update_err =
            secure_update_checked(app.handle(), "trial_clock_latest", |_| Some("1".into()))
                .unwrap_err();
        assert_eq!(update_err.0, Some(ReadFailure::Unavailable));
        assert_eq!(read_back(&path), before);
    });

    // Once the master key is available again, the saved entry reads cleanly.
    assert_eq!(
        secure_read(app.handle(), "trial_clock_latest").unwrap(),
        Some("1700000000".to_string())
    );

    // By contrast, corrupted ciphertext or swapped-key AAD mismatch with an
    // available master key MUST still report ReadFailure::Damaged.
    let valid_other = encrypt_value("other_key", "1700000000").unwrap();
    let tampered = tamper_ciphertext(&encrypt_value("trial_clock_latest", "1700000000").unwrap());
    for bad_value in [tampered, valid_other] {
        write_store_file(
            &dir,
            &serde_json::json!({ "trial_clock_latest": bad_value }),
        );
        assert_eq!(
            secure_read(app.handle(), "trial_clock_latest"),
            Err(ReadFailure::Damaged)
        );
        let update_err =
            secure_update_checked(app.handle(), "trial_clock_latest", |_| Some("1".into()))
                .unwrap_err();
        assert_eq!(update_err.0, Some(ReadFailure::Damaged));
    }
}

#[test]
fn split_secret_key_binds_both_pepper_and_hardware_id() {
    let pepper_a = [0x11u8; 32];
    let mut pepper_b = pepper_a;
    pepper_b[31] ^= 0x01; // single-bit pepper flip

    let hw_a = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let hw_b = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdee";

    let key_aa = master_key::derive_split_secret_key(&pepper_a, hw_a).unwrap();
    let key_aa_again = master_key::derive_split_secret_key(&pepper_a, hw_a).unwrap();
    assert_eq!(key_aa.as_bytes(), key_aa_again.as_bytes());
    // Matches RFC 2104 HMAC-SHA256(pepper_a, "voicetypr-secure-store-v2:" || hw_a).
    assert_eq!(
        hex::encode(key_aa.as_bytes()),
        "225a5b631a9dea383d018995ba1716abc0f52b7ed228992879957f009b6ce248"
    );

    // Changing the 32-byte random pepper produces a different key even with the
    // exact same device_hash (protects against device_hash disclosure).
    let key_ba = master_key::derive_split_secret_key(&pepper_b, hw_a).unwrap();
    assert_ne!(key_aa.as_bytes(), key_ba.as_bytes());

    // Changing the hardware device_hash produces a different key even with the
    // exact same pepper file (protects against cross-machine backup/file copy).
    let key_ab = master_key::derive_split_secret_key(&pepper_a, hw_b).unwrap();
    assert_ne!(key_aa.as_bytes(), key_ab.as_bytes());
    assert_ne!(key_ba.as_bytes(), key_ab.as_bytes());

    // Must not match the raw pepper or legacy PBKDF2 derivation.
    assert_ne!(key_aa.as_bytes(), &pepper_a);
    assert_ne!(
        key_aa.as_bytes(),
        derive_legacy_key(hw_a).unwrap().as_bytes()
    );

    // Rejects malformed device hashes.
    assert!(master_key::derive_split_secret_key(&pepper_a, "").is_err());
    assert!(master_key::derive_split_secret_key(&pepper_a, "not-a-64-char-hex-hash").is_err());
}
