use reqwest::{header::HeaderMap, StatusCode};
use std::borrow::Cow;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AiProviderError {
    #[error("missing API key")]
    MissingApiKey,
    #[error("invalid API key")]
    InvalidApiKey,
    #[error("invalid model")]
    InvalidModel,
    #[error("unsupported provider")]
    UnsupportedProvider,
    #[error("timed out")]
    Timeout,
    #[error("canceled")]
    Canceled,
    #[error("rate limited")]
    RateLimited,
    #[error("service unavailable")]
    ServiceUnavailable,
    #[error("network error")]
    Network,
    #[error("bad response")]
    BadResponse,
    #[error("internal error")]
    Internal,
    /// Local-Only Mode or organization policy; nothing was sent.
    #[error("blocked by policy")]
    PolicyBlocked,
    #[error("{0}")]
    OutputGuard(super::output_guard::OutputGuardReason),
    /// A local agent-CLI requires interactive sign-in. The string is a static,
    /// curated login command hint owned by Voicetypr (for example `fx login`),
    /// never subprocess output, so it is safe to persist and surface.
    #[error("sign in required")]
    CliAuthRequired(&'static str),
    /// A local agent-CLI is installed but too old for Voicetypr's isolation
    /// contract. The string is a static curated update command owned by
    /// Voicetypr, never subprocess output, so it is safe to persist and surface.
    #[error("update required")]
    CliOutdated(&'static str),
    /// A local agent-CLI (e.g. Claude Code, pi, omp) reported a fatal outcome
    /// carrying its OWN message (e.g. "Not logged in · Please run /login").
    /// Surfaced verbatim to the user so the exact fix comes from the CLI itself,
    /// and it is never returned as polished text (parse_claude_json /
    /// parse_pi_jsonl map it to Err).
    #[error("{0}")]
    AgentCli(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MappedAiProviderError {
    pub error: AiProviderError,
    pub retry_after: Option<Duration>,
    /// The provider rejected the request specifically because of its fast
    /// service tier. Only meaningful when the request used fast mode; callers
    /// retry once at standard speed.
    pub fast_mode_refused: bool,
}

impl MappedAiProviderError {
    pub(crate) fn new(error: AiProviderError) -> Self {
        Self {
            error,
            retry_after: None,
            fast_mode_refused: false,
        }
    }

    fn with_fast_mode_refused(mut self) -> Self {
        self.fast_mode_refused = true;
        self
    }
}

/// Whether an HTTP rejection is a fast-tier refusal rather than a real request
/// error: OpenAI 400s on an unknown `service_tier`, Anthropic 400/403s when the
/// speed field is invalid or not permitted for the account, and 429/529 when
/// the fast tier itself is rate-limited or over capacity. Auth failures never
/// match, so a bad key cannot silently downgrade to standard speed.
fn is_fast_mode_refusal(status: StatusCode, body: &str) -> bool {
    let body = body.to_ascii_lowercase();
    if body.contains("api_key_invalid")
        || body.contains("api key")
        || body.contains("authentication")
        || body.contains("unauthorized")
    {
        return false;
    }
    match status.as_u16() {
        400 | 403 => {
            body.contains("service_tier") || body.contains("fast") || body.contains("speed")
        }
        429 | 529 => body.contains("fast") || body.contains("speed"),
        _ => false,
    }
}

pub fn user_facing_message(error: &AiProviderError) -> Cow<'static, str> {
    match error {
        AiProviderError::MissingApiKey => Cow::Borrowed("missing API key"),
        AiProviderError::InvalidApiKey => Cow::Borrowed("invalid API key"),
        AiProviderError::InvalidModel => Cow::Borrowed("invalid model"),
        AiProviderError::UnsupportedProvider => Cow::Borrowed("unsupported provider"),
        AiProviderError::Timeout => Cow::Borrowed("timed out"),
        AiProviderError::Canceled => Cow::Borrowed("canceled"),
        AiProviderError::RateLimited => Cow::Borrowed("rate limited"),
        AiProviderError::ServiceUnavailable => Cow::Borrowed("service unavailable"),
        AiProviderError::Network => Cow::Borrowed("network error"),
        AiProviderError::BadResponse => Cow::Borrowed("bad response"),
        AiProviderError::Internal => Cow::Borrowed("internal error"),
        AiProviderError::PolicyBlocked => {
            Cow::Borrowed(crate::enterprise_policy::CLOUD_POLISH_BLOCKED)
        }
        AiProviderError::OutputGuard(reason) => Cow::Borrowed(reason.code()),
        AiProviderError::CliAuthRequired(login_command) => {
            Cow::Owned(format!("Sign in required — run {login_command}"))
        }
        AiProviderError::CliOutdated(update_command) => {
            Cow::Owned(format!("Update required — run {update_command}"))
        }
        // Surface the CLI's OWN message verbatim so the user learns the exact
        // fix from the CLI itself (claude/pi/omp each print their own guidance).
        AiProviderError::AgentCli(message) => Cow::Owned(message.clone()),
    }
}

/// Content-free diagnostics for logs, history and other persisted output.
/// CLI messages may echo transcripts, prompts or paths; only the transient
/// user-facing error surface may use `user_facing_message` for those errors.
pub fn persisted_message(error: &AiProviderError) -> Cow<'static, str> {
    match error {
        AiProviderError::AgentCli(_) => Cow::Borrowed("agent CLI error"),
        _ => user_facing_message(error),
    }
}

pub(crate) fn map_http_status(
    status: StatusCode,
    body: Option<&str>,
    headers: Option<&HeaderMap>,
) -> MappedAiProviderError {
    let body = body.unwrap_or_default().to_ascii_lowercase();
    let error = match status.as_u16() {
        401 | 403 => AiProviderError::InvalidApiKey,
        400 if body.contains("api_key_invalid") || body.contains("api key not valid") => {
            AiProviderError::InvalidApiKey
        }
        429 => AiProviderError::RateLimited,
        // Request Timeout and Too Early are transient retry cases.
        408 | 425 => AiProviderError::ServiceUnavailable,
        400 | 404 if body.contains("model") => AiProviderError::InvalidModel,
        500..=599 => AiProviderError::ServiceUnavailable,
        _ => AiProviderError::BadResponse,
    };
    let mut mapped = MappedAiProviderError {
        error,
        retry_after: headers.and_then(retry_after_from_headers),
        fast_mode_refused: false,
    };
    if is_fast_mode_refusal(status, &body) {
        mapped = mapped.with_fast_mode_refused();
    }
    mapped
}

pub(crate) fn map_reqwest_error(error: &reqwest::Error) -> AiProviderError {
    if error.is_timeout() {
        return AiProviderError::Timeout;
    }
    if error.is_connect() || error.is_request() {
        return AiProviderError::Network;
    }
    AiProviderError::Network
}

pub(crate) fn map_genai_error(error: &genai::Error) -> MappedAiProviderError {
    match error {
        genai::Error::RequiresApiKey { .. }
        | genai::Error::NoAuthResolver { .. }
        | genai::Error::NoAuthData { .. } => {
            MappedAiProviderError::new(AiProviderError::MissingApiKey)
        }
        genai::Error::Resolver { .. } | genai::Error::ModelMapperFailed { .. } => {
            MappedAiProviderError::new(AiProviderError::MissingApiKey)
        }
        genai::Error::WebModelCall { webc_error, .. }
        | genai::Error::WebAdapterCall { webc_error, .. } => map_webc_error(webc_error),
        genai::Error::HttpError { status, body, .. } => map_http_status(*status, Some(body), None),
        genai::Error::ChatResponseGeneration { .. }
        | genai::Error::ChatResponse { .. }
        | genai::Error::NoChatResponse { .. }
        | genai::Error::InvalidJsonResponseElement { .. } => {
            MappedAiProviderError::new(AiProviderError::BadResponse)
        }
        _ => MappedAiProviderError::new(AiProviderError::Internal),
    }
}

fn map_webc_error(error: &genai::webc::Error) -> MappedAiProviderError {
    match error {
        genai::webc::Error::ResponseFailedStatus {
            status,
            body,
            headers,
        } => map_http_status(*status, Some(body), Some(headers.as_ref())),
        genai::webc::Error::Reqwest(error) => MappedAiProviderError::new(map_reqwest_error(error)),
        genai::webc::Error::ResponseFailedNotJson { .. }
        | genai::webc::Error::ResponseFailedInvalidJson { .. }
        | genai::webc::Error::JsonValueExt(_) => {
            MappedAiProviderError::new(AiProviderError::BadResponse)
        }
    }
}

fn retry_after_from_headers(headers: &HeaderMap) -> Option<Duration> {
    let value = headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())?;

    parse_retry_after(value, chrono::Utc::now())
}

fn parse_retry_after(value: &str, now: chrono::DateTime<chrono::Utc>) -> Option<Duration> {
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }

    chrono::DateTime::parse_from_rfc2822(value)
        .ok()
        .map(|retry_at| {
            retry_at
                .with_timezone(&chrono::Utc)
                .signed_duration_since(now)
                .to_std()
                .unwrap_or(Duration::ZERO)
        })
}

#[cfg(test)]
mod tests {
    use super::{map_http_status, persisted_message, user_facing_message, AiProviderError};
    use reqwest::StatusCode;

    #[test]
    fn http_date_retry_after_is_relative_to_now() {
        use chrono::{TimeZone, Utc};
        use std::time::Duration;

        let now = Utc.with_ymd_and_hms(2026, 12, 10, 9, 0, 0).unwrap();
        assert_eq!(
            super::parse_retry_after("Thu, 10 Dec 2026 09:00:02 GMT", now),
            Some(Duration::from_secs(2))
        );
        assert_eq!(
            super::parse_retry_after("Thu, 10 Dec 2026 08:59:59 GMT", now),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn fast_permission_refusal_is_distinct_from_auth_failure() {
        assert!(
            map_http_status(
                StatusCode::FORBIDDEN,
                Some("Account is not permitted to use fast mode"),
                None,
            )
            .fast_mode_refused
        );
        assert!(
            !map_http_status(
                StatusCode::FORBIDDEN,
                Some("Invalid API key for fast mode"),
                None,
            )
            .fast_mode_refused
        );
        assert!(
            !map_http_status(
                StatusCode::UNAUTHORIZED,
                Some("Unauthorized fast mode"),
                None,
            )
            .fast_mode_refused
        );
    }

    #[test]
    fn request_timeout_maps_to_retryable_transient_error() {
        let mapped = map_http_status(StatusCode::REQUEST_TIMEOUT, None, None);

        assert_eq!(mapped.error, AiProviderError::ServiceUnavailable);
    }

    #[test]
    fn persisted_messages_never_include_cli_content_but_toasts_keep_details() {
        let error = AiProviderError::AgentCli("failed: CANARY-TRANSCRIPT-123".to_string());
        assert_eq!(persisted_message(&error), "agent CLI error");
        assert!(!persisted_message(&error).contains("CANARY-TRANSCRIPT-123"));
        assert_eq!(user_facing_message(&error), "failed: CANARY-TRANSCRIPT-123");
        let auth = AiProviderError::CliAuthRequired("fx login");
        assert_eq!(persisted_message(&auth), "Sign in required — run fx login");
        assert_eq!(
            user_facing_message(&auth),
            "Sign in required — run fx login"
        );
        assert_eq!(persisted_message(&AiProviderError::Timeout), "timed out");
        assert_eq!(
            persisted_message(&AiProviderError::Network),
            "network error"
        );
    }
}
