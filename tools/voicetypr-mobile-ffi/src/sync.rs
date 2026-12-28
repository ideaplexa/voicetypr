//! C ABI over `voicetypr_core::sync_profile`. Validation, migration IDs, clock
//! and merge rules all live in the core; this module only maps JSON to it.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_char;

use serde::{Deserialize, Serialize};
use voicetypr_core::app_rules::AppFormattingRule;
use voicetypr_core::library_terms::{CustomWord, TextReplacementRule};
use voicetypr_core::snippets::Snippet;
use voicetypr_core::sync_profile::{
    app_rule_id, custom_word_id, enabled_pack_id, merge_batch, replacement_rule_id, snippet_id,
    tone_profile_id, validate_record, writing_setting_id, Hlc, RejectedRecord, SyncEntityKind,
    SyncKey, SyncRecord, SyncStore, SyncValidationError, MAX_WALL_MS, SYNC_PROFILE_SCHEMA_VERSION,
};

use crate::{ffi_value, parse_input, to_value};

const ERROR_INVALID_STAMP: &str = "invalid_stamp";

#[derive(Deserialize)]
struct MergeInput {
    local: Vec<SyncRecord>,
    incoming: Vec<SyncRecord>,
}

#[derive(Serialize)]
struct Rejection {
    index: usize,
    reason: &'static str,
}

#[derive(Serialize)]
struct MergeOutput {
    records: Vec<SyncRecord>,
    applied: Vec<SyncKey>,
    unchanged: Vec<SyncKey>,
    rejected: Vec<Rejection>,
    local_rejected: Vec<Rejection>,
}

/// Input for [`voicetypr_core_sync_entity_id`].
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum EntityInput {
    CustomWord { word: CustomWord },
    ReplacementRule { rule: TextReplacementRule },
    Snippet { snippet: Snippet },
    AppRule { rule: AppFormattingRule },
    EnabledPack { pack_id: String },
    ToneProfile { app_or_domain: String },
    WritingSetting { field_key: String },
}

#[derive(Deserialize)]
struct AdvanceInput {
    local: Hlc,
    #[serde(default)]
    remote: Option<Hlc>,
    now_ms: u64,
    device_id: String,
}

/// Wire code for a validation error. The forbidden term is deliberately dropped.
fn reason(error: SyncValidationError) -> &'static str {
    use SyncValidationError as Error;
    match error {
        Error::ZeroSchemaVersion => "zero_schema_version",
        Error::InvalidKind => "invalid_kind",
        Error::InvalidEntityId => "invalid_entity_id",
        Error::InvalidDeviceId => "invalid_device_id",
        Error::WallClockOutOfRange => "wall_clock_out_of_range",
        Error::TombstoneWithPayload => "tombstone_with_payload",
        Error::MissingPayload => "missing_payload",
        Error::PayloadTooDeep => "payload_too_deep",
        Error::PayloadTooLarge => "payload_too_large",
        Error::ForbiddenKey { .. } => "forbidden_key",
        Error::KeyMismatch => "key_mismatch",
    }
}

fn rejections(rejected: Vec<RejectedRecord>) -> Vec<Rejection> {
    rejected
        .into_iter()
        .map(|item| Rejection {
            index: item.index,
            reason: reason(item.error),
        })
        .collect()
}

/// `local` goes through the core merge too: `merge_record` trusts the stored
/// record, and this folds duplicate keys deterministically.
fn merge(input: MergeInput) -> MergeOutput {
    let local = merge_batch(&SyncStore::new(), &input.local);
    let merged = merge_batch(&local.records, &input.incoming);
    let refused: BTreeSet<usize> = merged.rejected.iter().map(|item| item.index).collect();
    let unchanged: BTreeSet<SyncKey> = input
        .incoming
        .iter()
        .enumerate()
        .filter(|(index, _)| !refused.contains(index))
        .map(|(_, record)| record.key())
        .filter(|key| !merged.changed.contains(key))
        .collect();
    MergeOutput {
        records: merged.records.into_values().collect(),
        applied: merged.changed.into_iter().collect(),
        unchanged: unchanged.into_iter().collect(),
        rejected: rejections(merged.rejected),
        local_rejected: rejections(local.rejected),
    }
}

fn entity_id(input: &EntityInput) -> String {
    match input {
        EntityInput::CustomWord { word } => custom_word_id(word),
        EntityInput::ReplacementRule { rule } => replacement_rule_id(rule),
        EntityInput::Snippet { snippet } => snippet_id(snippet),
        EntityInput::AppRule { rule } => app_rule_id(rule),
        EntityInput::EnabledPack { pack_id } => enabled_pack_id(pack_id),
        EntityInput::ToneProfile { app_or_domain } => tone_profile_id(app_or_domain),
        EntityInput::WritingSetting { field_key } => writing_setting_id(field_key),
    }
}

/// The core clock only accepts stamps that passed record validation: an out of
/// range one would saturate the local clock for good. Check through the core
/// with a minimal deletion record.
fn check_stamp(stamp: &Hlc) -> Result<(), &'static str> {
    validate_record(&SyncRecord {
        schema_version: SYNC_PROFILE_SCHEMA_VERSION,
        kind: SyncEntityKind::WritingSetting,
        id: "stamp".to_owned(),
        payload: None,
        hlc: stamp.clone(),
        tombstone: true,
        extra: BTreeMap::new(),
    })
    .map_err(|_| ERROR_INVALID_STAMP)
}

fn advance(input: AdvanceInput) -> Result<Hlc, &'static str> {
    if input.now_ms > MAX_WALL_MS {
        return Err(ERROR_INVALID_STAMP);
    }
    check_stamp(&input.local)?;
    if let Some(remote) = &input.remote {
        check_stamp(remote)?;
    }
    let next = match &input.remote {
        Some(remote) => input.local.receive(remote, input.now_ms, &input.device_id),
        None => input.local.tick(input.now_ms, &input.device_id),
    };
    // Rejects a bad `device_id` and an exhausted clock.
    check_stamp(&next)?;
    Ok(next)
}

/// Validate one `SyncRecord`: `{"valid": true}` or
/// `{"valid": false, "reason": "<code>"}`.
#[no_mangle]
pub extern "C" fn voicetypr_core_sync_validate_record(record_json: *const c_char) -> *mut c_char {
    ffi_value(|| {
        let record: SyncRecord = parse_input(record_json)?;
        Ok(match validate_record(&record) {
            Ok(()) => serde_json::json!({ "valid": true }),
            Err(error) => serde_json::json!({ "valid": false, "reason": reason(error) }),
        })
    })
}

/// Merge `{"local": [...], "incoming": [...]}` with the core last-writer-wins
/// rules. Records and keys come back sorted by kind, then id.
#[no_mangle]
pub extern "C" fn voicetypr_core_sync_merge_batch(input_json: *const c_char) -> *mut c_char {
    ffi_value(|| to_value(&merge(parse_input(input_json)?)))
}

/// Deterministic migration ID for one local entry, as `{"id": "..."}`.
#[no_mangle]
pub extern "C" fn voicetypr_core_sync_entity_id(input_json: *const c_char) -> *mut c_char {
    ffi_value(|| {
        let input: EntityInput = parse_input(input_json)?;
        Ok(serde_json::json!({ "id": entity_id(&input) }))
    })
}

/// Next Hybrid Logical Clock stamp: `tick` without `remote`, else `receive`.
#[no_mangle]
pub extern "C" fn voicetypr_core_sync_hlc_advance(input_json: *const c_char) -> *mut c_char {
    ffi_value(|| to_value(&advance(parse_input(input_json)?)?))
}
