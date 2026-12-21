//! Antigravity model-list parsing.

use super::super::output::{
    agy_output_has_auth_required, extract_json_payload, map_agy_error_message,
};
use super::super::policy::AGY_SPEC;
use super::{humanize_cli_model_id, named_cli_default, AgentCliModel};
use crate::ai::error::{AiProviderError, MappedAiProviderError};
use serde_json::Value;
use std::collections::HashSet;

fn valid_agy_model_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && !id.starts_with('-')
        && !id.contains("://")
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '/'))
}

fn agy_row_model(row: &Value) -> Option<AgentCliModel> {
    if let Some(id) = row
        .as_str()
        .map(str::trim)
        .filter(|id| valid_agy_model_id(id))
    {
        return Some(AgentCliModel {
            id: id.to_string(),
            name: humanize_cli_model_id(id),
            recommended: false,
            reasoning: false,
            context_window: None,
            source_provider: None,
            cli_default: false,
        });
    }
    let id = ["id", "model", "slug"]
        .into_iter()
        .find_map(|key| row.get(key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|id| valid_agy_model_id(id))?;
    let name = ["label", "name", "displayName", "display_name"]
        .into_iter()
        .find_map(|key| row.get(key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| humanize_cli_model_id(id));
    let reasoning = row
        .get("efforts")
        .and_then(Value::as_array)
        .is_some_and(|efforts| !efforts.is_empty())
        || row
            .get("supportedEfforts")
            .and_then(Value::as_array)
            .is_some_and(|efforts| !efforts.is_empty())
        || row
            .get("adjustable")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        || id.rsplit('-').next().is_some_and(|suffix| {
            matches!(suffix, "none" | "low" | "medium" | "high" | "xhigh" | "max")
        });
    Some(AgentCliModel {
        id: id.to_string(),
        name,
        recommended: false,
        reasoning,
        context_window: None,
        source_provider: None,
        cli_default: false,
    })
}

fn agy_json_models(value: &Value) -> Option<Vec<AgentCliModel>> {
    let rows = if let Some(rows) = value.as_array() {
        rows
    } else {
        value
            .pointer("/command/data/models")
            .or_else(|| value.get("models"))
            .or_else(|| value.pointer("/data/models"))?
            .as_array()?
    };
    let mut seen = HashSet::new();
    let mut models = Vec::new();
    for row in rows {
        if let Some(model) = agy_row_model(row) {
            if seen.insert(model.id.clone()) {
                models.push(model);
            }
        }
    }
    Some(models)
}

fn agy_plain_row(line: &str) -> Option<AgentCliModel> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let lower = line.to_ascii_lowercase();
    if lower.contains("fetching")
        || line
            .chars()
            .next()
            .is_some_and(|ch| "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏".contains(ch))
        || lower.starts_with("available models")
        || lower.starts_with("error")
        || lower.starts_with("warning")
        || agy_output_has_auth_required(&lower)
    {
        return None;
    }
    let (id, label) = if let Some((id, label)) = line.split_once('\t') {
        (id.trim(), Some(label.trim()))
    } else if let Some((id, label)) = line.split_once("  ") {
        (id.trim(), Some(label.trim()))
    } else {
        (line, None)
    };
    if !valid_agy_model_id(id) {
        return None;
    }
    let label = label.filter(|label| !label.is_empty());
    Some(AgentCliModel {
        id: id.to_string(),
        name: label
            .map(str::to_string)
            .unwrap_or_else(|| humanize_cli_model_id(id)),
        recommended: false,
        reasoning: id.rsplit('-').next().is_some_and(|suffix| {
            matches!(suffix, "none" | "low" | "medium" | "high" | "xhigh" | "max")
        }),
        context_window: None,
        source_provider: None,
        cli_default: false,
    })
}

/// Parse `agy --output-format json models`, whose machine envelope nests rows
/// under `command.data.models`, with a tabular stdout fallback for older CLI
/// versions. No row text is ever surfaced as an error.
pub(in crate::ai::agent_cli) fn parse_agy_models(
    stdout: &[u8],
) -> Result<Vec<AgentCliModel>, MappedAiProviderError> {
    let text = String::from_utf8_lossy(stdout);
    if agy_output_has_auth_required(&text) {
        return Err(MappedAiProviderError::new(
            AiProviderError::CliAuthRequired(AGY_SPEC.login_command),
        ));
    }
    let mut models = None;
    let payload = extract_json_payload(&text).unwrap_or(text.trim());
    if let Ok(value) = serde_json::from_str::<Value>(payload) {
        let failed = value
            .get("error")
            .and_then(Value::as_str)
            .is_some_and(|error| !error.trim().is_empty())
            || value
                .get("status")
                .and_then(Value::as_str)
                .is_some_and(|status| status != "SUCCESS");
        if failed {
            let message = value
                .get("error")
                .and_then(Value::as_str)
                .filter(|error| !error.trim().is_empty())
                .or_else(|| value.get("status").and_then(Value::as_str))
                .unwrap_or("error");
            return Err(map_agy_error_message(message));
        }
        models = agy_json_models(&value);
    }
    let mut seen = HashSet::new();
    let rows = models.unwrap_or_else(|| {
        text.lines()
            .filter_map(agy_plain_row)
            .filter(|model| seen.insert(model.id.clone()))
            .collect()
    });
    if rows.is_empty() {
        return Err(MappedAiProviderError::new(AiProviderError::BadResponse));
    }
    let mut result = vec![named_cli_default("Antigravity", None, None)];
    result.extend(rows);
    Ok(result)
}
