use crate::parakeet::error::ParakeetError;
use crate::parakeet::messages::{ParakeetCommand, ParakeetResponse};
use crate::utils::ring_log::redact_all_paths;
use base64::{engine::general_purpose, Engine as _};
use log::{debug, error, warn};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri_plugin_shell::process::CommandEvent;

pub(super) fn extract_json_payload(raw: &str) -> Option<&str> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    (start < end).then_some(&raw[start..=end])
}

pub(super) fn parse_response_line(raw: &str) -> Result<ParakeetResponse, ParakeetError> {
    parse_unscrubbed_response_line(raw).map(|response| match response {
        ParakeetResponse::Error {
            code,
            message,
            details,
        } => ParakeetResponse::Error {
            code,
            message: redact_all_paths(&message),
            details,
        },
        ParakeetResponse::Warmed { warmed, ms, error } => ParakeetResponse::Warmed {
            warmed,
            ms,
            error: error.as_deref().map(redact_all_paths),
        },
        other => other,
    })
}

// The cap count belongs to the wire protocol. Consume it here so every
// sidecar caller gets the warning without changing the shared engine result.
#[derive(serde::Deserialize)]
struct SidecarReply {
    #[serde(default)]
    capped_windows: usize,
    #[serde(flatten)]
    response: ParakeetResponse,
}

fn decode_reply(raw: &str) -> serde_json::Result<ParakeetResponse> {
    // Keep progress, streaming and older replies on the direct decode path.
    if !raw.contains(r#""capped_windows""#) {
        return serde_json::from_str(raw);
    }
    let reply: SidecarReply = serde_json::from_str(raw)?;
    if reply.capped_windows > 0 && matches!(reply.response, ParakeetResponse::Transcription { .. })
    {
        log::warn!(
            "Cohere reached the decoder token limit in {} window(s)",
            reply.capped_windows
        );
    }
    Ok(reply.response)
}

#[test]
fn cohere_cap_count_is_optional_and_preserves_the_transcription() {
    for (field, expected) in [
        ("", 0),
        (r#","capped_windows":0"#, 0),
        (r#","capped_windows":2"#, 2),
    ] {
        let raw = format!(r#"{{"type":"transcription","text":"fixture"{field}}}"#);
        assert_eq!(
            serde_json::from_str::<SidecarReply>(&raw)
                .unwrap()
                .capped_windows,
            expected
        );
        assert!(
            matches!(parse_response_line(&raw).unwrap(), ParakeetResponse::Transcription { text, .. } if text == "fixture")
        );
    }
}

pub(super) fn parse_unscrubbed_response_line(raw: &str) -> Result<ParakeetResponse, ParakeetError> {
    match decode_reply(raw) {
        Ok(response) => Ok(response),
        Err(_) => {
            let Some(payload) = extract_json_payload(raw) else {
                return Err(ParakeetError::InvalidResponse);
            };
            match decode_reply(payload) {
                Ok(response) => {
                    debug!("Recovered Parakeet response from a noisy sidecar line");
                    Ok(response)
                }
                Err(_) => Err(ParakeetError::InvalidResponse),
            }
        }
    }
}

pub(super) fn log_parakeet_stderr(raw: &str) {
    let lower = raw.to_ascii_lowercase();
    let looks_like_error = lower.contains("error")
        || lower.contains("fail")
        || lower.contains("rate limit")
        || lower.contains("huggingface")
        || raw.contains('❌');
    let line = &redact_all_paths(raw);
    if is_benign_coreml_shape_probe(raw) {
        log::info!(
            "Parakeet sidecar: Core ML shape probe emitted a benign diagnostic; model loading continued"
        );
    // The sidecar writes no recognized text to stderr, and each line is cut at
    // its first path-like token before it is logged, so its diagnostics
    // stay in the log: without them a Parakeet failure cannot be diagnosed.
    } else if looks_like_error {
        warn!("Parakeet sidecar: {}", line);
    } else {
        log::info!("Parakeet sidecar: {}", line);
    }
}

pub(super) fn response_from_command_event(
    event: CommandEvent,
) -> Result<Option<ParakeetResponse>, ParakeetError> {
    let (line_bytes, from_stdout) = match event {
        CommandEvent::Stdout(line) => (line, true),
        CommandEvent::Stderr(line) => (line, false),
        CommandEvent::Terminated(payload) => {
            error!(
                "Parakeet sidecar terminated unexpectedly code={:?}",
                payload.code
            );
            return Err(ParakeetError::Terminated);
        }
        CommandEvent::Error(err) => {
            error!("Error from Parakeet sidecar pipe: {err}");
            return Err(ParakeetError::SpawnError(err));
        }
        _ => return Ok(None),
    };

    let text = String::from_utf8_lossy(&line_bytes);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }

    match parse_response_line(trimmed) {
        Ok(response) => Ok(Some(response)),
        Err(err) => {
            if from_stdout {
                error!(
                    "Failed to parse Parakeet sidecar stdout protocol line ({} bytes)",
                    trimmed.len()
                );
                Err(err)
            } else {
                log_parakeet_stderr(trimmed);
                Ok(None)
            }
        }
    }
}

pub(super) fn encode_i16_le_base64(samples: &[i16]) -> String {
    let mut bytes = Vec::with_capacity(samples.len() * 2);
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    general_purpose::STANDARD.encode(bytes)
}

pub(super) async fn request_with_timeout<F>(
    operation: String,
    timeout_secs: u64,
    timeout: Duration,
    request: F,
) -> Result<ParakeetResponse, ParakeetError>
where
    F: std::future::Future<Output = Result<ParakeetResponse, ParakeetError>>,
{
    match tokio::time::timeout(timeout, request).await {
        Ok(result) => result,
        Err(_) => Err(ParakeetError::Timeout {
            operation,
            timeout_secs,
        }),
    }
}

pub(super) async fn timed_request<F>(
    command: &ParakeetCommand,
    request: F,
) -> Result<ParakeetResponse, ParakeetError>
where
    F: std::future::Future<Output = Result<ParakeetResponse, ParakeetError>>,
{
    let operation = command.operation_name().to_string();
    let timeout_secs = command.request_timeout_secs();
    request_with_timeout(
        operation,
        timeout_secs,
        Duration::from_secs(timeout_secs),
        request,
    )
    .await
}

/// Cancellable command dispatch shared by
/// [`ParakeetClient::send_with_progress_and_cancel`]: runs the first attempt,
/// and on `Terminated` (when the user did NOT cancel) respawns and retries once.
/// EVERY attempt is wrapped in [`timed_request`] — including the cancel-flag
/// path — so a sidecar that stays alive but stops responding still hits the
/// command deadline instead of hanging forever.
///
/// `make_request(is_retry, cancel)` produces the deadline-bounded sidecar
/// future (or a stand-in under test); the caller owns sidecar lifecycle around
/// it. Extracted so the deadline-on-cancel-path invariant is unit-testable
/// without spawning a real process.
pub(super) async fn dispatch_cancellable<F, Fut>(
    command: &ParakeetCommand,
    cancel_flag: Option<Arc<AtomicBool>>,
    mut make_request: F,
) -> Result<ParakeetResponse, ParakeetError>
where
    F: FnMut(bool, Option<Arc<AtomicBool>>) -> Fut,
    Fut: std::future::Future<Output = Result<ParakeetResponse, ParakeetError>>,
{
    // First attempt — always deadline-bounded, even with a cancel flag. This was
    // the bug: the cancel path used to call the sidecar directly, so a live but
    // unresponsive sidecar could hang indefinitely while still polling cancel.
    let response = timed_request(command, make_request(false, cancel_flag.clone())).await;
    match response {
        Err(ParakeetError::Terminated)
            if !cancel_flag
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::Relaxed)) =>
        {
            // The sidecar died but the user did not cancel: respawn once and
            // retry. The retry shared the same bug class, so it is bounded too.
            timed_request(command, make_request(true, cancel_flag.clone())).await
        }
        other => other,
    }
}

pub(crate) fn validate_load_response(
    response: &ParakeetResponse,
    expected_id: &str,
    expected_version: Option<&str>,
) -> Result<(), ParakeetError> {
    match response {
        ParakeetResponse::Ok { .. } => Ok(()),
        ParakeetResponse::Status {
            loaded_model,
            model_version,
            ..
        } => {
            let ok = match (
                loaded_model.as_deref(),
                model_version.as_deref(),
                expected_version,
            ) {
                (Some(id), mv, Some(expected_v)) if mv == Some(expected_v) => {
                    id == expected_id
                        || id == format!("{expected_id}-{expected_v}")
                        || id.starts_with(expected_id)
                }
                (Some(id), _, None) => id == expected_id || id.starts_with(expected_id),
                _ => false,
            };
            if ok {
                Ok(())
            } else {
                Err(ParakeetError::SidecarError {
                    code: "load_mismatch".to_string(),
                    message: format!(
                        "Sidecar loaded '{:?}' (version {:?}) but '{}' (version {:?}) was requested",
                        loaded_model, model_version, expected_id, expected_version
                    ),
                })
            }
        }
        ParakeetResponse::Error { code, message, .. } => Err(ParakeetError::SidecarError {
            code: code.clone(),
            message: message.clone(),
        }),
        _ => Err(ParakeetError::SidecarError {
            code: "unexpected_response".to_string(),
            message: "Unexpected response from sidecar".to_string(),
        }),
    }
}

pub(super) fn is_benign_coreml_shape_probe(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("e5rt encountered an stl exception")
        && lower.contains("failed to propagateinputtensorshapes")
        && lower.contains("zero shape error")
}
