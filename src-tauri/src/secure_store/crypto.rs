use super::master_key;
use super::store::ReadFailure;
#[cfg(target_os = "windows")]
use super::windows_identity;
use super::zeroize::{ZeroizingBytes, ZeroizingKey};
#[cfg(not(target_os = "windows"))]
use crate::license::device;
use aes_gcm::{
    aead::{Aead, KeyInit, Payload},
    Aes256Gcm, Nonce,
};
use base64::{engine::general_purpose, Engine as _};
#[cfg(not(target_os = "windows"))]
use once_cell::sync::OnceCell;
use pbkdf2::pbkdf2_hmac;
use rand::{rngs::OsRng, RngCore};
use sha2::Sha256;
use std::path::Path;

pub(super) const V2_PREFIX: &str = "v2:";

// Legacy device-hash-derived key storage (decryption fallback & migration only).
#[cfg(not(target_os = "windows"))]
static LEGACY_KEY: OnceCell<ZeroizingKey> = OnceCell::new();

/// Initialize the encryption key material during early startup.
///
/// On macOS this loads or creates the random 256-bit v2 master key in the
/// system Keychain (falling back gracefully to legacy key initialization if
/// Keychain is temporarily unavailable). On Linux/Windows the directory-scoped
/// v2 master key is initialized once `AppHandle` resolves `app_data_dir`.
#[cfg(any(not(target_os = "windows"), test))]
pub fn initialize_encryption_key() -> Result<(), String> {
    #[cfg(all(target_os = "windows", test))]
    {
        master_key::initialize_early()?;
        return windows_identity::initialize_test_identity();
    }
    #[cfg(not(target_os = "windows"))]
    {
        let v2_ready = master_key::initialize_early()?;
        if !v2_ready {
            // Ensure legacy fallback is ready when v2 master key isn't yet available
            // (e.g. Linux before app_data_dir is resolved, or headless macOS CI).
            let _ = legacy_key()?;
        }
        Ok(())
    }
}

#[cfg(not(target_os = "windows"))]
fn legacy_key() -> Result<&'static ZeroizingKey, String> {
    LEGACY_KEY.get_or_try_init(|| derive_legacy_key(&device::get_device_hash()?))
}

pub(super) fn derive_legacy_key(device_hash: &str) -> Result<ZeroizingKey, String> {
    if device_hash.len() != 64 || !device_hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid device hash for encryption".to_string());
    }
    // Keep the historical input, salt and iteration count byte-for-byte compatible.
    let mut key = ZeroizingKey::zeroed();
    pbkdf2_hmac::<Sha256>(
        device_hash.as_bytes(),
        b"voicetypr-secure-store-v1",
        100_000,
        key.as_mut_bytes(),
    );
    Ok(key)
}

/// Encrypt a string value using the v2 OS-protected master key with `key_name`
/// bound as AES-256-GCM AAD. Falls back to legacy encryption only if the OS
/// key backend is temporarily unavailable (e.g. headless CI without Keychain).
pub(super) fn encrypt_value_for_dir(
    dir: Option<&Path>,
    key_name: &str,
    value: &str,
) -> Result<String, String> {
    if let Some(v2_key) = master_key::ensure_for_dir(dir)? {
        return encrypt_v2_with_key(key_name, value, v2_key.as_bytes());
    }
    log::warn!(
        "Secure store v2 master key unavailable; falling back to legacy encryption for write"
    );
    encrypt_legacy_value(value)
}

/// Encrypt a string value using the already-initialized master key (used by
/// direct crypto unit tests).
#[cfg(test)]
pub(super) fn encrypt_value(key_name: &str, value: &str) -> Result<String, String> {
    encrypt_value_for_dir(None, key_name, value)
}

fn encrypt_legacy_value(value: &str) -> Result<String, String> {
    #[cfg(target_os = "windows")]
    let key = windows_identity::keys()?[0].as_bytes();
    #[cfg(not(target_os = "windows"))]
    let key = legacy_key()?.as_bytes();

    encrypt_value_with_key(value, key)
}

pub(super) fn encrypt_v2_with_key(
    key_name: &str,
    value: &str,
    key: &[u8; 32],
) -> Result<String, String> {
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| "Failed to create cipher")?;

    let mut nonce_bytes = [0u8; 12];
    OsRng.fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);

    let ciphertext = cipher
        .encrypt(
            nonce,
            Payload {
                msg: value.as_bytes(),
                aad: key_name.as_bytes(),
            },
        )
        .map_err(|_| "Encryption failed")?;

    let mut combined = Vec::with_capacity(12 + ciphertext.len());
    combined.extend_from_slice(&nonce_bytes);
    combined.extend_from_slice(&ciphertext);

    Ok(format!(
        "{V2_PREFIX}{}",
        general_purpose::STANDARD.encode(combined)
    ))
}

/// Legacy v1 encryption (empty AAD, no version prefix). Kept for legacy
/// fallback and backward-compatibility tests.
pub(super) fn encrypt_value_with_key(value: &str, key: &[u8; 32]) -> Result<String, String> {
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| "Failed to create cipher")?;

    let mut nonce_bytes = [0u8; 12];
    OsRng.fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);

    let ciphertext = cipher
        .encrypt(nonce, value.as_bytes())
        .map_err(|_| "Encryption failed")?;

    let mut combined = Vec::with_capacity(12 + ciphertext.len());
    combined.extend_from_slice(&nonce_bytes);
    combined.extend_from_slice(&ciphertext);

    Ok(general_purpose::STANDARD.encode(combined))
}

/// Decrypt a stored value for `key_name`, loading a directory-backed v2 key
/// read-only if needed, distinguishing transient master-key unavailability
/// (`ReadFailure::Unavailable`) from corrupted/tampered entry data
/// (`ReadFailure::Damaged`).
///
/// - `"v2:..."` values decrypt ONLY with the v2 master key and `aad = key_name`.
/// - Unprefixed values decrypt ONLY with the legacy key(s) and empty AAD.
pub(super) fn decrypt_value_for_dir(
    dir: Option<&Path>,
    key_name: &str,
    encrypted: &str,
) -> Result<String, (ReadFailure, String)> {
    if encrypted.starts_with(V2_PREFIX) {
        let v2_key = match master_key::try_load_for_dir(dir) {
            Ok(Some(key)) => key,
            Ok(None) => {
                return Err((
                    ReadFailure::Unavailable,
                    "Master key is temporarily unavailable".to_string(),
                ));
            }
            Err(error) => return Err((ReadFailure::Unavailable, error)),
        };
        return decrypt_v2_with_key(key_name, encrypted, v2_key.as_bytes())
            .map_err(|error| (ReadFailure::Damaged, error));
    }
    decrypt_legacy_value_checked(encrypted)
}

/// Decrypt a stored value for `key_name` using the currently initialized keys.
#[cfg(test)]
pub(super) fn decrypt_value(key_name: &str, encrypted: &str) -> Result<String, String> {
    if encrypted.starts_with(V2_PREFIX) {
        let v2_key = master_key::cached()
            .or(master_key::try_load_for_dir(None)?)
            .ok_or_else(|| "Master key is temporarily unavailable".to_string())?;
        return decrypt_v2_with_key(key_name, encrypted, v2_key.as_bytes());
    }
    decrypt_legacy_value(encrypted)
}

/// Decrypt a legacy (unprefixed, empty-AAD) value using the platform legacy key(s).
pub(super) fn decrypt_legacy_value(encrypted: &str) -> Result<String, String> {
    decrypt_legacy_value_checked(encrypted).map_err(|(_, error)| error)
}

fn decrypt_legacy_value_checked(encrypted: &str) -> Result<String, (ReadFailure, String)> {
    #[cfg(target_os = "windows")]
    {
        let keys = windows_identity::keys().map_err(|error| (ReadFailure::Unavailable, error))?;
        for key in keys {
            match decrypt_value_with_key(encrypted, key.as_bytes()) {
                Ok(value) => return Ok(value),
                Err(error) if error == "Decryption failed" => {}
                Err(error) => return Err((ReadFailure::Damaged, error)),
            }
        }
        Err((ReadFailure::Damaged, "Decryption failed".to_string()))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let key = legacy_key().map_err(|error| (ReadFailure::Unavailable, error))?;
        decrypt_value_with_key(encrypted, key.as_bytes())
            .map_err(|error| (ReadFailure::Damaged, error))
    }
}

pub(super) fn decrypt_v2_with_key(
    key_name: &str,
    encrypted: &str,
    key: &[u8; 32],
) -> Result<String, String> {
    let payload = encrypted
        .strip_prefix(V2_PREFIX)
        .ok_or_else(|| "Invalid v2 encrypted value".to_string())?;

    let combined = ZeroizingBytes::new(
        general_purpose::STANDARD
            .decode(payload)
            .map_err(|_| "Failed to decode encrypted value")?,
    );

    if combined.len() < 12 {
        return Err("Invalid encrypted value".to_string());
    }

    let (nonce_bytes, ciphertext) = combined.split_at(12);
    let nonce = Nonce::from_slice(nonce_bytes);
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| "Failed to create cipher")?;

    let plaintext = ZeroizingBytes::new(
        cipher
            .decrypt(
                nonce,
                Payload {
                    msg: ciphertext,
                    aad: key_name.as_bytes(),
                },
            )
            .map_err(|_| "Decryption failed")?,
    );

    plaintext.into_string()
}

pub(super) fn decrypt_value_with_key(encrypted: &str, key: &[u8; 32]) -> Result<String, String> {
    let combined = ZeroizingBytes::new(
        general_purpose::STANDARD
            .decode(encrypted)
            .map_err(|_| "Failed to decode encrypted value")?,
    );

    if combined.len() < 12 {
        return Err("Invalid encrypted value".to_string());
    }

    let (nonce_bytes, ciphertext) = combined.split_at(12);
    let nonce = Nonce::from_slice(nonce_bytes);
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| "Failed to create cipher")?;

    let plaintext = ZeroizingBytes::new(
        cipher
            .decrypt(nonce, ciphertext)
            .map_err(|_| "Decryption failed")?,
    );

    plaintext.into_string()
}
