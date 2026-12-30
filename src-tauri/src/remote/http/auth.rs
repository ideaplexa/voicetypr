use log::warn;
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use warp::{http::StatusCode, Rejection, Reply};

use crate::license::recording_readiness::wait_for_recording_license;
use crate::remote::server::{host_license_refusal, ErrorResponse};

use super::{DeliveryMode, ServerContext, ERROR_REMOTE_PASTE_DISABLED};

/// Max failed authentication attempts per source IP within [`AUTH_FAILURE_WINDOW`]
/// before subsequent attempts receive `429 Too Many Requests` with `Retry-After`.
pub(super) const AUTH_FAILURE_LIMIT: usize = 5;
pub(super) const AUTH_FAILURE_WINDOW: Duration = Duration::from_secs(60);
const MAX_TRACKED_AUTH_IPS: usize = 1024;

/// Sliding-window per-IP failure rate limiter for LAN remote sharing auth.
#[derive(Default)]
pub(in crate::remote) struct AuthRateLimiter {
    failures: Mutex<HashMap<IpAddr, VecDeque<Instant>>>,
}

impl AuthRateLimiter {
    pub(in crate::remote) fn new() -> Self {
        Self::default()
    }

    pub(in crate::remote) fn peer_ip(addr: Option<SocketAddr>) -> IpAddr {
        addr.map(|socket| socket.ip())
            .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED))
    }

    fn prune_entries(entries: &mut VecDeque<Instant>, now: Instant) {
        while let Some(&oldest) = entries.front() {
            if now.saturating_duration_since(oldest) >= AUTH_FAILURE_WINDOW {
                entries.pop_front();
            } else {
                break;
            }
        }
    }

    pub(super) fn check_locked_out(&self, ip: IpAddr) -> Option<u64> {
        self.check_locked_out_at(ip, Instant::now())
    }

    pub(super) fn check_locked_out_at(&self, ip: IpAddr, now: Instant) -> Option<u64> {
        let mut map = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        let entries = map.get_mut(&ip)?;
        Self::prune_entries(entries, now);
        if entries.is_empty() {
            map.remove(&ip);
            return None;
        }
        if entries.len() >= AUTH_FAILURE_LIMIT {
            let oldest = *entries.front()?;
            let elapsed = now.saturating_duration_since(oldest);
            let remaining = AUTH_FAILURE_WINDOW.saturating_sub(elapsed);
            let retry_after = remaining
                .as_secs()
                .saturating_add(u64::from(remaining.subsec_nanos() > 0))
                .max(1);
            return Some(retry_after);
        }
        None
    }

    pub(super) fn record_failure(&self, ip: IpAddr) {
        self.record_failure_at(ip, Instant::now());
    }

    pub(super) fn record_failure_at(&self, ip: IpAddr, now: Instant) {
        let mut map = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() >= MAX_TRACKED_AUTH_IPS && !map.contains_key(&ip) {
            map.retain(|_, entries| {
                Self::prune_entries(entries, now);
                !entries.is_empty()
            });
            if map.len() >= MAX_TRACKED_AUTH_IPS {
                if let Some((&evict_ip, _)) = map
                    .iter()
                    .min_by_key(|(_, entries)| entries.back().copied().unwrap_or(now))
                {
                    map.remove(&evict_ip);
                }
            }
        }
        let entries = map.entry(ip).or_default();
        Self::prune_entries(entries, now);
        entries.push_back(now);
    }

    pub(super) fn record_success(&self, ip: IpAddr) {
        let mut map = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(&ip);
    }
}

pub(super) fn rate_limited_reply(retry_after_secs: u64) -> Box<dyn Reply> {
    Box::new(warp::reply::with_header(
        warp::reply::with_status(
            warp::reply::json(&ErrorResponse {
                error: "too_many_requests".to_string(),
            }),
            StatusCode::TOO_MANY_REQUESTS,
        ),
        "retry-after",
        retry_after_secs.to_string(),
    ))
}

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

/// Auth preflight for POST /api/v1/transcribe and GET /api/v1/transcribe/stream.
/// Runs BEFORE the permit/body filters so an unauthenticated client can never
/// hold the single transcription permit or stream the body. Enforces per-IP
/// failure rate limiting (429 + Retry-After) on repeated bad keys.
pub(in crate::remote) async fn handle_transcribe_auth_preflight<T: ServerContext + 'static>(
    auth_key: Option<String>,
    addr: Option<SocketAddr>,
    ctx: Arc<T>,
    limiter: Arc<AuthRateLimiter>,
) -> Result<Box<dyn Reply>, Rejection> {
    let required_password = ctx.get_password();
    let Some(required_password) = required_password else {
        // Open server: no password configured. Fall through to the main route,
        // which performs transcription without authentication.
        return Err(warp::reject::not_found());
    };
    let ip = AuthRateLimiter::peer_ip(addr);
    if let Some(retry_after) = limiter.check_locked_out(ip) {
        return Ok(rate_limited_reply(retry_after));
    }
    // A configured-but-empty password is not a valid credential. Fail closed:
    // reject every request rather than treating the server as open, or letting an
    // empty X-Voicetypr-Key match the empty configured value via `"" == ""`.
    // (`auth_matches` independently rejects empty keys; this is belt-and-braces.)
    if required_password.is_empty() {
        limiter.record_failure(ip);
        return Ok(Box::new(warp::reply::with_status(
            warp::reply::json(&ErrorResponse {
                error: "unauthorized".to_string(),
            }),
            StatusCode::UNAUTHORIZED,
        )));
    }
    match auth_key {
        Some(provided) if auth_matches(&provided, &required_password) => {
            limiter.record_success(ip);
            Err(warp::reject::not_found())
        }
        _ => {
            limiter.record_failure(ip);
            Ok(Box::new(warp::reply::with_status(
                warp::reply::json(&ErrorResponse {
                    error: "unauthorized".to_string(),
                }),
                StatusCode::UNAUTHORIZED,
            )))
        }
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
        DeliveryMode::PasteAtCursor => Some(ERROR_REMOTE_PASTE_DISABLED),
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
    let mode = match DeliveryMode::parse_header(delivery.as_deref()) {
        Ok(mode) => mode,
        Err(error) => return Ok(delivery_error(StatusCode::BAD_REQUEST, error)),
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
    addr: Option<SocketAddr>,
    ctx: Arc<T>,
    limiter: Arc<AuthRateLimiter>,
) -> Result<Arc<T>, Rejection> {
    let (password, allow_model_control) = (ctx.get_password(), ctx.allow_model_control());

    check_control_auth_rate_limited(&password, allow_model_control, auth_key, addr, &limiter)
        .map_err(|_| warp::reject::not_found())?;

    Ok(ctx)
}

pub(super) async fn handle_patch_control_preflight<T: ServerContext + 'static>(
    auth_key: Option<String>,
    addr: Option<SocketAddr>,
    ctx: Arc<T>,
    limiter: Arc<AuthRateLimiter>,
) -> Result<Box<dyn Reply>, Rejection> {
    let (password, allow_model_control) = (ctx.get_password(), ctx.allow_model_control());

    match check_control_auth_rate_limited(&password, allow_model_control, auth_key, addr, &limiter)
    {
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
    RateLimited(u64),
}

pub(super) fn check_control_auth_rate_limited(
    password: &Option<String>,
    allow_model_control: bool,
    auth_key: Option<String>,
    addr: Option<SocketAddr>,
    limiter: &AuthRateLimiter,
) -> Result<(), ControlAuthFailure> {
    if !control_requires_password(password) {
        return Err(ControlAuthFailure::RequiresPassword);
    }

    if !allow_model_control {
        return Err(ControlAuthFailure::ModelControlDisabled);
    }

    let ip = AuthRateLimiter::peer_ip(addr);
    if let Some(retry_after) = limiter.check_locked_out(ip) {
        return Err(ControlAuthFailure::RateLimited(retry_after));
    }

    let required = password.as_ref().expect("password checked above");
    match auth_key {
        Some(provided) if auth_matches(&provided, required) => {
            limiter.record_success(ip);
            Ok(())
        }
        _ => {
            limiter.record_failure(ip);
            Err(ControlAuthFailure::Unauthorized)
        }
    }
}

pub(super) fn control_auth_error(failure: ControlAuthFailure) -> Box<dyn Reply> {
    match failure {
        ControlAuthFailure::RateLimited(retry_after) => rate_limited_reply(retry_after),
        ControlAuthFailure::RequiresPassword => Box::new(warp::reply::with_status(
            warp::reply::json(&ErrorResponse {
                error: "control_requires_password".to_string(),
            }),
            StatusCode::FORBIDDEN,
        )),
        ControlAuthFailure::ModelControlDisabled => Box::new(warp::reply::with_status(
            warp::reply::json(&ErrorResponse {
                error: "model_control_disabled".to_string(),
            }),
            StatusCode::FORBIDDEN,
        )),
        ControlAuthFailure::Unauthorized => Box::new(warp::reply::with_status(
            warp::reply::json(&ErrorResponse {
                error: "unauthorized".to_string(),
            }),
            StatusCode::UNAUTHORIZED,
        )),
    }
}
