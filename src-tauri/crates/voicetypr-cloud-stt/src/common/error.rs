#[derive(Debug)]
pub enum SttError {
    Auth,
    ModelUnavailable,
    RateLimited,
    /// Provider-side quota wall (e.g. Soniox `limit_exceeded`): permanent
    /// until whatever it caps is relieved — never a retry candidate.
    /// `file_storage`: `true` for retained-audio caps (stored file
    /// count/size — only file deletions free them), `false` for
    /// stored-transcription count caps (record deletions free them). The
    /// storage-wall self-heal uses this to wait on capacity that actually
    /// freed before retrying.
    LimitExceeded {
        file_storage: bool,
    },
    Timeout,
    Network,
    Server,
    AudioTooLarge,
    SourceChanged,
    /// Local-Only Mode or organization policy; nothing was sent.
    PolicyBlocked,
    BadResponse,
}

impl SttError {
    pub fn message(&self, provider_name: &str) -> String {
        match self {
            Self::Auth => format!("Invalid {} API key", provider_name),
            Self::ModelUnavailable => format!(
                "{}: model unavailable for this API key — check the key's scopes and your plan/credits",
                provider_name
            ),
            Self::RateLimited => {
                format!("{} rate limit reached. Try again shortly.", provider_name)
            }
            Self::LimitExceeded { .. } => format!(
                "{provider} storage quota exceeded. Open Sources → Cloud → Clean up stored files to retry cleanup of records from this app session. Manage older or other-client records in the Soniox console.",
                provider = provider_name
            ),
            Self::Timeout => format!("{} request timed out", provider_name),
            Self::Network => format!("Network error reaching {}", provider_name),
            Self::Server => format!("{} service error. Try again shortly.", provider_name),
            Self::AudioTooLarge => format!(
                "Recording exceeds {}'s audio size limit. Try a shorter clip or switch engines.",
                provider_name
            ),
            Self::BadResponse => format!("{}: unexpected response", provider_name),
            Self::SourceChanged => crate::SOURCE_CHANGED_REFUSED.into(),
            Self::PolicyBlocked => {
                "Cloud transcription is off in Local-Only Mode or under your organization policy."
                    .into()
            }
        }
    }
}

pub(crate) fn classify_status(status: reqwest::StatusCode) -> SttError {
    match status {
        reqwest::StatusCode::UNAUTHORIZED => SttError::Auth,
        // 403 = valid key lacking scope or model access, not a bad key.
        reqwest::StatusCode::FORBIDDEN => SttError::ModelUnavailable,
        reqwest::StatusCode::NOT_FOUND => SttError::ModelUnavailable,
        reqwest::StatusCode::REQUEST_TIMEOUT => SttError::Timeout,
        reqwest::StatusCode::PAYLOAD_TOO_LARGE => SttError::AudioTooLarge,
        reqwest::StatusCode::TOO_MANY_REQUESTS => SttError::RateLimited,
        s if s.is_server_error() => SttError::Server,
        _ => SttError::BadResponse,
    }
}

pub(crate) fn classify_reqwest_err(e: &reqwest::Error) -> SttError {
    if e.is_timeout() {
        SttError::Timeout
    } else {
        SttError::Network
    }
}

pub fn is_transient(err: &SttError) -> bool {
    matches!(
        err,
        SttError::RateLimited | SttError::Timeout | SttError::Network | SttError::Server
    )
}

/// Classify a Soniox `limit_exceeded` 429 body by which documented cap it
/// names: `Some(true)` = retained-audio storage (stored file count/size —
/// freed only by file deletions), `Some(false)` = stored-transcription
/// count (freed by record deletions). Soniox folds per-minute request
/// rate, concurrency, pending-file and storage walls into this single
/// `error_type`; per the API docs the `message` names which limit was hit,
/// so the classification anchors on the documented limit identifiers
/// (`files_total_count`, `files_total_size_gb`,
/// `transcribe_async_total_num_files`) and their plain-English example
/// wording. `total` anchors the storage phrases so the transient "pending
/// file count" wall can never match. Any other wording — per-minute rate,
/// concurrency, pending, or future unknown limits — is `None`: transient
/// (`RateLimited`), never a destructive cleanup.
pub(super) fn soniox_limit_is_file_storage(body: &str) -> Option<bool> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else {
        return None;
    };
    if v.get("error_type").and_then(|t| t.as_str()) != Some("limit_exceeded") {
        return None;
    }
    let message = v.get("message").and_then(|m| m.as_str())?;
    let message = message.to_ascii_lowercase();
    if message.contains("transcribe_async_total_num_files") {
        return Some(false);
    }
    if message.contains("files_total_count")
        || message.contains("files_total_size_gb")
        || message.contains("total file count")
        || message.contains("total file size")
    {
        return Some(true);
    }
    None
}

pub(crate) async fn log_http_body(resp: reqwest::Response, label: &str) -> SttError {
    log_http_body_for_provider(resp, label, false).await
}

pub(crate) async fn log_soniox_http_body(resp: reqwest::Response, label: &str) -> SttError {
    log_http_body_for_provider(resp, label, true).await
}

async fn log_http_body_for_provider(
    resp: reqwest::Response,
    label: &str,
    soniox: bool,
) -> SttError {
    let status = resp.status();
    let mut err = classify_status(status);
    // Parse only to classify quotas; provider bodies can echo arbitrary content.
    let body = resp.text().await.unwrap_or_default();
    // Soniox folds many distinct limits into one HTTP 429
    // `error_type: "limit_exceeded"` (per-minute request rate, concurrency,
    // stored-file count/size, stored-transcription count, pending files).
    // The docs instruct clients to read `message` for the sub-cause: only
    // retained-storage walls are permanent until records are deleted, so
    // only those may become the non-retryable quota error (plan 060) —
    // typed by which capacity was hit so the self-heal waits on capacity
    // that actually freed. Every other 429 — including unrecognized
    // wording — stays the transient `RateLimited`; we never guess a
    // destructive cleanup from an unrecognized message and never surface
    // the raw body to the user.
    if soniox && matches!(err, SttError::RateLimited) {
        if let Some(file_storage) = soniox_limit_is_file_storage(&body) {
            err = SttError::LimitExceeded { file_storage };
        }
    }
    log::warn!("{}", http_failure_log(label, status.as_u16(), &err));
    err
}

pub(super) fn http_failure_log(label: &str, status: u16, error: &SttError) -> String {
    let provider = [
        "Soniox",
        "Deepgram",
        "OpenAI",
        "Groq",
        "Cohere",
        "Gemini",
        "Meta Muse",
        "AssemblyAI",
    ]
    .into_iter()
    .find(|provider| label.starts_with(*provider))
    .unwrap_or("unknown");
    let code = match error {
        SttError::Auth => "unauthorized",
        SttError::ModelUnavailable => "model_unavailable",
        SttError::RateLimited => "rate_limited",
        SttError::LimitExceeded { .. } => "cloud_storage_limit",
        SttError::Timeout => "timeout",
        SttError::Network => "network",
        SttError::Server => "unavailable",
        SttError::AudioTooLarge => "audio_too_large",
        SttError::BadResponse => "invalid_response",
        SttError::SourceChanged => "source_changed",
        SttError::PolicyBlocked => "policy_blocked",
    };
    format!("provider={provider} status={status} code={code}")
}

/// Parse a JSON response whose transcript lives at the top-level `text` field
/// (OpenAI / Groq / Cohere shape).
pub(crate) async fn parse_text_response(
    resp: reqwest::Response,
    label: &str,
) -> Result<String, SttError> {
    if !resp.status().is_success() {
        return Err(log_http_body(resp, label).await);
    }
    let json: serde_json::Value = resp.json().await.map_err(|_| SttError::BadResponse)?;
    json.get("text")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or(SttError::BadResponse)
}
