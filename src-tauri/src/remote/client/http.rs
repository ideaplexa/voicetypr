use futures_util::StreamExt;
use reqwest::StatusCode;
use sha2::{Digest, Sha256};

use super::error::{classify_reqwest_error, RemoteClientError, RemoteEndpoint};

pub(super) fn lossy_body(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Produce a **non-sensitive** diagnostic marker for a server response body.
///
/// `ResponseSchema`/`ResponseDecode` failures can carry the full transcription
/// reply (dictated text) in `body`; surfacing that via `server_error_body()`
/// would leak it into logs and failed-transcription history. Instead we keep
/// only the byte length (a size signal) and a truncated SHA-256 digest (a
/// stable correlation fingerprint) so two identical bad responses still match
/// while the raw content never leaves this function.
/// Serde's own message can quote the value it rejected, which may be dictated
/// text, so only its category and position are kept.
fn serde_error_detail(error: &serde_json::Error) -> String {
    let category = match error.classify() {
        serde_json::error::Category::Io => "I/O error",
        serde_json::error::Category::Syntax => "malformed JSON",
        serde_json::error::Category::Data => "unexpected JSON shape",
        serde_json::error::Category::Eof => "truncated JSON",
    };
    if error.line() == 0 {
        category.to_string()
    } else {
        format!(
            "{category} at line {} column {}",
            error.line(),
            error.column()
        )
    }
}

pub(super) fn redact_body(bytes: &[u8]) -> String {
    // Full 64-char digest, truncated to 16 hex chars (8 bytes / 64 bits) below —
    // enough to correlate identical bad responses without revealing content.
    let fingerprint = hex::encode(Sha256::digest(bytes));
    format!(
        "<redacted {} bytes; sha256/{}>",
        bytes.len(),
        &fingerprint[..16]
    )
}

/// Buffer a remote response body, rejecting anything larger than `max_bytes`
/// before it can exhaust client memory.
///
/// A `Content-Length` header advertising more than the cap is rejected up front,
/// before any bytes are read. A body that streams past the cap anyway (chunked
/// transfer with no `Content-Length`, or a lying header) is rejected as soon as
/// the limit is crossed. This guards a hostile or buggy LAN server from
/// memory-bombing the client via an oversized `/api/v1/transcribe` reply.
pub(super) async fn read_capped_bytes(
    response: reqwest::Response,
    endpoint: RemoteEndpoint,
    max_bytes: u64,
    timeout_ms: u64,
) -> Result<Vec<u8>, RemoteClientError> {
    if let Some(content_length) = response.content_length() {
        if content_length > max_bytes {
            return Err(RemoteClientError::HttpStatus {
                endpoint,
                status: StatusCode::PAYLOAD_TOO_LARGE,
                body: Some(format!(
                    "remote response exceeds {max_bytes} bytes (Content-Length: {content_length})"
                )),
            });
        }
    }

    let mut stream = response.bytes_stream();
    let mut buf: Vec<u8> = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| classify_reqwest_error(endpoint, e, timeout_ms))?;
        buf.extend_from_slice(&chunk);
        if buf.len() as u64 > max_bytes {
            return Err(RemoteClientError::HttpStatus {
                endpoint,
                status: StatusCode::PAYLOAD_TOO_LARGE,
                body: Some(format!(
                    "remote response exceeded {max_bytes} bytes while streaming"
                )),
            });
        }
    }

    Ok(buf)
}

/// Blocking counterpart to [`read_capped_bytes`] for the Intel-Mac-safe status probe.
pub(super) fn read_capped_bytes_blocking(
    response: reqwest::blocking::Response,
    endpoint: RemoteEndpoint,
    max_bytes: u64,
    timeout_ms: u64,
) -> Result<Vec<u8>, RemoteClientError> {
    use std::io::Read;

    if let Some(content_length) = response.content_length() {
        if content_length > max_bytes {
            return Err(RemoteClientError::HttpStatus {
                endpoint,
                status: StatusCode::PAYLOAD_TOO_LARGE,
                body: Some(format!(
                    "remote response exceeds {max_bytes} bytes (Content-Length: {content_length})"
                )),
            });
        }
    }

    let mut buf = Vec::new();
    response
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::TimedOut {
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
        })?;
    if buf.len() as u64 > max_bytes {
        return Err(RemoteClientError::HttpStatus {
            endpoint,
            status: StatusCode::PAYLOAD_TOO_LARGE,
            body: Some(format!(
                "remote response exceeded {max_bytes} bytes while streaming"
            )),
        });
    }
    Ok(buf)
}

pub(super) fn parse_json_value<T>(
    endpoint: RemoteEndpoint,
    body: &[u8],
) -> Result<T, RemoteClientError>
where
    T: serde::de::DeserializeOwned,
{
    let value: serde_json::Value =
        serde_json::from_slice(body).map_err(|e| RemoteClientError::ResponseDecode {
            endpoint,
            detail: serde_error_detail(&e),
            body: Some(redact_body(body)),
        })?;

    serde_json::from_value(value).map_err(|e| RemoteClientError::ResponseSchema {
        endpoint,
        detail: serde_error_detail(&e),
        body: Some(redact_body(body)),
    })
}
