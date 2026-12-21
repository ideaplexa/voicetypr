#[cfg(target_os = "windows")]
use super::windows_identity;
#[cfg(not(target_os = "windows"))]
use crate::license::device;
use aes_gcm::{
    aead::{Aead, KeyInit},
    Aes256Gcm, Nonce,
};
use base64::{engine::general_purpose, Engine as _};
#[cfg(not(target_os = "windows"))]
use once_cell::sync::OnceCell;
use pbkdf2::pbkdf2_hmac;
use rand::Rng;
use sha2::Sha256;

// Encryption key storage - OnceCell ensures thread-safe single initialization
#[cfg(not(target_os = "windows"))]
static ENCRYPTION_KEY: OnceCell<[u8; 32]> = OnceCell::new();

/// Initialize the encryption key using the device hash with PBKDF2
#[cfg(any(not(target_os = "windows"), test))]
pub fn initialize_encryption_key() -> Result<(), String> {
    #[cfg(all(target_os = "windows", test))]
    return windows_identity::initialize_test_identity();
    #[cfg(not(target_os = "windows"))]
    ENCRYPTION_KEY
        .get_or_try_init(|| derive_legacy_key(&device::get_device_hash()?))
        .map(|_| ())
}

pub(super) fn derive_legacy_key(device_hash: &str) -> Result<[u8; 32], String> {
    if device_hash.len() != 64 || !device_hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid device hash for encryption".to_string());
    }
    // Keep the historical input, salt and iteration count byte-for-byte compatible.
    let mut key = [0u8; 32];
    pbkdf2_hmac::<Sha256>(
        device_hash.as_bytes(),
        b"voicetypr-secure-store-v1",
        100_000,
        &mut key,
    );
    Ok(key)
}

/// Encrypt a string value
pub(super) fn encrypt_value(value: &str) -> Result<String, String> {
    #[cfg(target_os = "windows")]
    let key = &windows_identity::keys()?[0];
    #[cfg(not(target_os = "windows"))]
    let key = ENCRYPTION_KEY
        .get()
        .ok_or("Encryption key not initialized")?;

    encrypt_value_with_key(value, key)
}

pub(super) fn encrypt_value_with_key(value: &str, key: &[u8; 32]) -> Result<String, String> {
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| "Failed to create cipher")?;

    // Generate random nonce
    let mut nonce_bytes = [0u8; 12];
    rand::thread_rng().fill(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);

    // Encrypt
    let ciphertext = cipher
        .encrypt(nonce, value.as_bytes())
        .map_err(|_| "Encryption failed")?;

    // Combine nonce and ciphertext
    let mut combined = nonce_bytes.to_vec();
    combined.extend_from_slice(&ciphertext);

    // Base64 encode
    Ok(general_purpose::STANDARD.encode(combined))
}

/// Decrypt a string value
pub(super) fn decrypt_value(encrypted: &str) -> Result<String, String> {
    #[cfg(target_os = "windows")]
    {
        for key in windows_identity::keys()? {
            match decrypt_value_with_key(encrypted, key) {
                Ok(value) => return Ok(value),
                Err(error) if error == "Decryption failed" => {}
                Err(error) => return Err(error),
            }
        }
        Err("Decryption failed".to_string())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let key = ENCRYPTION_KEY
            .get()
            .ok_or("Encryption key not initialized")?;
        decrypt_value_with_key(encrypted, key)
    }
}

pub(super) fn decrypt_value_with_key(encrypted: &str, key: &[u8; 32]) -> Result<String, String> {
    // Base64 decode
    let combined = general_purpose::STANDARD
        .decode(encrypted)
        .map_err(|_| "Failed to decode encrypted value")?;

    if combined.len() < 12 {
        return Err("Invalid encrypted value".to_string());
    }

    // Split nonce and ciphertext
    let (nonce_bytes, ciphertext) = combined.split_at(12);
    let nonce = Nonce::from_slice(nonce_bytes);

    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| "Failed to create cipher")?;

    // Decrypt
    let plaintext = cipher
        .decrypt(nonce, ciphertext)
        .map_err(|_| "Decryption failed")?;

    String::from_utf8(plaintext).map_err(|_| "Invalid UTF-8 in decrypted value".to_string())
}
