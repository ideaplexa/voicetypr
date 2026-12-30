use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use reqwest::StatusCode;
use std::time::Duration;

use crate::remote::server::{host_license_refusal_message, ErrorResponse};
use voicetypr_core::remote_protocol::{
    RemoteDeliveryMode, DELIVERY_HEADER, ERROR_INVALID_DELIVERY_MODE, ERROR_REMOTE_PASTE_DISABLED,
};

use super::error::{classify_reqwest_error, RemoteClientError, RemoteEndpoint};
use super::http::{lossy_body, parse_json_value, read_capped_bytes, read_capped_bytes_blocking};
use super::types::{RemoteServerConnection, TranscriptionRequest};

/// Upper bound (in bytes) on how much of a `/api/v1/transcribe` response the
/// client buffers into memory before parsing. A real reply is JSON and is many
/// orders of magnitude smaller; this is purely a guard against a hostile or
/// buggy LAN server memory-bombing the client.
const MAX_TRANSCRIBE_RESPONSE_BYTES: u64 = 50 * 1024 * 1024;
/// Upper bound (in bytes) for `/api/v1/status` and `/api/v1/control/models` replies.
const MAX_METADATA_RESPONSE_BYTES: u64 = 1024 * 1024;

/// Test connection to a remote server using the Intel-Mac-safe blocking probe path.
pub async fn test_connection(
    connection: &RemoteServerConnection,
) -> Result<crate::remote::server::StatusResponse, RemoteClientError> {
    const STATUS_TIMEOUT_MS: u64 = 10_000;

    let endpoint = RemoteEndpoint::Status;
    let config = connection.transport(endpoint).await?;
    let url = connection.status_url();
    let password = connection.password.clone();

    let status = tokio::task::spawn_blocking(move || {
        let builder = reqwest::blocking::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none());
        let is_plaintext = config.is_none();
        let client = match config {
            Some(tls) => builder.https_only(true).tls_backend_preconfigured(tls),
            None => builder,
        }
        .timeout(Duration::from_millis(STATUS_TIMEOUT_MS))
        .build()
        .map_err(|e| RemoteClientError::RequestBuild {
            endpoint,
            detail: e.to_string(),
        })?;

        let mut request = client.get(&url);
        if let Some(pwd) = password.as_ref() {
            request = request.header("X-Voicetypr-Key", pwd);
        }

        let response = request
            .send()
            .map_err(|e| classify_reqwest_error(endpoint, e, STATUS_TIMEOUT_MS))?;
        let status = response.status();
        let body = read_capped_bytes_blocking(
            response,
            endpoint,
            MAX_METADATA_RESPONSE_BYTES,
            STATUS_TIMEOUT_MS,
        )?;

        if status == StatusCode::UNAUTHORIZED {
            return Err(RemoteClientError::AuthFailed {
                endpoint,
                body: Some(lossy_body(body.as_ref())),
            });
        }

        if !status.is_success() {
            return Err(RemoteClientError::HttpStatus {
                endpoint,
                status,
                body: Some(lossy_body(body.as_ref())),
            });
        }

        let parsed: crate::remote::server::StatusResponse =
            parse_json_value(endpoint, body.as_ref())?;
        if is_plaintext && (parsed.protocol_version >= 3 || parsed.tls_fingerprint.is_some()) {
            return Err(RemoteClientError::RequestBuild {
                endpoint,
                detail: "Refusing unencrypted access to a TLS server".to_string(),
            });
        }
        Ok(parsed)
    })
    .await
    .map_err(|e| RemoteClientError::JoinFailed {
        endpoint,
        detail: e.to_string(),
    })??;

    Ok(status)
}

pub async fn get_model_control(
    connection: &RemoteServerConnection,
) -> Result<crate::remote::server::RemoteModelControlSnapshot, RemoteClientError> {
    const CONTROL_TIMEOUT_MS: u64 = 10_000;
    let endpoint = RemoteEndpoint::ModelControl;
    let client = connection
        .builder(endpoint)
        .await?
        .timeout(Duration::from_millis(CONTROL_TIMEOUT_MS))
        .build()
        .map_err(|e| RemoteClientError::RequestBuild {
            endpoint,
            detail: e.to_string(),
        })?;

    let mut request = client.get(connection.model_control_url());
    if let Some(password) = connection.password.as_ref() {
        request = request.header("X-Voicetypr-Key", password);
    }

    let response = request
        .send()
        .await
        .map_err(|e| classify_reqwest_error(endpoint, e, CONTROL_TIMEOUT_MS))?;
    let status = response.status();
    let body = read_capped_bytes(
        response,
        endpoint,
        MAX_METADATA_RESPONSE_BYTES,
        CONTROL_TIMEOUT_MS,
    )
    .await?;

    if status == StatusCode::UNAUTHORIZED {
        return Err(RemoteClientError::AuthFailed {
            endpoint,
            body: Some(lossy_body(body.as_ref())),
        });
    }
    if !status.is_success() {
        return Err(RemoteClientError::HttpStatus {
            endpoint,
            status,
            body: Some(lossy_body(body.as_ref())),
        });
    }

    parse_json_value(endpoint, body.as_ref())
}

pub async fn update_model_control(
    connection: &RemoteServerConnection,
    update: crate::remote::server::RemoteModelControlUpdate,
) -> Result<crate::remote::server::RemoteModelControlSnapshot, RemoteClientError> {
    const CONTROL_TIMEOUT_MS: u64 = 10_000;
    let endpoint = RemoteEndpoint::ModelControl;
    let client = connection
        .builder(endpoint)
        .await?
        .timeout(Duration::from_millis(CONTROL_TIMEOUT_MS))
        .build()
        .map_err(|e| RemoteClientError::RequestBuild {
            endpoint,
            detail: e.to_string(),
        })?;

    let mut request = client.patch(connection.model_control_url()).json(&update);
    if let Some(password) = connection.password.as_ref() {
        request = request.header("X-Voicetypr-Key", password);
    }

    let response = request
        .send()
        .await
        .map_err(|e| classify_reqwest_error(endpoint, e, CONTROL_TIMEOUT_MS))?;
    let status = response.status();
    let body = read_capped_bytes(
        response,
        endpoint,
        MAX_METADATA_RESPONSE_BYTES,
        CONTROL_TIMEOUT_MS,
    )
    .await?;

    if status == StatusCode::UNAUTHORIZED {
        return Err(RemoteClientError::AuthFailed {
            endpoint,
            body: Some(lossy_body(body.as_ref())),
        });
    }
    if !status.is_success() {
        return Err(RemoteClientError::HttpStatus {
            endpoint,
            status,
            body: Some(lossy_body(body.as_ref())),
        });
    }

    parse_json_value(endpoint, body.as_ref())
}

pub(super) fn delivery_header_value(request: &TranscriptionRequest) -> Option<&'static str> {
    match request.delivery {
        Some(RemoteDeliveryMode::PasteAtCursor) => {
            Some(RemoteDeliveryMode::PasteAtCursor.as_header_value())
        }
        None | Some(RemoteDeliveryMode::ReturnText) => None,
    }
}

pub(super) fn context_header_value(request: &TranscriptionRequest) -> Option<String> {
    request
        .context
        .as_deref()
        .filter(|context| !context.is_empty())
        .map(|context| BASE64.encode(context.as_bytes()))
}

/// Submit a remote transcription request with a caller-provided timeout.
pub async fn transcribe_audio(
    connection: &RemoteServerConnection,
    request: TranscriptionRequest,
    timeout_ms: u64,
) -> Result<crate::remote::server::TranscribeResponse, RemoteClientError> {
    let endpoint = RemoteEndpoint::Transcribe;
    let client = connection
        .builder(endpoint)
        .await?
        .timeout(Duration::from_millis(timeout_ms))
        .build()
        .map_err(|e| RemoteClientError::RequestBuild {
            endpoint,
            detail: e.to_string(),
        })?;

    let mut request_builder = client
        .post(connection.transcribe_url())
        .header("Content-Type", "audio/wav");

    if let Some(pwd) = connection.password.as_ref() {
        request_builder = request_builder.header("X-Voicetypr-Key", pwd);
    }
    if let Some(spoken_language) = request.spoken_language.as_deref() {
        request_builder = request_builder.header("X-Voicetypr-Speech-Language", spoken_language);
    }
    if let Some(transcription_task) = request.transcription_task.as_deref() {
        request_builder =
            request_builder.header("X-Voicetypr-Transcription-Task", transcription_task);
    }
    if let Some(context) = context_header_value(&request) {
        request_builder = request_builder.header("X-Voicetypr-Context", context);
    }
    if let Some(delivery) = delivery_header_value(&request) {
        request_builder = request_builder.header(DELIVERY_HEADER, delivery);
    }

    // Move the audio body in last so the header borrows above stay valid.
    let request_builder = request_builder.body(request.audio_data);

    let response = request_builder
        .send()
        .await
        .map_err(|e| classify_reqwest_error(endpoint, e, timeout_ms))?;
    let status = response.status();
    let body = read_capped_bytes(
        response,
        endpoint,
        MAX_TRANSCRIBE_RESPONSE_BYTES,
        timeout_ms,
    )
    .await?;

    if status == StatusCode::UNAUTHORIZED {
        return Err(RemoteClientError::AuthFailed {
            endpoint,
            body: Some("Remote authentication failed".to_string()),
        });
    }

    let error_code = || {
        serde_json::from_slice::<ErrorResponse>(body.as_ref())
            .ok()
            .map(|error| error.error)
    };

    if status == StatusCode::FORBIDDEN {
        let code = error_code();
        if let Some(message) = code.as_deref().and_then(host_license_refusal_message) {
            return Err(RemoteClientError::HostLicense { endpoint, message });
        }
        if code.as_deref() == Some(ERROR_REMOTE_PASTE_DISABLED) {
            return Err(RemoteClientError::RemotePasteDisabled { endpoint });
        }
    }
    if status == StatusCode::BAD_REQUEST
        && error_code().as_deref() == Some(ERROR_INVALID_DELIVERY_MODE)
    {
        return Err(RemoteClientError::InvalidDeliveryMode { endpoint });
    }

    if !status.is_success() {
        return Err(RemoteClientError::HttpStatus {
            endpoint,
            status,
            body: Some("Remote transcription request failed".to_string()),
        });
    }

    parse_json_value(endpoint, body.as_ref())
}
