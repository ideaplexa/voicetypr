//! Record validation, including the secret-key canary.

use std::fmt;

use serde_json::Value;

use super::{merge::canonical_json, SyncEntityKind, SyncRecord};

/// Canonical JSON bytes of `payload` plus any unknown envelope fields.
pub const MAX_PAYLOAD_BYTES: usize = 16 * 1024;
pub const MAX_PAYLOAD_DEPTH: usize = 32;
pub const MAX_ENTITY_ID_BYTES: usize = 256;
pub const MAX_DEVICE_ID_BYTES: usize = 128;
pub const MAX_KIND_BYTES: usize = 64;
/// Largest integer a JSON number carries exactly in every client. Also stops a
/// hostile stamp from pinning the clock at `u64::MAX`.
pub const MAX_WALL_MS: u64 = (1 << 53) - 1;

/// Matched against any run of words in a key (`openai_api_key`, `clientSecret`,
/// `API-Key`), with the run joined and lowercased.
const FORBIDDEN_TERMS: &[&str] = &[
    "apikey",
    "apikeys",
    "secret",
    "secrets",
    "password",
    "passwords",
    "token",
    "accesstoken",
    "refreshtoken",
    "auth",
    "authorization",
    "credential",
    "credentials",
    "privatekey",
    "licensekey",
    "transcript",
    "transcripts",
    "audio",
    "clipboard",
];

/// Errors never carry record content, so they are safe to report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncValidationError {
    ZeroSchemaVersion,
    InvalidKind,
    InvalidEntityId,
    InvalidDeviceId,
    WallClockOutOfRange,
    TombstoneWithPayload,
    MissingPayload,
    PayloadTooDeep,
    PayloadTooLarge,
    ForbiddenKey {
        term: &'static str,
    },
    /// `merge_record` was given a local record for a different entity.
    KeyMismatch,
}

impl fmt::Display for SyncValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroSchemaVersion => f.write_str("schema version is zero"),
            Self::InvalidKind => f.write_str("entity kind is invalid"),
            Self::InvalidEntityId => f.write_str("entity id is empty or too long"),
            Self::InvalidDeviceId => f.write_str("device id is empty or too long"),
            Self::WallClockOutOfRange => f.write_str("clock stamp is out of range"),
            Self::TombstoneWithPayload => f.write_str("deleted record carries a payload"),
            Self::MissingPayload => f.write_str("live record has no payload"),
            Self::PayloadTooDeep => f.write_str("payload is nested too deeply"),
            Self::PayloadTooLarge => f.write_str("payload is too large"),
            Self::ForbiddenKey { term } => write!(f, "payload has a forbidden key ({term})"),
            Self::KeyMismatch => f.write_str("records describe different entities"),
        }
    }
}

impl std::error::Error for SyncValidationError {}

fn bounded(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max
}

/// Words of a JSON key, split at punctuation and camel-case boundaries.
fn key_words(key: &str) -> Vec<String> {
    let chars: Vec<char> = key.chars().collect();
    let mut words = vec![String::new()];
    for (index, &ch) in chars.iter().enumerate() {
        if !ch.is_alphanumeric() {
            words.push(String::new());
            continue;
        }
        let previous = index.checked_sub(1).map(|i| chars[i]);
        let next_is_lower = chars.get(index + 1).is_some_and(|next| next.is_lowercase());
        if ch.is_uppercase()
            && previous.is_some_and(|p| p.is_lowercase() || (p.is_uppercase() && next_is_lower))
        {
            words.push(String::new());
        }
        if let Some(word) = words.last_mut() {
            word.extend(ch.to_lowercase());
        }
    }
    words.retain(|word| !word.is_empty());
    words
}

fn forbidden_term(key: &str) -> Option<&'static str> {
    let words = key_words(key);
    // Every run of words, plus the whole key so odd casing (`ApIkEy`) matches.
    let whole: String = key
        .chars()
        .filter(|ch| ch.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    let find = |candidate: &str| FORBIDDEN_TERMS.iter().copied().find(|t| *t == candidate);
    find(&whole).or_else(|| {
        (0..words.len()).find_map(|start| {
            (start + 1..=words.len()).find_map(|end| find(&words[start..end].concat()))
        })
    })
}

fn check_key(key: &str) -> Result<(), SyncValidationError> {
    match forbidden_term(key) {
        Some(term) => Err(SyncValidationError::ForbiddenKey { term }),
        None => Ok(()),
    }
}

/// Depth is checked on the way down, which also bounds this recursion.
fn scan(value: &Value, depth: usize) -> Result<(), SyncValidationError> {
    if depth > MAX_PAYLOAD_DEPTH {
        return Err(SyncValidationError::PayloadTooDeep);
    }
    match value {
        Value::Object(map) => map.iter().try_for_each(|(key, child)| {
            check_key(key)?;
            scan(child, depth + 1)
        }),
        Value::Array(items) => items.iter().try_for_each(|child| scan(child, depth + 1)),
        _ => Ok(()),
    }
}

pub fn validate_record(record: &SyncRecord) -> Result<(), SyncValidationError> {
    use SyncValidationError as Error;

    if record.schema_version == 0 {
        return Err(Error::ZeroSchemaVersion);
    }
    if let SyncEntityKind::Unknown(kind) = &record.kind {
        // A known name in `Unknown` would be a second key for the same entity.
        if !bounded(kind, MAX_KIND_BYTES) || SyncEntityKind::from_wire(kind) != record.kind {
            return Err(Error::InvalidKind);
        }
    }
    if !bounded(&record.id, MAX_ENTITY_ID_BYTES) {
        return Err(Error::InvalidEntityId);
    }
    if !bounded(&record.hlc.device_id, MAX_DEVICE_ID_BYTES) {
        return Err(Error::InvalidDeviceId);
    }
    if record.hlc.wall_ms > MAX_WALL_MS {
        return Err(Error::WallClockOutOfRange);
    }
    match (&record.payload, record.tombstone) {
        (Some(_), true) => return Err(Error::TombstoneWithPayload),
        (None | Some(Value::Null), false) => return Err(Error::MissingPayload),
        _ => {}
    }

    let mut bytes = 0;
    if let Some(payload) = &record.payload {
        scan(payload, 0)?;
        bytes += canonical_json(payload).len();
    }
    for (key, value) in &record.extra {
        check_key(key)?;
        scan(value, 1)?;
        bytes += key.len() + canonical_json(value).len();
    }
    if bytes > MAX_PAYLOAD_BYTES {
        return Err(Error::PayloadTooLarge);
    }
    Ok(())
}
