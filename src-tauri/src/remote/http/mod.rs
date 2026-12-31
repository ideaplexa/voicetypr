//! HTTP server implementation for remote transcription
//!
//! Uses warp to create REST API endpoints for status and transcription.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{RwLock, Semaphore};
use warp::{Filter, Reply};

use super::server::RemoteModelControlSnapshot;
use super::upload::UploadLimits;
use crate::commands::license::RuntimeLicenseCache;
use crate::transcription::TranscriptionResult;

mod auth;
mod control;
mod sync;
mod transcribe;

use control::{control_models_endpoint, status_endpoint};
use transcribe::transcribe_endpoint;

pub(super) use auth::{
    handle_transcribe_auth_preflight, handle_transcribe_license_preflight, AuthRateLimiter,
};

pub(crate) use voicetypr_core::remote_protocol::{
    RemoteDeliveryMode as DeliveryMode, AUTH_HEADER, CONTEXT_HEADER, DELIVERY_HEADER,
    ERROR_REMOTE_PASTE_DISABLED, SPEECH_LANGUAGE_HEADER, TRANSCRIPTION_TASK_HEADER,
};

/// Kept at its original path for callers inside `remote::http`; new code uses
/// [`DeliveryMode::parse_header`] directly.
#[allow(dead_code)]
pub(super) fn parse_delivery_mode(raw: Option<&str>) -> Result<DeliveryMode, ()> {
    DeliveryMode::parse_header(raw).map_err(|_| ())
}

/// Maximum time the client waits. The engine keeps its permit while draining.
const REMOTE_TRANSCRIBE_TIMEOUT: Duration = Duration::from_secs(3600);

/// Header ceiling. The shared byte budget also limits simultaneous buffered
/// audio, including bodies queued for the engine.
const MAX_AUDIO_BODY_BYTES: u64 = 512 * 1024 * 1024; // 512 MB
const MAX_CONTEXT_HEADER_BYTES: usize = 4096;
const MAX_CONTEXT_HEADER_ENCODED_BYTES: usize = MAX_CONTEXT_HEADER_BYTES.div_ceil(3) * 4;
const MAX_CONTROL_BODY_BYTES: u64 = 4 * 1024;

/// Shared map from client IP to last-seen time for recent-client counting.
pub type ClientActivityMap = Arc<Mutex<HashMap<IpAddr, Instant>>>;

/// How long after a client's last transcription request they are counted as "recent".
pub const RECENT_CLIENT_WINDOW: std::time::Duration = std::time::Duration::from_secs(300);

/// Remove entries from `map` whose last-seen time is older than `window` relative to `now`.
///
/// Called on both write (to bound map size) and read (for the status count).
pub fn prune_stale_clients(
    map: &mut HashMap<IpAddr, Instant>,
    now: Instant,
    window: std::time::Duration,
) {
    map.retain(|_, last_seen| {
        now.checked_duration_since(*last_seen)
            .is_some_and(|elapsed| elapsed <= window)
    });
}

/// Count distinct client IPs whose last-seen time is within `window` of `now`,
/// pruning stale entries from `map` in place.
///
/// Pure function — takes explicit `now` so it can be unit-tested without timers.
pub fn count_recent_clients(
    map: &mut HashMap<IpAddr, Instant>,
    now: Instant,
    window: std::time::Duration,
) -> u32 {
    prune_stale_clients(map, now, window);
    map.len() as u32
}

/// Trait for server context (allows mocking in tests)
pub trait ServerContext: Send + Sync {
    fn tls_fingerprint(&self) -> Option<String> {
        None
    }
    fn stream_shutdown(&self) -> tokio_util::sync::CancellationToken {
        Default::default()
    }
    fn preview_window(
        &self,
        wav: &[u8],
        language: Option<&str>,
        context: Option<&str>,
    ) -> Result<TranscriptionResult, String> {
        self.transcribe_with_context(wav, language, Some("transcribe"), context)
    }
    fn preview_window_cancellable(
        &self,
        wav: &[u8],
        language: Option<&str>,
        context: Option<&str>,
        cancelled: Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<TranscriptionResult, String> {
        if cancelled.load(std::sync::atomic::Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        self.preview_window(wav, language, context)
    }
    fn get_model_name(&self) -> String;
    fn get_server_name(&self) -> String;
    fn get_password(&self) -> Option<String>;
    /// The license cache the hotkey reads; transcription is refused unless it is ready.
    fn license_cache(&self) -> Arc<RwLock<RuntimeLicenseCache>>;
    /// Records the time before a license decision, so a clock moved back is
    /// noticed. It touches secure storage, so the caller runs it off the executor.
    fn trial_clock_observer(&self) -> Option<Box<dyn FnOnce() + Send + 'static>> {
        None
    }
    fn allow_model_control(&self) -> bool {
        crate::remote::model_control::is_model_control_enabled()
    }
    fn allow_remote_paste(&self) -> bool {
        crate::remote::paste::is_remote_paste_enabled()
    }
    fn sync_profile(
        &self,
        _request: crate::account::sync::lan::Request,
    ) -> impl std::future::Future<
        Output = Result<serde_json::Value, crate::account::sync::lan::Failure>,
    > + Send
    where
        Self: Sized,
    {
        std::future::ready(Err(crate::account::sync::lan::Failure::Unavailable))
    }
    fn prepare_paste(&self, _take: &TranscriptionResult) -> Result<String, String> {
        Err("remote_paste_unavailable".into())
    }
    /// Paste `text` at the host's active cursor. `Ok(true)` when pasted,
    /// `Ok(false)` when the host left it on the clipboard without pasting.
    fn deliver_to_cursor(&self, _text: &str) -> Result<bool, String> {
        Err("remote_paste_unavailable".to_string())
    }
    fn transcribe(
        &self,
        audio_data: &[u8],
        spoken_language: Option<&str>,
        transcription_task: Option<&str>,
    ) -> Result<TranscriptionResult, String>;
    fn get_engine(&self) -> String {
        "whisper".to_string()
    }
    /// Engine and model for status/capabilities in one consistent read.
    fn model_status_snapshot(&self) -> (String, String) {
        let engine = self.get_engine();
        let model = self.get_model_name();
        (engine, model)
    }
    fn transcribe_with_context(
        &self,
        audio_data: &[u8],
        spoken_language: Option<&str>,
        transcription_task: Option<&str>,
        context: Option<&str>,
    ) -> Result<crate::transcription::TranscriptionResult, String> {
        let _ = context;
        self.transcribe(audio_data, spoken_language, transcription_task)
    }
    fn transcribe_with_context_cancellable(
        &self,
        audio_data: &[u8],
        spoken_language: Option<&str>,
        transcription_task: Option<&str>,
        context: Option<&str>,
        cancelled: Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<crate::transcription::TranscriptionResult, String> {
        if cancelled.load(std::sync::atomic::Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        self.transcribe_with_context(audio_data, spoken_language, transcription_task, context)
    }
    fn get_model_control_snapshot(&self) -> Result<RemoteModelControlSnapshot, String> {
        Err("Remote model control is unavailable for this host".to_string())
    }
    fn update_shared_model(
        &self,
        _model_id: &str,
        _engine: &str,
    ) -> Result<RemoteModelControlSnapshot, String> {
        Err("Remote model control is unavailable for this host".to_string())
    }
}

#[cfg(test)]
pub(crate) fn licensed_host_cache() -> Arc<RwLock<RuntimeLicenseCache>> {
    Arc::new(RwLock::new(RuntimeLicenseCache::Ready(
        crate::commands::license::CachedLicense::new(crate::license::LicenseStatus {
            status: crate::license::LicenseState::Licensed,
            trial_days_left: None,
            license_type: None,
            expires_at: None,
            verification_state: None,
            verification_expires_at: None,
        }),
    )))
}

/// Create all warp routes for the remote transcription API.
///
/// Uses the production engine timeout, request cap and shared upload budget.
/// Tests that need to control these should use
/// [`create_routes_with_limits`].
pub fn create_routes<T: ServerContext + 'static>(
    ctx: Arc<T>,
    transcription_guard: Arc<Semaphore>,
    client_activity: ClientActivityMap,
) -> warp::filters::BoxedFilter<(warp::reply::Response,)> {
    create_routes_with_limits(
        ctx,
        transcription_guard,
        client_activity,
        REMOTE_TRANSCRIBE_TIMEOUT,
        MAX_AUDIO_BODY_BYTES,
        UploadLimits::default(),
    )
}

/// Same as [`create_routes`] but with explicit transcription timeout and disk
/// guard, for tests. Production callers always use [`create_routes`] which
/// passes the module-level defaults.
pub fn create_routes_with_limits<T: ServerContext + 'static>(
    ctx: Arc<T>,
    transcription_guard: Arc<Semaphore>,
    client_activity: ClientActivityMap,
    transcribe_timeout: Duration,
    audio_disk_guard: u64,
    uploads: UploadLimits,
) -> warp::filters::BoxedFilter<(warp::reply::Response,)> {
    let auth_limiter = Arc::new(AuthRateLimiter::new());
    let sync_route = sync::routes(ctx.clone(), auth_limiter.clone(), uploads.clone());
    let stream_route = super::stream::route(
        ctx.clone(),
        transcription_guard.clone(),
        uploads.clone(),
        auth_limiter.clone(),
    );
    let status_route = status_endpoint(ctx.clone(), auth_limiter.clone());
    let transcribe_route = transcribe_endpoint(
        ctx.clone(),
        transcription_guard,
        client_activity,
        transcribe_timeout,
        audio_disk_guard,
        uploads,
        auth_limiter.clone(),
    );
    let control_models_route = control_models_endpoint(ctx, auth_limiter);

    status_route
        .or(transcribe_route)
        .or(control_models_route)
        .or(stream_route)
        .or(sync_route)
        .map(Reply::into_response)
        .boxed()
}

/// Extract the peer socket address from either a TLS extension (set by the TLS
/// acceptor) or warp's direct remote address (TCP / `warp::test`).
pub(super) fn client_addr(
) -> impl Filter<Extract = (Option<SocketAddr>,), Error = std::convert::Infallible> + Clone {
    warp::ext::optional::<SocketAddr>()
        .and(warp::addr::remote())
        .map(|peer: Option<SocketAddr>, remote| peer.or(remote))
}

/// Helper to inject the auth rate limiter into handlers
pub(super) fn with_auth_limiter(
    limiter: Arc<AuthRateLimiter>,
) -> impl Filter<Extract = (Arc<AuthRateLimiter>,), Error = std::convert::Infallible> + Clone {
    warp::any().map(move || limiter.clone())
}

/// Helper to inject context into handlers
fn with_context<T: ServerContext + 'static>(
    ctx: Arc<T>,
) -> impl Filter<Extract = (Arc<T>,), Error = std::convert::Infallible> + Clone {
    warp::any().map(move || ctx.clone())
}

/// Helper to inject the client-activity map into the transcribe handler
fn with_client_activity(
    map: ClientActivityMap,
) -> impl Filter<Extract = (ClientActivityMap,), Error = std::convert::Infallible> + Clone {
    warp::any().map(move || map.clone())
}

#[cfg(test)]
mod tests;
