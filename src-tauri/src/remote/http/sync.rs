//! LAN profile exchange on the same pinned TLS listener as transcription.
//! Never forward parse/storage errors: they can quote private profile data.
use super::{
    auth::{
        auth_matches, handle_transcribe_auth_preflight, handle_transcribe_license_preflight,
        AuthRateLimiter,
    },
    client_addr, ServerContext, AUTH_HEADER,
};
use crate::{
    account::sync::lan::{Failure, Request},
    remote::upload::UploadLimits,
};
use serde::Deserialize;
use std::sync::Arc;
use voicetypr_core::sync_profile::SyncRecord;
use warp::{
    http::{HeaderMap, StatusCode},
    Filter, Rejection, Reply,
};

const MAX_PUSH: u64 = 256 * 1024;

#[derive(Deserialize)]
struct Pull {
    since: Option<String>,
    limit: Option<usize>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Push {
    records: Vec<SyncRecord>,
}

pub(super) fn routes<T: ServerContext + 'static>(
    ctx: Arc<T>,
    limiter: Arc<AuthRateLimiter>,
    uploads: UploadLimits,
) -> warp::filters::BoxedFilter<(warp::reply::Response,)> {
    let pull = warp::path!("api" / "v1" / "sync" / "pull")
        .and(warp::get())
        .and(warp::query::<Pull>())
        .map(Some);
    let push = warp::path!("api" / "v1" / "sync" / "push")
        .and(warp::post())
        .map(|| None);
    pull.or(push)
        .unify()
        .and(warp::header::headers_cloned())
        .and(client_addr())
        .and(warp::body::stream())
        .and_then(
            move |pull: Option<Pull>, headers: HeaderMap, addr, stream| {
                let ctx = ctx.clone();
                let limiter = limiter.clone();
                let uploads = uploads.clone();
                async move {
                    let key = headers.get(AUTH_HEADER).and_then(|v| v.to_str().ok());
                    let policy = crate::enterprise_policy::current();
                    if policy.blocks_network_sharing()
                        || policy.blocks_sync()
                        || ctx.get_password().is_none_or(|p| p.trim().is_empty())
                    {
                        return Ok::<_, Rejection>(StatusCode::FORBIDDEN.into_response());
                    }
                    // These shared preflights signal admission by rejecting their
                    // error route. No stream is polled until both checks pass.
                    if let Ok(reply) = handle_transcribe_auth_preflight(
                        key.map(str::to_owned),
                        addr,
                        ctx.clone(),
                        limiter,
                    )
                    .await
                    {
                        return Ok(reply.into_response());
                    }
                    if let Ok(reply) = handle_transcribe_license_preflight(ctx.clone()).await {
                        return Ok(reply.into_response());
                    }
                    let request = if let Some(query) = pull {
                        let since = match query.since.as_deref() {
                            None | Some("") => 0,
                            Some(value) => match value.parse() {
                                Ok(value) => value,
                                Err(_) => return Ok(StatusCode::BAD_REQUEST.into_response()),
                            },
                        };
                        Request::Pull {
                            since,
                            limit: query.limit.unwrap_or(200),
                        }
                    } else {
                        let Some(length) = headers
                            .get("content-length")
                            .and_then(|v| v.to_str().ok())
                            .and_then(|s| s.parse::<u64>().ok())
                        else {
                            return Ok(StatusCode::LENGTH_REQUIRED.into_response());
                        };
                        if length > MAX_PUSH {
                            return Ok(StatusCode::PAYLOAD_TOO_LARGE.into_response());
                        }
                        let (body, _budget) = match uploads.read(length as u32, stream).await {
                            Ok(data) => data,
                            Err(status) => return Ok(status.into_response()),
                        };
                        let Ok(push) = serde_json::from_slice::<Push>(&body) else {
                            return Ok(StatusCode::BAD_REQUEST.into_response());
                        };
                        Request::Push(push.records)
                    };
                    if ctx.stream_shutdown().is_cancelled()
                        || !ctx
                            .get_password()
                            .is_some_and(|p| auth_matches(key.unwrap_or_default(), &p))
                    {
                        return Ok(StatusCode::FORBIDDEN.into_response());
                    }
                    let license = crate::commands::audio::recording_license_state(
                        &*ctx.license_cache().read().await,
                    );
                    if let Some(code) = crate::remote::server::host_license_refusal(license) {
                        return Ok(super::auth::host_license_refused(code).into_response());
                    }
                    Ok(match ctx.sync_profile(request).await {
                        Ok(value) => warp::reply::with_header(
                            warp::reply::json(&value),
                            "cache-control",
                            "no-store",
                        )
                        .into_response(),
                        Err(Failure::Invalid) => StatusCode::BAD_REQUEST.into_response(),
                        Err(Failure::Unavailable) => {
                            StatusCode::SERVICE_UNAVAILABLE.into_response()
                        }
                    })
                }
            },
        )
        .boxed()
}
