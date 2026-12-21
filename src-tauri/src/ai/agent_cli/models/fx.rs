//! fx model-list parsing.

use super::super::output::{extract_json_payload, fx_error_code, map_fx_error_code};
use super::{humanize_cli_model_id, named_cli_default, AgentCliModel};
use crate::ai::error::{AiProviderError, MappedAiProviderError};
use serde_json::Value;

/// Parse `fx models --json`. fx always exposes `ids`; newer versions may add
/// a parallel `models` array with display names and supported efforts. The id
/// is the exact selector `FX_MODEL` accepts for one process.
pub(in crate::ai::agent_cli) fn parse_fx_models(
    stdout: &[u8],
) -> Result<Vec<AgentCliModel>, MappedAiProviderError> {
    let text = String::from_utf8_lossy(stdout);
    let payload = extract_json_payload(&text).unwrap_or(text.trim());
    let value: Value = serde_json::from_str(payload)
        .map_err(|_| MappedAiProviderError::new(AiProviderError::BadResponse))?;
    if let Some(code) = value
        .get("code")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|code| !code.is_empty())
        .or_else(|| fx_error_code(&value))
    {
        return Err(map_fx_error_code(code));
    }
    if value.get("kind").and_then(Value::as_str) != Some("models") {
        return Err(MappedAiProviderError::new(AiProviderError::BadResponse));
    }
    let ids = value
        .get("ids")
        .and_then(Value::as_array)
        .ok_or_else(|| MappedAiProviderError::new(AiProviderError::BadResponse))?;
    let details = value.get("models").and_then(Value::as_array);
    let mut result = vec![named_cli_default("fx", None, None)];
    result.extend(ids.iter().filter_map(|id_value| {
        let id = id_value.as_str()?.trim();
        if id.is_empty() {
            return None;
        }
        let detail = details.and_then(|entries| {
            entries
                .iter()
                .find(|entry| entry.get("id").and_then(Value::as_str) == Some(id))
        });
        let short_id = id.rsplit('/').next().unwrap_or(id);
        let name = detail
            .and_then(|entry| entry.get("name"))
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| humanize_cli_model_id(short_id));
        let reasoning = detail
            .and_then(|entry| entry.get("efforts"))
            .and_then(Value::as_array)
            .is_some_and(|efforts| !efforts.is_empty());
        let source_provider = id
            .split_once('/')
            .map(|(provider, _)| provider.to_string())
            .filter(|provider| !provider.is_empty());
        Some(AgentCliModel {
            id: id.to_string(),
            name,
            recommended: false,
            reasoning,
            context_window: None,
            source_provider,
            cli_default: false,
        })
    }));
    if result.len() == 1 && ids.is_empty() {
        return Err(MappedAiProviderError::new(AiProviderError::BadResponse));
    }
    Ok(result)
}
