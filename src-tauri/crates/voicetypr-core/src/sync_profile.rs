//! Cross-device syncable profile contract and deterministic merge.
//!
//! Every front end (macOS, Windows, iOS, Android) exchanges [`SyncRecord`]s,
//! one per entity, and folds them with [`merge_record`] / [`merge_batch`].
//! Pure data: no storage, network or clock access; callers pass `now_ms`.
//!
//! Secrets, transcripts, audio and clipboard content never belong in a record.
//! [`validate_record`] rejects forbidden JSON keys at any depth; it inspects key
//! names only, so callers must still build payloads from allow-listed fields.
//! Payloads hold user text (words, snippet bodies): never log them.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::collections::BTreeMap;

mod ids;
mod merge;
mod validate;

pub use ids::{
    app_rule_id, custom_word_id, enabled_pack_id, replacement_rule_id, snippet_id, tone_profile_id,
    writing_setting_id,
};
pub use merge::{
    merge_batch, merge_record, MergeBatchResult, MergeDecision, RejectedRecord, SyncStore,
};
pub use validate::{
    validate_record, SyncValidationError, MAX_DEVICE_ID_BYTES, MAX_ENTITY_ID_BYTES, MAX_KIND_BYTES,
    MAX_PAYLOAD_BYTES, MAX_PAYLOAD_DEPTH, MAX_WALL_MS,
};

pub const SYNC_PROFILE_SCHEMA_VERSION: u32 = 2;

/// Hybrid Logical Clock stamp. The derived order compares `wall_ms`, then
/// `counter`, then `device_id`, so the field order here is part of the contract.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Hlc {
    pub wall_ms: u64,
    pub counter: u32,
    pub device_id: String,
}

impl Hlc {
    /// Stamp for a local change. Strictly after `self`, even if the wall clock
    /// stalled or went backwards.
    pub fn tick(&self, now_ms: u64, device_id: &str) -> Self {
        let wall_ms = self.wall_ms.max(now_ms.min(MAX_WALL_MS));
        Self::after(wall_ms, self.counter_at(wall_ms), device_id)
    }

    /// Local clock after seeing `remote`. Strictly after both stamps. Only feed
    /// it stamps from records that passed [`validate_record`].
    pub fn receive(&self, remote: &Self, now_ms: u64, device_id: &str) -> Self {
        let wall_ms = self
            .wall_ms
            .max(remote.wall_ms)
            .max(now_ms)
            .min(MAX_WALL_MS);
        let seen = [self, remote]
            .into_iter()
            .filter_map(|stamp| stamp.counter_at(wall_ms))
            .max();
        Self::after(wall_ms, seen, device_id)
    }

    /// The counter a stamp at `wall_ms` must exceed. A stamp beyond
    /// [`MAX_WALL_MS`] counts as saturated, so clamping it never rewinds.
    fn counter_at(&self, wall_ms: u64) -> Option<u32> {
        if self.wall_ms > MAX_WALL_MS {
            Some(u32::MAX)
        } else {
            (self.wall_ms == wall_ms).then_some(self.counter)
        }
    }

    /// The first stamp at `wall_ms` after counter `seen`. A full counter carries
    /// into the next millisecond, and stays at `(MAX_WALL_MS, u32::MAX)` when
    /// there is none. [`validate_record`] rejects that saturated stamp.
    fn after(wall_ms: u64, seen: Option<u32>, device_id: &str) -> Self {
        let (wall_ms, counter) = match seen.map(|counter| counter.checked_add(1)) {
            None => (wall_ms, 0),
            Some(Some(counter)) => (wall_ms, counter),
            Some(None) if wall_ms < MAX_WALL_MS => (wall_ms + 1, 0),
            Some(None) => (MAX_WALL_MS, u32::MAX),
        };
        Self {
            wall_ms,
            counter,
            device_id: device_id.to_owned(),
        }
    }
}

/// What a record describes. A kind this build does not know is kept as
/// [`SyncEntityKind::Unknown`] so it can be stored and relayed unchanged.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum SyncEntityKind {
    CustomWord,
    ReplacementRule,
    Snippet,
    AppRule,
    EnabledPack,
    ToneProfile,
    /// One scalar preference per record (`spoken_punctuation`,
    /// `voice_commands`, `format_text`, `remove_fillers`, `remove_stutters`,
    /// `auto_paragraphs`, `speech_language`, `indic_settings`, `polish_preset`,
    /// ...). Never a whole settings object: that would lose concurrent edits.
    WritingSetting,
    Unknown(String),
}

impl SyncEntityKind {
    pub fn as_str(&self) -> &str {
        match self {
            Self::CustomWord => "custom_word",
            Self::ReplacementRule => "replacement_rule",
            Self::Snippet => "snippet",
            Self::AppRule => "app_rule",
            Self::EnabledPack => "enabled_pack",
            Self::ToneProfile => "tone_profile",
            Self::WritingSetting => "writing_setting",
            Self::Unknown(kind) => kind,
        }
    }

    pub fn from_wire(kind: &str) -> Self {
        match kind {
            "custom_word" => Self::CustomWord,
            "replacement_rule" => Self::ReplacementRule,
            "snippet" => Self::Snippet,
            "app_rule" => Self::AppRule,
            "enabled_pack" => Self::EnabledPack,
            "tone_profile" => Self::ToneProfile,
            "writing_setting" => Self::WritingSetting,
            other => Self::Unknown(other.to_owned()),
        }
    }
}

impl fmt::Display for SyncEntityKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for SyncEntityKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for SyncEntityKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::from_wire(&String::deserialize(deserializer)?))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SyncKey {
    pub kind: SyncEntityKind,
    pub id: String,
}

/// One entity's latest state. A deletion is a record too (`tombstone`, no
/// payload) and must be kept, or an offline peer would bring the entity back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncRecord {
    pub schema_version: u32,
    pub kind: SyncEntityKind,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
    pub hlc: Hlc,
    pub tombstone: bool,
    /// Envelope fields added by a newer schema, preserved as received.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl SyncRecord {
    pub fn key(&self) -> SyncKey {
        SyncKey {
            kind: self.kind.clone(),
            id: self.id.clone(),
        }
    }
}

#[cfg(test)]
#[path = "sync_profile_tests.rs"]
mod tests;
