use log::warn;
use std::sync::Arc;
use warp::{http::StatusCode, Rejection, Reply};

use crate::license::recording_readiness::wait_for_recording_license;
use crate::remote::server::{host_license_refusal, ErrorResponse};

use super::{parse_delivery_mode, DeliveryMode, ServerContext};

/// Waits for a pending check like the hotkey does; anything but ready refuses.
pub(in crate::remote) async fn handle_transcribe_license_preflight<T: ServerContext + 'static>(
    ctx: Arc<T>,
) -> Result<Box<dyn Reply>, Rejection> {
    let (license_cache, observe) = (ctx.license_cache(), ctx.trial_clock_observer());
    if let Some(observe) = observe {
        let _ = tokio::task::spawn_blocking(observe).await;
    }
    match host_license_refusal(wait_for_recording_license(&license_cache).await) {
        Some(code) => Ok(Box::new(host_license_refused(code))),
        None => Err(warp::reject::not_found()),
    }
}

pub(super) fn host_license_refused(
    code: &'static str,
) -> warp::reply::WithStatus<warp::reply::Json> {
    warn!("[Remote Server] Transcription request REJECTED - {}", code);
    warp::reply::with_status(
        warp::reply::json(&ErrorResponse {
            error: code.to_string(),
        }),
        StatusCode::FORBIDDEN,
    )
}

/// Auth preflight for POST /api/v1/transcribe. Runs BEFORE the permit/body filters so an
/// unauthenticated client can never hold the single transcription permit or stream the body.
/// On a password-protected server a missing/wrong key returns 401 here; otherwise it rejects
/// with not_found so the request falls through to the main route. A server without a password
/// leaves transcription open and always falls through. Mirrors the handler's own auth check,
/// which stays as defense-in-depth.
pub(in crate::remote) async fn handle_transcribe_auth_preflight<T: ServerContext + 'static>(
    auth_key: Option<String>,
    ctx: Arc<T>,
) -> Result<Box<dyn Reply>, Rejection> {
    let required_password = ctx.get_password();
    let Some(required_password) = required_password else {
        // Open server: no password configured. Fall through to the main route,
        // which performs transcription without authentication.
        return Err(warp::reject::not_found());
    };
    // A configured-but-empty password is not a valid credential. Fail closed:
    // reject every request rather than treating the server as open, or letting an
    // empty X-Voicetypr-Key match the empty configured value via `"" == ""`.
    // (`auth_matches` independently rejects empty keys; this is belt-and-braces.)
    if required_password.is_empty() {
        return Ok(Box::new(warp::reply::with_status(
            warp::reply::json(&ErrorResponse {
                error: "unauthorized".to_string(),
            }),
            StatusCode::UNAUTHORIZED,
        )));
    }
    match auth_key {
        Some(provided) if auth_matches(&provided, &required_password) => {
            Err(warp::reject::not_found())
        }
        _ => Ok(Box::new(warp::reply::with_status(
            warp::reply::json(&ErrorResponse {
                error: "unauthorized".to_string(),
            }),
            StatusCode::UNAUTHORIZED,
        ))),
    }
}

/// Why a valid delivery mode is refused for this host, if it is.
pub(super) fn delivery_refusal(
    mode: DeliveryMode,
    allow_remote_paste: bool,
    password: Option<&str>,
) -> Option<&'static str> {
    match mode {
        DeliveryMode::ReturnText => None,
        DeliveryMode::PasteAtCursor
            if crate::remote::paste::remote_paste_allowed(allow_remote_paste, password) =>
        {
            None
        }
        DeliveryMode::PasteAtCursor => Some("remote_paste_disabled"),
    }
}

/// Delivery preflight for POST /api/v1/transcribe. Runs AFTER the auth preflight
/// and BEFORE the permit/body filters. An unknown `X-Voicetypr-Delivery` value
/// returns 400; `paste_at_cursor` is refused with 403 unless the host opted in
/// and requires a non-empty password. Valid modes fall through to the main route.
pub(in crate::remote) async fn handle_transcribe_delivery_preflight<T: ServerContext + 'static>(
    delivery: Option<String>,
    ctx: Arc<T>,
) -> Result<Box<dyn Reply>, Rejection> {
    let mode = match parse_delivery_mode(delivery.as_deref()) {
        Ok(mode) => mode,
        Err(()) => {
            return Ok(delivery_error(
                StatusCode::BAD_REQUEST,
                "invalid_delivery_mode",
            ))
        }
    };

    let password = ctx.get_password();
    if let Some(error) = delivery_refusal(mode, ctx.allow_remote_paste(), password.as_deref()) {
        return Ok(delivery_error(StatusCode::FORBIDDEN, error));
    }

    Err(warp::reject::not_found())
}

fn delivery_error(status: StatusCode, code: &'static str) -> Box<dyn Reply> {
    Box::new(warp::reply::with_status(
        warp::reply::json(&ErrorResponse {
            error: code.to_string(),
        }),
        status,
    ))
}

/// Content-type preflight for POST /api/v1/transcribe. Runs AFTER the auth preflight
/// and BEFORE the permit/body filters, so a non-audio request is rejected with 415
/// without ever acquiring the single transcription permit or buffering its body. An
/// audio content type rejects with `not_found` so the request falls through to the
/// main route, which re-extracts the header for the handler's defense-in-depth check.
pub(super) async fn handle_transcribe_content_type_preflight(
    content_type: String,
) -> Result<Box<dyn Reply>, Rejection> {
    if content_type.starts_with("audio/") {
        Err(warp::reject::not_found())
    } else {
        Ok(Box::new(warp::reply::with_status(
            warp::reply::json(&ErrorResponse {
                error: "unsupported_media_type".to_string(),
            }),
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
        )))
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let max_len = a.len().max(b.len());
    let mut diff = a.len() ^ b.len();

    for i in 0..max_len {
        let a_byte = a.get(i).copied().unwrap_or(0);
        let b_byte = b.get(i).copied().unwrap_or(0);
        diff |= usize::from(a_byte ^ b_byte);
    }

    diff == 0
}

pub(super) fn auth_matches(provided: &str, required: &str) -> bool {
    // An empty string is never a valid credential. Reject it up front so an empty
    // configured password (`Some("")`) paired with an empty X-Voicetypr-Key can
    // never authorize via `"" == ""`, and an empty provided key can never match a
    // non-empty configured password. This is the central primitive shared by the
    // transcribe, status and control auth checks.
    if provided.is_empty() || required.is_empty() {
        return false;
    }
    constant_time_eq(provided.as_bytes(), required.as_bytes())
}

pub(super) async fn require_control_auth<T: ServerContext + 'static>(
    auth_key: Option<String>,
    ctx: Arc<T>,
) -> Result<Arc<T>, Rejection> {
    let (password, allow_model_control) = (ctx.get_password(), ctx.allow_model_control());

    check_control_auth(&password, allow_model_control, auth_key)
        .map_err(|_| warp::reject::not_found())?;

    Ok(ctx)
}

pub(super) async fn handle_patch_control_preflight<T: ServerContext + 'static>(
    auth_key: Option<String>,
    ctx: Arc<T>,
) -> Result<Box<dyn Reply>, Rejection> {
    let (password, allow_model_control) = (ctx.get_password(), ctx.allow_model_control());

    match check_control_auth(&password, allow_model_control, auth_key) {
        Ok(()) => Err(warp::reject::not_found()),
        Err(failure) => Ok(control_auth_error(failure)),
    }
}

fn control_requires_password(password: &Option<String>) -> bool {
    password.as_ref().is_some_and(|value| !value.is_empty())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ControlAuthFailure {
    RequiresPassword,
    ModelControlDisabled,
    Unauthorized,
}

pub(super) fn check_control_auth(
    password: &Option<String>,
    allow_model_control: bool,
    auth_key: Option<String>,
) -> Result<(), ControlAuthFailure> {
    if !control_requires_password(password) {
        return Err(ControlAuthFailure::RequiresPassword);
    }

    if !allow_model_control {
        return Err(ControlAuthFailure::ModelControlDisabled);
    }

    let required = password.as_ref().expect("password checked above");
    match auth_key {
        Some(provided) if auth_matches(&provided, required) => Ok(()),
        _ => Err(ControlAuthFailure::Unauthorized),
    }
}

pub(super) fn control_auth_error(failure: ControlAuthFailure) -> Box<dyn Reply> {
    let (status, error) = match failure {
        ControlAuthFailure::RequiresPassword => {
            (StatusCode::FORBIDDEN, "control_requires_password")
        }
        ControlAuthFailure::ModelControlDisabled => {
            (StatusCode::FORBIDDEN, "model_control_disabled")
        }
        ControlAuthFailure::Unauthorized => (StatusCode::UNAUTHORIZED, "unauthorized"),
    };
    Box::new(warp::reply::with_status(
        warp::reply::json(&ErrorResponse {
            error: error.to_string(),
        }),
        status,
    ))
}
