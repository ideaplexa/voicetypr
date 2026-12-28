use reqwest::StatusCode;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteEndpoint {
    Status,
    Transcribe,
    ModelControl,
}

impl fmt::Display for RemoteEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RemoteEndpoint::Status => f.write_str("status"),
            RemoteEndpoint::Transcribe => f.write_str("transcription"),
            RemoteEndpoint::ModelControl => f.write_str("remote model control"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteClientError {
    IdentityChanged {
        endpoint: RemoteEndpoint,
    },
    AuthFailed {
        endpoint: RemoteEndpoint,
        body: Option<String>,
    },
    /// The host has no active license or trial; `message` is fixed copy.
    HostLicense {
        endpoint: RemoteEndpoint,
        message: &'static str,
    },
    /// The host opted out of remote paste at cursor.
    RemotePasteDisabled {
        endpoint: RemoteEndpoint,
    },
    /// The host rejected the requested delivery mode.
    InvalidDeliveryMode {
        endpoint: RemoteEndpoint,
    },
    Timeout {
        endpoint: RemoteEndpoint,
        timeout_ms: u64,
        detail: String,
    },
    ConnectFailed {
        endpoint: RemoteEndpoint,
        detail: String,
    },
    HttpStatus {
        endpoint: RemoteEndpoint,
        status: StatusCode,
        body: Option<String>,
    },
    ResponseDecode {
        endpoint: RemoteEndpoint,
        detail: String,
        body: Option<String>,
    },
    ResponseSchema {
        endpoint: RemoteEndpoint,
        detail: String,
        body: Option<String>,
    },
    RequestBuild {
        endpoint: RemoteEndpoint,
        detail: String,
    },
    JoinFailed {
        endpoint: RemoteEndpoint,
        detail: String,
    },
}

impl fmt::Display for RemoteClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::IdentityChanged{..}=>f.write_str("Server identity changed. Verify the fingerprint before trusting this server again."),
            Self::AuthFailed { .. } => f.write_str("Authentication failed"),
            Self::HostLicense { message, .. } => f.write_str(message),
            Self::RemotePasteDisabled { .. } => f.write_str(
                "The other computer has remote paste at cursor disabled. Enable Allow paste at cursor in its Sharing settings and try again.",
            ),
            Self::InvalidDeliveryMode { .. } => f.write_str(
                "The other computer rejected the delivery mode. Update Voicetypr on both computers and try again.",
            ),
            Self::Timeout {
                timeout_ms, detail, ..
            } => {
                if detail.trim().is_empty() {
                    write!(f, "Request timed out after {}ms", timeout_ms)
                } else {
                    write!(f, "Request timed out after {}ms: {}", timeout_ms, detail)
                }
            }
            Self::ConnectFailed { detail, .. } => write!(f, "Failed to connect: {}", detail),
            Self::HttpStatus { status, .. } => write!(f, "Server error: {}", status),
            Self::ResponseDecode { detail, .. } => {
                write!(f, "Failed to parse response: {}", detail)
            }
            Self::ResponseSchema { detail, .. } => write!(f, "Invalid response: {}", detail),
            Self::RequestBuild { detail, .. } => {
                write!(f, "Failed to create HTTP client: {}", detail)
            }
            Self::JoinFailed { detail, .. } => write!(f, "Task join error: {}", detail),
        }
    }
}

impl std::error::Error for RemoteClientError {}

impl RemoteClientError {
    #[cfg(test)]
    pub fn endpoint(&self) -> RemoteEndpoint {
        match self {
            Self::IdentityChanged { endpoint }
            | Self::AuthFailed { endpoint, .. }
            | Self::HostLicense { endpoint, .. }
            | Self::RemotePasteDisabled { endpoint }
            | Self::InvalidDeliveryMode { endpoint }
            | Self::Timeout { endpoint, .. }
            | Self::ConnectFailed { endpoint, .. }
            | Self::HttpStatus { endpoint, .. }
            | Self::ResponseDecode { endpoint, .. }
            | Self::ResponseSchema { endpoint, .. }
            | Self::RequestBuild { endpoint, .. }
            | Self::JoinFailed { endpoint, .. } => *endpoint,
        }
    }

    pub fn is_auth_failure(&self) -> bool {
        matches!(self, Self::AuthFailed { .. })
    }

    #[cfg(test)]
    pub fn is_timeout(&self) -> bool {
        matches!(self, Self::Timeout { .. })
    }

    #[cfg(test)]
    pub fn status_code(&self) -> Option<StatusCode> {
        match self {
            Self::HttpStatus { status, .. } => Some(*status),
            _ => None,
        }
    }

    pub fn server_error_body(&self) -> Option<&str> {
        match self {
            Self::AuthFailed { body, .. }
            | Self::HttpStatus { body, .. }
            | Self::ResponseDecode { body, .. }
            | Self::ResponseSchema { body, .. } => body.as_deref(),
            _ => None,
        }
    }
}

pub(super) fn classify_reqwest_error(
    endpoint: RemoteEndpoint,
    error: reqwest::Error,
    timeout_ms: u64,
) -> RemoteClientError {
    let error = error.without_url();
    let mut source = std::error::Error::source(&error);
    while let Some(cause) = source {
        if matches!(
            cause.downcast_ref::<rustls::Error>(),
            Some(rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure
            ))
        ) {
            return RemoteClientError::IdentityChanged { endpoint };
        }
        source = if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            io.get_ref().map(|e| e as &dyn std::error::Error)
        } else {
            cause.source()
        };
    }
    if error.is_timeout() {
        RemoteClientError::Timeout {
            endpoint,
            timeout_ms,
            detail: error.to_string(),
        }
    } else {
        RemoteClientError::ConnectFailed {
            endpoint,
            detail: error.to_string(),
        }
    }
}
