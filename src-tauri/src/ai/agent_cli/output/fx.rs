//! fx machine-error classification.

use super::super::policy::FX_SPEC;
use super::super::process::sanitize_cli_error;
use crate::ai::error::{AiProviderError, MappedAiProviderError};

/// fx's machine error names are stable, content-free codes. Map broad classes
/// to actionable fixed guidance; never quote stderr or model text here because
/// either can echo private input or local paths.
pub(in crate::ai::agent_cli) fn map_fx_error_code(code: &str) -> MappedAiProviderError {
    let normalized = code.to_ascii_lowercase();
    if normalized.contains("auth")
        || normalized.contains("oauth")
        || normalized.contains("credential")
        || normalized.contains("login")
        || normalized.contains("unauthorized")
    {
        return MappedAiProviderError::new(AiProviderError::CliAuthRequired(FX_SPEC.login_command));
    }
    if normalized.contains("rate")
        || normalized.contains("quota")
        || normalized.contains("daily_limit")
    {
        return MappedAiProviderError::new(AiProviderError::RateLimited);
    }
    if normalized.contains("model")
        && [
            "invalid",
            "notfound",
            "not_found",
            "unknown",
            "unsupported",
            "retired",
            "deprecated",
        ]
        .iter()
        .any(|needle| normalized.contains(needle))
    {
        return MappedAiProviderError::new(AiProviderError::InvalidModel);
    }
    let detail = sanitize_cli_error(code);
    let machine_code = detail.len() <= 80
        && detail
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_');
    let message = if machine_code {
        format!("fx could not complete Polish ({detail})")
    } else {
        "fx could not complete Polish.".to_string()
    };
    MappedAiProviderError::new(AiProviderError::AgentCli(message))
}
