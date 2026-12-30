//! Offline enterprise license: an Ed25519-signed file, verified with no network.
//!
//! The file is `{"payload_b64": "...", "signature_b64": "..."}`. The signature
//! covers the decoded payload bytes exactly, so nothing is re-serialized.
//!
//! The public key is compiled in from `VOICETYPR_OFFLINE_LICENSE_PUBKEY`
//! (base64 of the 32 raw bytes). A build without it accepts no offline license.
//! Nothing here logs the file, its path or its contents.

use base64::{engine::general_purpose::STANDARD, Engine as _};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use std::path::{Path, PathBuf};

pub(crate) const LICENSE_FILE: &str = "voicetypr.lic";
const VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OfflineLicenseError {
    Unreadable,
    /// Not an absolute path to a plain file on this computer.
    UnsafePath,
    NoPublicKey,
    Malformed,
    BadSignature,
    UnsupportedVersion,
    #[cfg(test)]
    Expired,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    payload_b64: String,
    signature_b64: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Payload {
    version: u32,
    license_id: String,
    org_display: String,
    seats: u32,
    issued_at: DateTime<Utc>,
    #[serde(default)]
    expires_at: Option<DateTime<Utc>>,
    local_only_required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OfflineLicense {
    pub(crate) expires_at: Option<DateTime<Utc>>,
    pub(crate) local_only_required: bool,
}

impl OfflineLicense {
    pub(crate) fn expired(&self, now: DateTime<Utc>) -> bool {
        self.expires_at.is_some_and(|end| now > end)
    }
}

pub(crate) fn embedded_public_key() -> Option<Vec<u8>> {
    decode_public_key(option_env!("VOICETYPR_OFFLINE_LICENSE_PUBKEY"))
}

fn decode_public_key(encoded: Option<&str>) -> Option<Vec<u8>> {
    STANDARD
        .decode(encoded?.trim())
        .ok()
        .filter(|key| usable_public_key(key))
}

/// A key of one repeated byte is a placeholder, and some are low-order points.
fn usable_public_key(key: &[u8]) -> bool {
    key.len() == 32 && key.iter().any(|byte| *byte != key[0])
}

/// Checks signature, version and shape, but not expiry.
pub(crate) fn verify_signed(
    file: &[u8],
    public_key: Option<&[u8]>,
) -> Result<OfflineLicense, OfflineLicenseError> {
    use OfflineLicenseError as Error;
    let key = public_key
        .filter(|key| usable_public_key(key))
        .ok_or(Error::NoPublicKey)?;
    let file = file.strip_prefix(b"\xef\xbb\xbf").unwrap_or(file);
    let envelope: Envelope = serde_json::from_slice(file).map_err(|_| Error::Malformed)?;
    let decode = |text: &str| STANDARD.decode(text.trim()).map_err(|_| Error::Malformed);
    let payload = decode(&envelope.payload_b64)?;
    let signature = decode(&envelope.signature_b64)?;
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key)
        .verify(&payload, &signature)
        .map_err(|_| Error::BadSignature)?;

    // Read the version first: a later one may carry fields this build lacks.
    let value: serde_json::Value =
        serde_json::from_slice(&payload).map_err(|_| Error::Malformed)?;
    if value.get("version").and_then(|v| v.as_u64()) != Some(u64::from(VERSION)) {
        return Err(Error::UnsupportedVersion);
    }
    let payload: Payload = serde_json::from_value(value).map_err(|_| Error::Malformed)?;
    debug_assert_eq!(payload.version, VERSION);
    if payload.license_id.trim().is_empty()
        || payload.org_display.trim().is_empty()
        || payload.seats == 0
        || payload
            .expires_at
            .is_some_and(|end| end < payload.issued_at)
    {
        return Err(Error::Malformed);
    }
    Ok(OfflineLicense {
        expires_at: payload.expires_at,
        local_only_required: payload.local_only_required,
    })
}

/// [`verify_signed`], refusing a license past its end.
#[cfg(test)]
pub(crate) fn verify(
    file: &[u8],
    public_key: Option<&[u8]>,
    now: DateTime<Utc>,
) -> Result<OfflineLicense, OfflineLicenseError> {
    let license = verify_signed(file, public_key)?;
    if license.expired(now) {
        return Err(OfflineLicenseError::Expired);
    }
    Ok(license)
}

/// The one file that counts: the administrator's chosen path, else the admin
/// folder, else the app's data folder. A bad file never falls back to another.
pub(crate) fn locate(
    chosen: Option<&Path>,
    admin: Option<&Path>,
    data: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(path) = chosen {
        return Some(path.to_path_buf());
    }
    [admin, data]
        .into_iter()
        .flatten()
        .map(|dir| dir.join(LICENSE_FILE))
        // Only "nothing there" moves on: a dangling link or a file that can't
        // be inspected is still the one that counts.
        .find(|path| {
            !matches!(path.symlink_metadata(), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
        })
}

/// An absolute path that names no network share or device namespace.
fn is_local_path(path: &Path) -> bool {
    let double_separator = matches!(
        path.as_os_str().as_encoded_bytes(),
        [b'/' | b'\\', b'/' | b'\\', ..]
    );
    path.is_absolute() && !double_separator
}

/// A regular file, not a link or other reparse point. Takes metadata that did
/// not follow links.
pub(crate) fn is_plain_file(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    metadata.is_file()
}

/// An unusable file grants nothing. A missing one is not an error.
pub(crate) fn load(
    path: &Path,
    public_key: Option<&[u8]>,
) -> Result<Option<OfflineLicense>, OfflineLicenseError> {
    if !is_local_path(path) {
        return Err(OfflineLicenseError::UnsafePath);
    }
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if is_plain_file(&metadata) => {
            let file = std::fs::read(path).map_err(|_| OfflineLicenseError::Unreadable)?;
            verify_signed(&file, public_key).map(Some)
        }
        Ok(_) => Err(OfflineLicenseError::UnsafePath),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(OfflineLicenseError::Unreadable),
    }
}

#[cfg(test)]
#[path = "offline_lic_tests.rs"]
pub(crate) mod tests;
