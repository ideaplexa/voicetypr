use log::{info, warn};
use std::sync::Arc;
use warp::{http::StatusCode, Filter, Rejection, Reply};

use crate::remote::server::{
    ErrorResponse, RemoteCapabilities, RemoteModelControlUpdate, StatusResponse,
    REMOTE_PROTOCOL_VERSION,
};

use super::auth::{
    auth_matches, check_control_auth, control_auth_error, handle_patch_control_preflight,
    require_control_auth,
};
use super::{with_context, ServerContext, AUTH_HEADER, MAX_CONTROL_BODY_BYTES};

/// GET /api/v1/status - Returns server status and model info
pub(super) fn status_endpoint<T: ServerContext + 'static>(
    ctx: Arc<T>,
) -> impl Filter<Extract = (impl Reply,), Error = Rejection> + Clone {
    warp::path!("api" / "v1" / "status")
        .and(warp::get())
        .and(warp::header::optional::<String>(AUTH_HEADER))
        .and(with_context(ctx))
        .and_then(handle_status)
}

/// GET/PATCH /api/v1/control/models - Password-gated remote model control
pub(super) fn control_models_endpoint<T: ServerContext + 'static>(
    ctx: Arc<T>,
) -> impl Filter<Extract = (impl Reply,), Error = Rejection> + Clone {
    let get_route = warp::path!("api" / "v1" / "control" / "models")
        .and(warp::get())
        .and(warp::header::optional::<String>(AUTH_HEADER))
        .and(with_context(ctx.clone()))
        .and_then(handle_get_model_control);

    let patch_auth_error_route = warp::path!("api" / "v1" / "control" / "models")
        .and(warp::patch())
        .and(warp::header::optional::<String>(AUTH_HEADER))
        .and(with_context(ctx.clone()))
        .and_then(handle_patch_control_preflight);

    let patch_route = warp::path!("api" / "v1" / "control" / "models")
        .and(warp::patch())
        .and(warp::header::optional::<String>(AUTH_HEADER))
        .and(with_context(ctx))
        .and_then(require_control_auth)
        .and(warp::body::content_length_limit(MAX_CONTROL_BODY_BYTES))
        .and(warp::body::json())
        .and_then(handle_patch_model_control);

    get_route.or(patch_auth_error_route).or(patch_route)
}

/// Handle GET /api/v1/control/models
async fn handle_get_model_control<T: ServerContext + 'static>(
    auth_key: Option<String>,
    ctx: Arc<T>,
) -> Result<Box<dyn Reply>, Rejection> {
    if let Err(failure) =
        check_control_auth(&ctx.get_password(), ctx.allow_model_control(), auth_key)
    {
        return Ok(control_auth_error(failure));
    }

    match ctx.get_model_control_snapshot() {
        Ok(snapshot) => Ok(Box::new(warp::reply::with_status(
            warp::reply::json(&snapshot),
            StatusCode::OK,
        ))),
        Err(error) => Ok(Box::new(warp::reply::with_status(
            warp::reply::json(&ErrorResponse { error }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ))),
    }
}

/// Handle PATCH /api/v1/control/models
async fn handle_patch_model_control<T: ServerContext + 'static>(
    ctx: Arc<T>,
    update: RemoteModelControlUpdate,
) -> Result<Box<dyn Reply>, Rejection> {
    match ctx.update_shared_model(&update.model, &update.engine) {
        Ok(snapshot) => Ok(Box::new(warp::reply::with_status(
            warp::reply::json(&snapshot),
            StatusCode::OK,
        ))),
        Err(error) => Ok(Box::new(warp::reply::with_status(
            warp::reply::json(&ErrorResponse { error }),
            StatusCode::BAD_REQUEST,
        ))),
    }
}

/// Handle GET /api/v1/status
async fn handle_status<T: ServerContext + 'static>(
    auth_key: Option<String>,
    ctx: Arc<T>,
) -> Result<impl Reply, Rejection> {
    let server_name = ctx.get_server_name();

    info!(
        "[Remote Server] Status request received on '{}'",
        server_name
    );

    if let Some(required_password) = ctx.get_password() {
        match auth_key {
            Some(provided) if auth_matches(&provided, &required_password) => {
                info!("[Remote Server] Status request authenticated successfully");
            }
            _ => {
                warn!(
                    "[Remote Server] Status request REJECTED - authentication failed on '{}'",
                    server_name
                );
                return Ok(warp::reply::with_status(
                    warp::reply::json(&ErrorResponse {
                        error: "unauthorized".to_string(),
                    }),
                    StatusCode::UNAUTHORIZED,
                ));
            }
        }
    }

    // Use the same sharing-only identifier as discovery, never the licence hash.
    let machine_id =
        crate::remote::discovery::sharing_machine_id().unwrap_or_else(|_| "unknown".to_string());
    let (engine, model) = ctx.model_status_snapshot();
    let mut capabilities = remote_capabilities_for_engine(&engine);
    capabilities.supports_streaming =
        crate::remote::stream::supported(&engine, &model, ctx.tls_fingerprint().is_some());
    capabilities.supports_paste_at_cursor = crate::remote::paste::remote_paste_allowed(
        ctx.allow_remote_paste(),
        ctx.get_password().as_deref(),
    );
    let response = StatusResponse {
        status: "ok".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        model,
        name: ctx.get_server_name(),
        machine_id,
        protocol_version: REMOTE_PROTOCOL_VERSION,
        tls_fingerprint: ctx.tls_fingerprint(),
        engine: Some(engine.clone()),
        capabilities: Some(capabilities),
    };

    info!(
        "[Remote Server] Status response sent: model='{}', server='{}'",
        response.model, response.name
    );

    Ok(warp::reply::with_status(
        warp::reply::json(&response),
        StatusCode::OK,
    ))
}

pub(super) fn remote_capabilities_for_engine(engine: &str) -> RemoteCapabilities {
    match crate::provider_capabilities::capabilities_for_engine(engine) {
        Some(capabilities) => RemoteCapabilities {
            supports_streaming: false,
            supports_initial_prompt: capabilities.supports_initial_prompt,
            supports_structured_terms: capabilities.supports_structured_terms,
            supports_vocabulary_terms: false,
            accepts_request_context: capabilities.supports_initial_prompt,
            max_context_bytes: if capabilities.supports_initial_prompt {
                900
            } else {
                0
            },
            acceleration: vec!["cpu".to_string()],
            supports_paste_at_cursor: false,
        },
        None => RemoteCapabilities {
            acceleration: vec!["cpu".to_string()],
            ..RemoteCapabilities::default()
        },
    }
}
