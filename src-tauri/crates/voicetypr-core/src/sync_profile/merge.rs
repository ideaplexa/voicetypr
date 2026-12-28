//! Last-writer-wins merge. The winner is the maximum under a total order on
//! record content, so merging is commutative, associative and idempotent.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::{validate_record, SyncKey, SyncRecord, SyncValidationError};

/// A replica's records, deletions included.
pub type SyncStore = BTreeMap<SyncKey, SyncRecord>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeDecision {
    /// Store the incoming record.
    TakeIncoming,
    /// The local record already wins.
    KeepLocal,
    /// Same content: nothing to do.
    Identical,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedRecord {
    /// Position in the incoming batch.
    pub index: usize,
    pub key: SyncKey,
    pub error: SyncValidationError,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MergeBatchResult {
    pub records: SyncStore,
    /// Entities whose stored record changed.
    pub changed: BTreeSet<SyncKey>,
    pub rejected: Vec<RejectedRecord>,
}

/// JSON with object keys sorted, independent of `serde_json`'s map ordering.
pub(super) fn canonical_json(value: &Value) -> String {
    fn write(value: &Value, out: &mut String) {
        match value {
            Value::Object(map) => {
                let mut entries: Vec<_> = map.iter().collect();
                entries.sort_by_key(|(key, _)| *key);
                out.push('{');
                for (index, (key, child)) in entries.into_iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    out.push_str(&Value::from(key.as_str()).to_string());
                    out.push(':');
                    write(child, out);
                }
                out.push('}');
            }
            Value::Array(items) => {
                out.push('[');
                for (index, child) in items.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    write(child, out);
                }
                out.push(']');
            }
            scalar => out.push_str(&scalar.to_string()),
        }
    }
    let mut out = String::new();
    write(value, &mut out);
    out
}

fn content(record: &SyncRecord) -> (Option<String>, Vec<(&str, String)>) {
    (
        record.payload.as_ref().map(canonical_json),
        record
            .extra
            .iter()
            .map(|(key, value)| (key.as_str(), canonical_json(value)))
            .collect(),
    )
}

/// Later stamp wins. Equal stamps (which a correct clock never issues twice)
/// prefer deletion, then the newer schema, then the higher canonical JSON.
fn precedence(left: &SyncRecord, right: &SyncRecord) -> Ordering {
    left.hlc
        .cmp(&right.hlc)
        .then_with(|| left.tombstone.cmp(&right.tombstone))
        .then_with(|| left.schema_version.cmp(&right.schema_version))
        .then_with(|| content(left).cmp(&content(right)))
}

/// Decides between the stored record and an incoming one for the same entity.
/// Only `incoming` is validated; `local` must have come through this function.
pub fn merge_record(
    local: Option<&SyncRecord>,
    incoming: &SyncRecord,
) -> Result<MergeDecision, SyncValidationError> {
    validate_record(incoming)?;
    let Some(local) = local else {
        return Ok(MergeDecision::TakeIncoming);
    };
    if local.kind != incoming.kind || local.id != incoming.id {
        return Err(SyncValidationError::KeyMismatch);
    }
    Ok(match precedence(incoming, local) {
        Ordering::Greater => MergeDecision::TakeIncoming,
        Ordering::Less => MergeDecision::KeepLocal,
        Ordering::Equal => MergeDecision::Identical,
    })
}

/// Folds a batch into a copy of `local`. An invalid record is reported and
/// skipped without holding back the rest.
pub fn merge_batch(local: &SyncStore, incoming: &[SyncRecord]) -> MergeBatchResult {
    let mut records = local.clone();
    let mut changed = BTreeSet::new();
    let mut rejected = Vec::new();
    for (index, record) in incoming.iter().enumerate() {
        let key = record.key();
        match merge_record(records.get(&key), record) {
            Ok(MergeDecision::TakeIncoming) => {
                changed.insert(key.clone());
                records.insert(key, record.clone());
            }
            Ok(MergeDecision::KeepLocal | MergeDecision::Identical) => {}
            Err(error) => rejected.push(RejectedRecord { index, key, error }),
        }
    }
    MergeBatchResult {
        records,
        changed,
        rejected,
    }
}
