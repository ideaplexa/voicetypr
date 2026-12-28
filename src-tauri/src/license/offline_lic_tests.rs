use super::*;
use crate::commands::audio::{recording_license_state, RecordingLicenseState};
use crate::commands::license::{CachedLicense, RuntimeLicenseCache};
use chrono::Duration;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{json, Value};

/// A freshly generated signing key, never one a build trusts.
pub(crate) struct Signer(Ed25519KeyPair);

impl Signer {
    pub(crate) fn new() -> Self {
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        Self(Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap())
    }

    pub(crate) fn public_key(&self) -> &[u8] {
        self.0.public_key().as_ref()
    }

    pub(crate) fn sign(&self, payload: &Value) -> Vec<u8> {
        let bytes = serde_json::to_vec(payload).unwrap();
        envelope(&bytes, self.0.sign(&bytes).as_ref())
    }
}

fn envelope(payload: &[u8], signature: &[u8]) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "payload_b64": STANDARD.encode(payload),
        "signature_b64": STANDARD.encode(signature),
    }))
    .unwrap()
}

pub(crate) fn payload(expires_at: Option<DateTime<Utc>>, local_only: bool) -> Value {
    json!({
        "version": 1,
        "license_id": "lic-test",
        "org_display": "Example Org",
        "seats": 5,
        "issued_at": "2020-01-01T00:00:00Z",
        "expires_at": expires_at.map(|end| end.to_rfc3339()),
        "local_only_required": local_only,
    })
}

fn recording_state(license: &OfflineLicense) -> Option<RecordingLicenseState> {
    let status = crate::license::access::status_for_offline(license, Utc::now())?;
    Some(recording_license_state(&RuntimeLicenseCache::Ready(
        CachedLicense::new(status),
    )))
}

#[test]
fn a_signed_lifetime_or_dated_license_allows_recording() {
    let signer = Signer::new();
    for end in [None, Some(Utc::now() + Duration::days(30))] {
        let file = signer.sign(&payload(end, false));
        let license = verify(&file, Some(signer.public_key()), Utc::now()).unwrap();
        assert!(!license.local_only_required);
        assert_eq!(
            recording_state(&license),
            Some(RecordingLicenseState::Ready)
        );
    }
}

#[test]
fn an_expired_license_is_refused_and_grants_nothing() {
    let signer = Signer::new();
    let file = signer.sign(&payload(Some(Utc::now() - Duration::seconds(5)), false));
    assert_eq!(
        verify(&file, Some(signer.public_key()), Utc::now()),
        Err(OfflineLicenseError::Expired)
    );
    let license = verify_signed(&file, Some(signer.public_key())).unwrap();
    assert_eq!(recording_state(&license), None);
}

#[test]
fn tampering_a_wrong_key_or_no_key_is_refused() {
    let signer = Signer::new();
    let file = signer.sign(&payload(None, true));
    let mut envelope_json: Value = serde_json::from_slice(&file).unwrap();
    let mut changed = payload(None, true);
    changed["seats"] = json!(5000);
    envelope_json["payload_b64"] = json!(STANDARD.encode(serde_json::to_vec(&changed).unwrap()));
    let tampered = serde_json::to_vec(&envelope_json).unwrap();
    let key = Some(signer.public_key());
    assert_eq!(
        verify_signed(&tampered, key),
        Err(OfflineLicenseError::BadSignature)
    );
    assert_eq!(
        verify_signed(&file, Some(Signer::new().public_key())),
        Err(OfflineLicenseError::BadSignature)
    );
    assert_eq!(
        verify_signed(&file, None),
        Err(OfflineLicenseError::NoPublicKey)
    );
    assert_eq!(
        verify_signed(b"{}", key),
        Err(OfflineLicenseError::Malformed)
    );
}

#[test]
fn another_version_or_an_unknown_field_is_refused() {
    let signer = Signer::new();
    let key = Some(signer.public_key());
    let mut later = payload(None, false);
    later["version"] = json!(2);
    assert_eq!(
        verify_signed(&signer.sign(&later), key),
        Err(OfflineLicenseError::UnsupportedVersion)
    );
    let mut extra = payload(None, false);
    extra["node_locked"] = json!(true);
    assert_eq!(
        verify_signed(&signer.sign(&extra), key),
        Err(OfflineLicenseError::Malformed)
    );
}

#[test]
fn only_a_32_byte_compiled_key_is_trusted() {
    assert_eq!(decode_public_key(None), None);
    assert_eq!(decode_public_key(Some("")), None);
    assert_eq!(decode_public_key(Some("placeholder")), None);
    let mut bytes = [7u8; 32];
    bytes[0] = 8;
    let key = STANDARD.encode(bytes);
    assert_eq!(decode_public_key(Some(&key)), Some(bytes.to_vec()));
}

#[test]
fn a_key_of_one_repeated_byte_is_rejected() {
    let file = Signer::new().sign(&payload(None, false));
    for byte in [0x00u8, 0xff, 7] {
        let key = [byte; 32];
        assert_eq!(decode_public_key(Some(&STANDARD.encode(key))), None);
        assert_eq!(
            verify_signed(&file, Some(&key)),
            Err(OfflineLicenseError::NoPublicKey)
        );
    }
}

#[test]
fn a_relative_or_network_path_is_never_read() {
    let signer = Signer::new();
    for path in [
        "voicetypr.lic",
        "./voicetypr.lic",
        "//server/share/voicetypr.lic",
        r"\\server\share\voicetypr.lic",
        r"\\?\C:\voicetypr.lic",
        r"\\.\pipe\voicetypr.lic",
    ] {
        assert_eq!(
            load(Path::new(path), Some(signer.public_key())),
            Err(OfflineLicenseError::UnsafePath),
            "{path}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_linked_license_is_refused_and_a_dangling_one_blocks_the_data_folder() {
    let signer = Signer::new();
    let admin = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let good = data.path().join(LICENSE_FILE);
    std::fs::write(&good, signer.sign(&payload(None, false))).unwrap();
    let link = admin.path().join(LICENSE_FILE);
    for target in [good.clone(), admin.path().join("missing.lic")] {
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let found = locate(None, Some(admin.path()), Some(data.path())).unwrap();
        assert_eq!(found, link);
        assert_eq!(
            load(&found, Some(signer.public_key())),
            Err(OfflineLicenseError::UnsafePath)
        );
    }
}

#[test]
fn a_bad_admin_file_never_falls_back_to_the_data_folder() {
    let signer = Signer::new();
    let admin = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let good = signer.sign(&payload(None, false));
    std::fs::write(data.path().join(LICENSE_FILE), &good).unwrap();
    let find = || locate(None, Some(admin.path()), Some(data.path())).unwrap();
    assert!(matches!(
        load(&find(), Some(signer.public_key())),
        Ok(Some(_))
    ));
    std::fs::write(admin.path().join(LICENSE_FILE), b"broken").unwrap();
    assert_eq!(
        load(&find(), Some(signer.public_key())),
        Err(OfflineLicenseError::Malformed)
    );
}
