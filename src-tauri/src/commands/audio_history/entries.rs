use super::super::*;

const RETRANSCRIPTION_SESSION_MARKER_FIELD: &str = "retranscription_session_marker";

const RETRANSCRIPTION_FAILURE_DETAIL_FIELD: &str = "failure_detail";

const STALE_RETRANSCRIPTION_FAILURE_TEXT: &str = "Retranscription interrupted before completion";

static RETRANSCRIPTION_SESSION_MARKER: Lazy<Uuid> = Lazy::new(Uuid::new_v4);

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptionStatus {
    InProgress,
    Completed,
    Failed,
}

impl TranscriptionStatus {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }

    fn from_str(value: &str) -> Option<Self> {
        match value {
            "in_progress" => Some(Self::InProgress),
            "completed" => Some(Self::Completed),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

pub(super) fn current_retranscription_session_marker() -> String {
    RETRANSCRIPTION_SESSION_MARKER.to_string()
}

pub(super) fn transcription_status_value(status: TranscriptionStatus) -> serde_json::Value {
    serde_json::Value::String(status.as_str().to_string())
}

fn normalize_transcription_status(status: Option<TranscriptionStatus>) -> TranscriptionStatus {
    status.unwrap_or(TranscriptionStatus::Completed)
}

fn parse_transcription_status(value: Option<&serde_json::Value>) -> Option<TranscriptionStatus> {
    value
        .and_then(serde_json::Value::as_str)
        .and_then(TranscriptionStatus::from_str)
}

fn should_replace_placeholder_text(text: Option<&str>) -> bool {
    text.map(|text| text.is_empty() || text == "In progress...")
        .unwrap_or(true)
}

pub(super) fn apply_retranscription_status(
    map: &mut serde_json::Map<String, serde_json::Value>,
    status: Option<TranscriptionStatus>,
) -> TranscriptionStatus {
    let effective_status = normalize_transcription_status(status);
    map.insert(
        "status".to_string(),
        transcription_status_value(effective_status),
    );
    map.insert(
        "is_retranscription".to_string(),
        serde_json::Value::Bool(true),
    );

    match effective_status {
        TranscriptionStatus::InProgress => {
            map.insert(
                RETRANSCRIPTION_SESSION_MARKER_FIELD.to_string(),
                serde_json::Value::String(current_retranscription_session_marker()),
            );
        }
        TranscriptionStatus::Completed | TranscriptionStatus::Failed => {
            map.remove(RETRANSCRIPTION_SESSION_MARKER_FIELD);
        }
    }

    effective_status
}

pub(in crate::commands::audio) fn sync_retranscription_failure_metadata(
    map: &mut serde_json::Map<String, serde_json::Value>,
    status: TranscriptionStatus,
    text: &str,
) {
    match status {
        TranscriptionStatus::Completed | TranscriptionStatus::InProgress => {
            map.remove("error_kind");
            map.remove("error_detail");
            map.remove("error_body");
            map.remove("can_retry_from_history");
        }
        TranscriptionStatus::Failed => {
            map.remove("error_kind");
            map.remove("error_body");
            map.insert(
                "error_detail".to_string(),
                serde_json::Value::String(text.to_string()),
            );
            if map.contains_key("recording_file") {
                map.insert(
                    "can_retry_from_history".to_string(),
                    serde_json::Value::Bool(true),
                );
            } else {
                map.remove("can_retry_from_history");
            }
        }
    }
}

pub(crate) fn reconcile_transcription_history_entry(
    entry: serde_json::Value,
    current_session_marker: &str,
) -> serde_json::Value {
    let Some(original) = entry.as_object() else {
        return entry;
    };

    let status = match original.get("status") {
        Some(status_value) => parse_transcription_status(Some(status_value)),
        None => None,
    };

    match status {
        None => {
            if original.contains_key("status") {
                return entry;
            }

            let mut reconciled = entry.clone();
            if let Some(map) = reconciled.as_object_mut() {
                map.insert(
                    "status".to_string(),
                    transcription_status_value(TranscriptionStatus::Completed),
                );
                map.remove(RETRANSCRIPTION_SESSION_MARKER_FIELD);
            }
            reconciled
        }
        Some(TranscriptionStatus::InProgress) => {
            let is_retranscription = original
                .get("is_retranscription")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
                || original
                    .get("source_recording_id")
                    .and_then(serde_json::Value::as_str)
                    .is_some();

            if !is_retranscription {
                return entry;
            }

            let stored_marker = original
                .get(RETRANSCRIPTION_SESSION_MARKER_FIELD)
                .and_then(serde_json::Value::as_str);

            if stored_marker == Some(current_session_marker) {
                return entry;
            }

            let mut reconciled = entry.clone();
            if let Some(map) = reconciled.as_object_mut() {
                if should_replace_placeholder_text(
                    map.get("text").and_then(serde_json::Value::as_str),
                ) {
                    map.insert(
                        "text".to_string(),
                        serde_json::Value::String(STALE_RETRANSCRIPTION_FAILURE_TEXT.to_string()),
                    );
                }
                map.insert(
                    "status".to_string(),
                    transcription_status_value(TranscriptionStatus::Failed),
                );
                map.remove(RETRANSCRIPTION_SESSION_MARKER_FIELD);
                map.insert(
                    RETRANSCRIPTION_FAILURE_DETAIL_FIELD.to_string(),
                    serde_json::json!({
                        "kind": "stale_retranscription_session",
                        "current_session_marker": current_session_marker,
                        "stale_session_marker": stored_marker,
                    }),
                );
            }
            reconciled
        }
        Some(TranscriptionStatus::Completed) | Some(TranscriptionStatus::Failed) => entry,
    }
}

pub(crate) fn page_history_keys(mut keys: Vec<String>, limit: usize) -> Vec<String> {
    keys.sort_unstable_by(|a, b| crate::commands::history_index::compare_history_keys(a, b));
    keys.truncate(limit);
    keys
}

pub(crate) fn is_duplicate_transcription(
    latest_key: &str,
    latest: &serde_json::Value,
    text: &str,
    model: &str,
    pre_edit_text: Option<&str>,
    now: chrono::DateTime<chrono::Utc>,
) -> bool {
    // A take scratched down to nothing, or to the same words as the last one,
    // still carries its own recoverable text.
    let same_pre_edit = latest
        .pointer("/writing/pre_edit_text")
        .and_then(serde_json::Value::as_str)
        == pre_edit_text;
    if text.is_empty() || !same_pre_edit {
        return false;
    }
    let same_text = latest
        .get("text")
        .and_then(|x| x.as_str())
        .map(|s| s == text)
        .unwrap_or(false);
    let same_model = latest
        .get("model")
        .and_then(|x| x.as_str())
        .map(|s| s == model)
        .unwrap_or(false);
    let within_window = chrono::DateTime::parse_from_rfc3339(latest_key)
        .ok()
        .and_then(|t| {
            t.with_timezone(&chrono::Utc)
                .signed_duration_since(now)
                .num_seconds()
                .checked_abs()
        })
        .map(|secs| secs <= 2)
        .unwrap_or(false);

    same_text && same_model && within_window
}
